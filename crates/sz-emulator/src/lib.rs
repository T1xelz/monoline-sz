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
//!
//! [`Emulator::call`] keeps one machine per thread environment: building one
//! and translating its code costs more than most calls. Pages a call writes
//! are dropped after it, so every call starts from the bytes of the game.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use unicorn_engine::unicorn_const::{Arch, HookType, Mode, Permission};
use unicorn_engine::{RegisterX86, Unicorn};

mod trace;

pub use trace::{Access, DATA, DATA_SIZE, Finish, Invocation, Stub};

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

/// Our own memory, outside anything the game maps: a stack whose return
/// address ends the run, and a dummy object whose virtual methods all return
/// at once (passed where a function wants an output stream).
const ARENA: u64 = 0x1000_0000_0000;
const ARENA_SIZE: usize = 0x20000;
const STACK: u64 = ARENA + 0x8008;
const RETURN: u64 = ARENA + 0xf000;
const DUMMY_OBJECT: u64 = ARENA + 0x10000;
const DUMMY_VTABLE: u64 = ARENA + 0x11000;
const DUMMY_RETURN: u64 = ARENA + 0x11800;
const DUMMY_SLOTS: usize = 64;

/// Instructions one run may execute before it gives up: watching registers,
/// calling a small function, tracing a large one.
const RUN_LIMIT: usize = 60_000;
const CALL_LIMIT: usize = 20_000;
const TRACE_LIMIT: usize = 200_000;

/// What a new machine's arena holds before it is set up.
static CLEAR_ARENA: [u8; ARENA_SIZE] = [0; ARENA_SIZE];

/// RFLAGS of a new machine: only the always-set bit.
const INITIAL_FLAGS: u64 = 0x2;

/// Thread environments tried for one call before it gives up.
const THREAD_LIMIT: usize = 49;

/// Where the emulator takes pages of the game from.
pub trait Source {
    /// The page at `base` (a multiple of [`PAGE`]), or `None` when it cannot be read.
    fn page(&self, base: u64) -> Option<Vec<u8>>;
}

/// One executed call instruction: where it went and RCX at that moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Call {
    pub target: u64,
    pub rcx: u64,
}

pub struct Emulator<'s> {
    source: &'s dyn Source,
    threads: Vec<u64>,
    /// The thread environment of the last successful run, tried first next time.
    preferred: Cell<Option<u64>>,
    /// Machines of [`call`](Self::call) by thread environment, with the pages
    /// of the game the current call wrote.
    callers: RefCell<HashMap<u64, Unicorn<'s, Vec<u64>>>>,
}

impl<'s> Emulator<'s> {
    /// `threads`: TEB addresses of the game's threads.
    #[must_use]
    pub fn new(source: &'s dyn Source, threads: Vec<u64>) -> Self {
        Self {
            source,
            threads,
            preferred: Cell::new(None),
            callers: RefCell::new(HashMap::new()),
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
        self.each_thread(|teb| self.watch(entry, rcx, teb, &mut stop))
    }

    /// Call `entry` with RCX = `rcx` (RDX = a dummy output stream) and return RAX
    /// once it returns. `None` when it faults or runs too long in every thread environment.
    pub fn call(&self, entry: u64, rcx: u64) -> Option<u64> {
        self.each_thread(|teb| {
            let mut callers = self.callers.borrow_mut();
            let machine = match callers.entry(teb) {
                std::collections::hash_map::Entry::Occupied(found) => found.into_mut(),
                std::collections::hash_map::Entry::Vacant(slot) => slot.insert(self.caller()?),
            };
            prepare(machine, entry, rcx, DUMMY_OBJECT, teb)?;

            let finished = machine.emu_start(entry, RETURN, 0, CALL_LIMIT).is_ok();
            let returned = finished && machine.reg_read(RegisterX86::RIP).ok() == Some(RETURN);
            let value = machine.reg_read(RegisterX86::RAX).ok();
            for page in std::mem::take(machine.get_data_mut()) {
                let _ = machine.mem_unmap(page, PAGE_BYTES);
            }
            returned.then_some(value)?
        })
    }

    /// The calls `entry` makes, at any depth, when called like [`call`](Self::call).
    ///
    /// The first thread environment in which the function returns gives the list;
    /// when it returns in none, the longest list.
    pub fn trace_calls(&self, entry: u64, rcx: u64) -> Vec<Call> {
        let mut best = Vec::new();
        let threads: Vec<u64> = self.thread_order().collect();

        for teb in threads {
            let (calls, returned) = self.trace(entry, rcx, teb).unwrap_or_default();
            if returned {
                self.preferred.set(Some(teb));
                return calls;
            }
            if calls.len() > best.len() {
                best = calls;
            }
        }
        best
    }

    fn thread_order(&self) -> impl Iterator<Item = u64> + '_ {
        self.preferred
            .get()
            .into_iter()
            .chain(self.threads.iter().copied())
            .take(THREAD_LIMIT)
    }

