//! Run functions of `jvm.dll` in unicorn on memory copied from the game on demand.
//!
//! The game's JVM hides where its structures keep their members, but its own
//! functions still find them. So we call such a function in an emulator with
//! RCX = the structure and watch the registers: as soon as one of them holds
//! what we look for, the emulation stops and returns it.
//!
//! The emulator starts with no memory of the game. When the code touches an
//! address that is not mapped yet, the page is copied from the game ([`Source`]).
//! Nothing is ever written to the game.
//!
//! Some functions read thread-local state through the GS segment, so each run
//! uses the thread environment block (TEB) of one of the game's threads.

use std::cell::{Cell, RefCell};

use unicorn_engine::unicorn_const::{Arch, HookType, Mode, Permission};
use unicorn_engine::{RegisterX86, Unicorn};

pub const PAGE: u64 = 0x1000;
const PAGE_BYTES: usize = 0x1000;

/// General-purpose registers handed to the stop condition, RSP excluded.
pub type Registers = [u64; 15];

const REGISTERS: [RegisterX86; 15] = [
    RegisterX86::RAX,
    RegisterX86::RCX,
    RegisterX86::RDX,
    RegisterX86::RBX,
    RegisterX86::RSI,
    RegisterX86::RDI,
    RegisterX86::RBP,
    RegisterX86::R8,
    RegisterX86::R9,
    RegisterX86::R10,
    RegisterX86::R11,
    RegisterX86::R12,
    RegisterX86::R13,
    RegisterX86::R14,
    RegisterX86::R15,
];

/// Our own stack, outside anything the game maps; the return address points into it.
const ARENA: u64 = 0x1000_0000_0000;
const ARENA_SIZE: usize = 0x10000;
const STACK: u64 = ARENA + 0x8008;
const RETURN: u64 = ARENA + 0xf000;

/// Instructions one run may execute before it gives up.
const INSTRUCTION_LIMIT: usize = 60_000;

/// Thread environments tried for one call before it gives up.
const THREAD_LIMIT: usize = 49;

/// Where the emulator takes pages of the game from.
pub trait Source {
    /// The page at `base` (a multiple of [`PAGE`]), or `None` when it cannot be read.
    fn page(&self, base: u64) -> Option<Vec<u8>>;
}

pub struct Emulator<'s> {
    source: &'s dyn Source,
    threads: Vec<u64>,
    /// The thread environment of the last successful run, tried first next time.
    preferred: Cell<Option<u64>>,
}

impl<'s> Emulator<'s> {
    /// `threads`: TEB addresses of the game's threads.
    #[must_use]
    pub fn new(source: &'s dyn Source, threads: Vec<u64>) -> Self {
        Self {
            source,
            threads,
            preferred: Cell::new(None),
        }
    }

    /// The thread environment of the last successful run: worth trying first next time.
    #[must_use]
    pub fn thread(&self) -> Option<u64> {
        self.preferred.get()
    }

    /// Call `entry` with RCX = `rcx` and return the first value `stop` gives.
    ///
    /// `stop` sees the registers before every instruction. When the function
    /// returns, fails or runs too long without a value, the call is repeated
    /// with the next thread environment. `None` when no environment gives one.
    pub fn run<T>(
        &self,
        entry: u64,
        rcx: u64,
        mut stop: impl FnMut(&Registers) -> Option<T>,
    ) -> Option<T> {
        let threads = self
            .preferred
            .get()
            .into_iter()
            .chain(self.threads.iter().copied());

        for teb in threads.take(THREAD_LIMIT) {
            if let Some(value) = self.run_once(entry, rcx, teb, &mut stop) {
                self.preferred.set(Some(teb));
                return Some(value);
            }
        }
        None
    }