    /// The first value `attempt` gives in one of the thread environments.
    fn each_thread<T>(&self, mut attempt: impl FnMut(u64) -> Option<T>) -> Option<T> {
        let threads: Vec<u64> = self.thread_order().collect();
        for teb in threads {
            if let Some(value) = attempt(teb) {
                self.preferred.set(Some(teb));
                return Some(value);
            }
        }
        None
    }

    fn watch<T>(
        &self,
        entry: u64,
        rcx: u64,
        teb: u64,
        stop: &mut dyn FnMut(&Registers) -> Option<T>,
    ) -> Option<T> {
        let found = RefCell::new(None);
        let mut machine = self.machine(entry, rcx, 0, teb)?;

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
        let _ = machine.emu_start(entry, RETURN, 0, RUN_LIMIT);
        drop(machine);
        found.into_inner()
    }

    /// Calls recorded in one run, and whether the function returned.
    fn trace(&self, entry: u64, rcx: u64, teb: u64) -> Option<(Vec<Call>, bool)> {
        let calls = RefCell::new(Vec::new());
        // RCX at the last call instruction; the next instruction executed is its target.
        let pending = Cell::new(None);
        let mut machine = self.machine(entry, rcx, DUMMY_OBJECT, teb)?;

        machine
            .add_code_hook(1, 0, |machine, address, size| {
                if let Some(rcx) = pending.take() {
                    calls.borrow_mut().push(Call {
                        target: address,
                        rcx,
                    });
                }

                let mut bytes = [0u8; 3];
                let take = (size as usize).min(3);
                if take < 2 || machine.mem_read(address, &mut bytes[..take]).is_err() {
                    return;
                }
                // `call rel32` or `call r/m64` (FF /2), after an optional REX prefix.
                let at = usize::from(bytes[0] & 0xf0 == 0x40);
                let call = bytes[at] == 0xe8
                    || (bytes[at] == 0xff && at + 1 < take && (bytes[at + 1] >> 3) & 7 == 2);
                if call {
                    pending.set(machine.reg_read(RegisterX86::RCX).ok());
                }
            })
            .ok()?;

        let finished = machine.emu_start(entry, RETURN, 0, TRACE_LIMIT).is_ok();
        let returned = finished && machine.reg_read(RegisterX86::RIP).ok() == Some(RETURN);
        drop(machine);
        Some((calls.into_inner(), returned))
    }

    /// A fresh machine ready to run `entry`.
    fn machine<'m>(&self, entry: u64, rcx: u64, rdx: u64, teb: u64) -> Option<Unicorn<'m, ()>>
    where
        's: 'm,
    {
        let mut machine = self.empty(())?;
        prepare(&mut machine, entry, rcx, rdx, teb)?;
        Some(machine)
    }

    /// A machine for [`call`](Self::call): it records the pages of the game it writes.
    fn caller(&self) -> Option<Unicorn<'s, Vec<u64>>> {
        let mut machine = self.empty(Vec::new())?;
        machine
            .add_mem_hook(
                HookType::MEM_WRITE,
                0,
                ARENA - 1,
                |machine, _, address, size, _| {
                    let last = address + size.max(1) as u64 - 1;
                    let written = machine.get_data_mut();
                    for page in [address & !(PAGE - 1), last & !(PAGE - 1)] {
                        if !written.contains(&page) {
                            written.push(page);
                        }
                    }
                    true
                },
            )
            .ok()?;
        Some(machine)
    }

    /// A machine with our arena mapped and pages of the game copied on demand.
    fn empty<'m, D>(&self, data: D) -> Option<Unicorn<'m, D>>
    where
        's: 'm,
    {
        let source = self.source;
        let mut machine = Unicorn::new_with_data(Arch::X86, Mode::MODE_64, data).ok()?;
        machine.mem_map(ARENA, ARENA_SIZE, Permission::ALL).ok()?;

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
                        if !copy_page(machine, source, page) {
                            return false;
                        }
                        page += PAGE;
                    }
                    true
                },
            )
            .ok()?;

        Some(machine)
    }
}

/// Map the page at `page` and fill it with the game's bytes.
fn copy_page<D>(machine: &mut Unicorn<'_, D>, source: &dyn Source, page: u64) -> bool {
    let Some(bytes) = source.page(page) else {
        return false;
    };
    let _ = machine.mem_map(page, PAGE_BYTES, Permission::ALL);
    machine.mem_write(page, &bytes).is_ok()
}

/// Set `machine` up to call `entry`: our arena as new, registers cleared, then
/// RCX, RDX and GS set.
fn prepare<D>(
    machine: &mut Unicorn<'_, D>,
    entry: u64,
    rcx: u64,
    rdx: u64,
    teb: u64,
) -> Option<()> {
    machine.mem_write(ARENA, &CLEAR_ARENA).ok()?;
    machine.mem_write(STACK, &RETURN.to_le_bytes()).ok()?;
    machine
        .mem_write(DUMMY_OBJECT, &DUMMY_VTABLE.to_le_bytes())
        .ok()?;
    machine
        .mem_write(
            DUMMY_VTABLE,
            &DUMMY_RETURN.to_le_bytes().repeat(DUMMY_SLOTS),
        )
        .ok()?;
    machine.mem_write(DUMMY_RETURN, &[0xc3]).ok()?;

    for register in REGISTERS {
        machine.reg_write(register, 0).ok()?;
    }
    machine.reg_write(RegisterX86::RFLAGS, INITIAL_FLAGS).ok()?;
    machine.reg_write(RegisterX86::RSP, STACK).ok()?;
    machine.reg_write(RegisterX86::RCX, rcx).ok()?;
    machine.reg_write(RegisterX86::RDX, rdx).ok()?;
    machine.reg_write(RegisterX86::GS_BASE, teb).ok()?;
    machine.reg_write(RegisterX86::RIP, entry).ok()?;
    Some(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{Call, Emulator, PAGE_BYTES, Source};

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
    fn call_returns_rax() {
        let game = game();
        let emulator = Emulator::new(&game, vec![0]);

        assert_eq!(emulator.call(CODE, DATA), Some(0x1234));
        assert_eq!(emulator.call(CODE, 0x5000_0000), None, "the read faults");
    }

    #[test]
    fn calls_do_not_see_what_earlier_calls_wrote() {
        // CODE + 0x40: `inc qword [rcx]; mov rax, [rcx]; ret` on DATA, which holds 0.
        let mut game = game();
        let page = game.0.get_mut(&CODE).unwrap();
        page[0x40..0x47].copy_from_slice(&[0x48, 0xff, 0x01, 0x48, 0x8b, 0x01, 0xc3]);
        let emulator = Emulator::new(&game, vec![0]);

        assert_eq!(emulator.call(CODE + 0x40, DATA), Some(1));
        assert_eq!(
            emulator.call(CODE + 0x40, DATA),
            Some(1),
            "the written page is copied again"
        );
        assert_eq!(
            emulator.call(CODE, DATA),
            Some(0x1234),
            "the same machine runs other code"
        );
    }

    #[test]
    fn traces_calls_with_their_rcx() {
        // CODE + 0x20: `mov rcx, rdx; call CODE; ret` with RDX = DATA passed through RCX.
        let mut game = game();
        let page = game.0.get_mut(&CODE).unwrap();
        page[0x20..0x29].copy_from_slice(&[0x48, 0x89, 0xd1, 0xe8, 0xd8, 0xff, 0xff, 0xff, 0xc3]);
        let emulator = Emulator::new(&game, vec![0]);

        let calls = emulator.trace_calls(CODE + 0x20, 7);
        assert_eq!(
            calls,
            [Call {
                target: CODE,
                rcx: super::DUMMY_OBJECT
            }]
        );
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