    fn run_once<T>(
        &self,
        entry: u64,
        rcx: u64,
        teb: u64,
        stop: &mut dyn FnMut(&Registers) -> Option<T>,
    ) -> Option<T> {
        let found = RefCell::new(None);
        let source = self.source;

        let mut machine = Unicorn::new(Arch::X86, Mode::MODE_64).ok()?;
        machine.mem_map(ARENA, ARENA_SIZE, Permission::ALL).ok()?;
        machine.mem_write(STACK, &RETURN.to_le_bytes()).ok()?;
        machine.reg_write(RegisterX86::RSP, STACK).ok()?;
        machine.reg_write(RegisterX86::RCX, rcx).ok()?;
        machine.reg_write(RegisterX86::GS_BASE, teb).ok()?;

        // Copy every page the access touches; a page already mapped is only rewritten.
        machine
            .add_mem_hook(
                HookType::MEM_UNMAPPED,
                1,
                0,
                move |machine, _, address, size, _| {
                    let last = address + size.max(1) as u64 - 1;
                    let mut page = address & !(PAGE - 1);

                    while page <= last {
                        let Some(bytes) = source.page(page) else {
                            return false;
                        };
                        let _ = machine.mem_map(page, PAGE_BYTES, Permission::ALL);
                        if machine.mem_write(page, &bytes).is_err() {
                            return false;
                        }
                        page += PAGE;
                    }
                    true
                },
            )
            .ok()?;

        machine
            .add_code_hook(1, 0, |machine, _, _| {
                let mut registers = [0u64; 15];
                for (value, register) in registers.iter_mut().zip(REGISTERS) {
                    *value = machine.reg_read(register).unwrap_or(0);
                }

                if let Some(value) = stop(&registers) {
                    *found.borrow_mut() = Some(value);
                    let _ = machine.emu_stop();
                }
            })
            .ok()?;

        // Errors only mean the function went somewhere we cannot follow.
        let _ = machine.emu_start(entry, RETURN, 0, INSTRUCTION_LIMIT);
        drop(machine);
        found.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{Emulator, PAGE_BYTES, Source};

    struct Pages(HashMap<u64, Vec<u8>>);

    impl Source for Pages {
        fn page(&self, base: u64) -> Option<Vec<u8>> {
            self.0.get(&base).cloned()
        }
    }

    const CODE: u64 = 0x7ff0_0000_0000;
    const DATA: u64 = 0x2000_0000;

    /// `mov rax, [rcx + 8]; mov rax, [rax]; ret` at CODE; at DATA + 8 a pointer to DATA + 0x100.
    fn game() -> Pages {
        let mut code = vec![0xccu8; PAGE_BYTES];
        code[..10].copy_from_slice(&[0x48, 0x8b, 0x41, 0x08, 0x48, 0x8b, 0x00, 0xc3, 0x90, 0x90]);

        let mut data = vec![0u8; PAGE_BYTES];
        data[8..16].copy_from_slice(&(DATA + 0x100).to_le_bytes());
        data[0x100..0x108].copy_from_slice(&0x1234u64.to_le_bytes());

        Pages(HashMap::from([(CODE, code), (DATA, data)]))
    }

    #[test]
    fn stops_when_a_register_holds_the_value() {
        let game = game();
        let emulator = Emulator::new(&game, vec![0]);

        let pointer = emulator.run(CODE, DATA, |registers| {
            registers.contains(&(DATA + 0x100)).then_some(DATA + 0x100)
        });
        assert_eq!(pointer, Some(DATA + 0x100));

        let value = emulator.run(CODE, DATA, |registers| {
            (registers[0] == 0x1234).then_some(())
        });
        assert_eq!(value, Some(()), "pages of the game are copied on demand");
    }

    #[test]
    fn no_value_when_the_function_returns_without_it() {
        let game = game();
        let emulator = Emulator::new(&game, vec![0, 0x10]);

        assert_eq!(emulator.run(CODE, DATA, |_| None::<()>), None);
    }

    #[test]
    fn no_value_when_memory_cannot_be_read() {
        let game = game();
        let emulator = Emulator::new(&game, vec![0]);

        // RCX points nowhere: the first read faults and the run ends.
        let value = emulator.run(CODE, 0x5000_0000, |registers| {
            (registers[0] != 0).then_some(())
        });
        assert_eq!(value, None);
    }
}
