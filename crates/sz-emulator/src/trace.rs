//! A long call with every memory access reported: how a function of the game
//! reads and changes a buffer.
//!
//! The call gets its own larger arena: a stack for arguments past the fourth
//! and room for the caller's data. A few C runtime functions are run by us
//! instead ([`Stub`]): the game's builds use instructions unicorn lacks.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use unicorn_engine::unicorn_const::{HookType, MemType, Permission};
use unicorn_engine::{RegisterX86, Unicorn};

use super::{ARENA, CLEAR_ARENA, Emulator, INITIAL_FLAGS, PAGE, REGISTERS, Source, copy_page};

/// Where a traced call keeps its stack and the caller's data.
const TRACE_ARENA: u64 = ARENA + 0x100_0000;
const TRACE_ARENA_SIZE: usize = 0x40_0000;

/// The caller's data goes from here up; the stack grows down from the end.
pub const DATA: u64 = TRACE_ARENA;
pub const DATA_SIZE: usize = 0x20_0000;
/// Eight below a multiple of 16, as after a call instruction.
const TRACE_STACK: u64 = TRACE_ARENA + TRACE_ARENA_SIZE as u64 - 0x1000 + 8;
const TRACE_RETURN: u64 = TRACE_ARENA + TRACE_ARENA_SIZE as u64 - 0x800;

/// Where a stubbed string function stops looking for the terminator.
const STRING_LIMIT: u64 = 1 << 20;

/// C runtime functions we run ourselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stub {
    /// `memmove` and `memcpy`: RCX destination, RDX source, R8 length.
    Move,
    /// `memset`: RCX destination, DL value, R8 length.
    Set,
    /// `strlen`: RCX string.
    Length,
    /// `strnlen`: RCX string, RDX limit.
    LengthWithin,
}

/// A read or a write of the game's memory, in the order the call made them.
#[derive(Debug, PartialEq, Eq)]
pub enum Access<'b> {
    /// The bytes as they are when read.
    Read { address: u64, bytes: &'b [u8] },
    /// The bytes written, little-endian for a plain store.
    Write { address: u64, bytes: &'b [u8] },
}

/// What to call: `arguments` go to RCX, RDX, R8, R9 and then the stack;
/// `data` is placed at addresses from [`DATA`] first.
pub struct Invocation<'a> {
    pub entry: u64,
    pub teb: u64,
    pub arguments: &'a [u64],
    pub data: &'a [(u64, &'a [u8])],
    pub stubs: &'a HashMap<u64, Stub>,
    pub limit: usize,
}

/// How the call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Finish {
    pub returned: bool,
    pub rax: u64,
    pub instructions: u64,
}

impl Emulator<'_> {
    /// Run `call` once and hand every memory access to `on_access`, our stack's too.
    /// `None` when the machine cannot be set up.
    pub fn trace_memory(
        &self,
        call: &Invocation<'_>,
        on_access: &mut dyn FnMut(Access<'_>),
    ) -> Option<Finish> {
        let on_access = RefCell::new(on_access);
        // A write is reported at the next access, when its bytes are in memory:
        // the hook runs before the store, and wide stores do not fit its value.
        let pending = Cell::new(None);
        let instructions = Cell::new(0u64);
        let flush = |machine: &Unicorn<'_, ()>| {
            if let Some((address, size)) = pending.take() {
                let mut bytes = vec![0u8; size];
                if machine.mem_read(address, &mut bytes).is_ok() {
                    (on_access.borrow_mut())(Access::Write {
                        address,
                        bytes: &bytes,
                    });
                }
            }
        };

        let mut machine = self.empty(())?;
        machine
            .mem_map(TRACE_ARENA, TRACE_ARENA_SIZE, Permission::ALL)
            .ok()?;
        prepare_trace(&mut machine, call)?;

        machine
            .add_mem_hook(
                HookType::MEM_READ | HookType::MEM_WRITE,
                1,
                0,
                |machine, kind, address, size, _| {
                    flush(machine);
                    if kind == MemType::WRITE {
                        pending.set(Some((address, size)));
                    } else {
                        let mut bytes = [0u8; 64];
                        let bytes = &mut bytes[..size.min(64)];
                        if machine.mem_read(address, bytes).is_ok() {
                            (on_access.borrow_mut())(Access::Read { address, bytes });
                        }
                    }
                    true
                },
            )
            .ok()?;

        // Every instruction hooked, which also keeps unicorn translating one
        // instruction at a time; the count tells how long the call ran.
        machine
            .add_code_hook(1, 0, |_, _, _| instructions.set(instructions.get() + 1))
            .ok()?;

        let source = self.source;
        for (&address, &stub) in call.stubs {
            let (on_access, flush) = (&on_access, &flush);
            machine
                .add_code_hook(address, address, move |machine, _, _| {
                    flush(machine);
                    run_stub(machine, source, stub, &mut |access| {
                        (on_access.borrow_mut())(access);
                    });
                })
                .ok()?;
        }

        // Errors only mean the function went somewhere we cannot follow.
        let _ = machine.emu_start(call.entry, TRACE_RETURN, 0, call.limit);
        flush(&machine);
        let rip = machine.reg_read(RegisterX86::RIP).ok()?;
        let rax = machine.reg_read(RegisterX86::RAX).ok()?;
        Some(Finish {
            returned: rip == TRACE_RETURN,
            rax,
            instructions: instructions.get(),
        })
    }
}

fn prepare_trace<D>(machine: &mut Unicorn<'_, D>, call: &Invocation<'_>) -> Option<()> {
    machine.mem_write(ARENA, &CLEAR_ARENA).ok()?;
    for &(address, bytes) in call.data {
        let inside = address >= DATA && address + bytes.len() as u64 <= DATA + DATA_SIZE as u64;
        if !inside {
            return None;
        }
        machine.mem_write(address, bytes).ok()?;
    }

    // Return address, the shadow space of four registers, then arguments five on.
    let mut stack = TRACE_RETURN.to_le_bytes().to_vec();
    stack.extend([0u8; 32]);
    for argument in call.arguments.iter().skip(4) {
        stack.extend(argument.to_le_bytes());
    }
    machine.mem_write(TRACE_STACK, &stack).ok()?;

    for register in REGISTERS {
        machine.reg_write(register, 0).ok()?;
    }
    let registers = [
        RegisterX86::RCX,
        RegisterX86::RDX,
        RegisterX86::R8,
        RegisterX86::R9,
    ];
    for (register, &value) in registers.into_iter().zip(call.arguments) {
        machine.reg_write(register, value).ok()?;
    }
    machine.reg_write(RegisterX86::RFLAGS, INITIAL_FLAGS).ok()?;
    machine.reg_write(RegisterX86::RSP, TRACE_STACK).ok()?;
    machine.reg_write(RegisterX86::GS_BASE, call.teb).ok()?;
    machine.reg_write(RegisterX86::RIP, call.entry).ok()?;
    Some(())
}

/// Do what the stubbed function does, then return to its caller.
fn run_stub<D>(
    machine: &mut Unicorn<'_, D>,
    source: &dyn Source,
    stub: Stub,
    on_access: &mut dyn FnMut(Access<'_>),
) {
    let register = |machine: &Unicorn<'_, D>, register| machine.reg_read(register).unwrap_or(0);
    let destination = register(machine, RegisterX86::RCX);
    let second = register(machine, RegisterX86::RDX);
    let length = register(machine, RegisterX86::R8);

    let result = match stub {
        Stub::Move => {
            let Some(bytes) = read(machine, source, second, length) else {
                let _ = machine.emu_stop();
                return;
            };
            on_access(Access::Read {
                address: second,
                bytes: &bytes,
            });
            if !write(machine, source, destination, &bytes) {
                let _ = machine.emu_stop();
                return;
            }
            on_access(Access::Write {
                address: destination,
                bytes: &bytes,
            });
            destination
        }
        Stub::Set => {
            let bytes = vec![second.to_le_bytes()[0]; usize::try_from(length).unwrap_or(0)];
            if !write(machine, source, destination, &bytes) {
                let _ = machine.emu_stop();
                return;
            }
            on_access(Access::Write {
                address: destination,
                bytes: &bytes,
            });
            destination
        }
        Stub::Length | Stub::LengthWithin => {
            let limit = if stub == Stub::Length {
                STRING_LIMIT
            } else {
                second.min(STRING_LIMIT)
            };
            let mut count = 0;
            while count < limit {
                match read(machine, source, destination + count, 1) {
                    Some(byte) if byte[0] != 0 => count += 1,
                    Some(_) => break,
                    None => {
                        let _ = machine.emu_stop();
                        return;
                    }
                }
            }
            count
        }
    };

    let rsp = register(machine, RegisterX86::RSP);
    let Some(back) = read(machine, source, rsp, 8) else {
        let _ = machine.emu_stop();
        return;
    };
    let back = u64::from_le_bytes(back.try_into().unwrap_or_default());
    let _ = machine.reg_write(RegisterX86::RAX, result);
    let _ = machine.reg_write(RegisterX86::RSP, rsp + 8);
    let _ = machine.reg_write(RegisterX86::RIP, back);
}

/// Bytes of the machine; pages of the game not copied yet are copied first.
fn read<D>(
    machine: &mut Unicorn<'_, D>,
    source: &dyn Source,
    address: u64,
    length: u64,
) -> Option<Vec<u8>> {
    let mut bytes = vec![0u8; usize::try_from(length).ok()?];
    if machine.mem_read(address, &mut bytes).is_err() {
        touch(machine, source, address, length)?;
        machine.mem_read(address, &mut bytes).ok()?;
    }
    Some(bytes)
}

fn write<D>(machine: &mut Unicorn<'_, D>, source: &dyn Source, address: u64, bytes: &[u8]) -> bool {
    if machine.mem_write(address, bytes).is_ok() {
        return true;
    }
    touch(machine, source, address, bytes.len() as u64).is_some()
        && machine.mem_write(address, bytes).is_ok()
}

/// Copy in the pages of `address..address + length` that are not mapped yet:
/// reads and writes through the API do not run the unmapped-memory hook.
fn touch<D>(
    machine: &mut Unicorn<'_, D>,
    source: &dyn Source,
    address: u64,
    length: u64,
) -> Option<()> {
    let mut page = address & !(PAGE - 1);
    let mut byte = [0u8; 1];
    while page < address + length.max(1) {
        if machine.mem_read(page, &mut byte).is_err() && !copy_page(machine, source, page) {
            return None;
        }
        page += PAGE;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{Access, DATA, Invocation, Stub};
    use crate::{Emulator, PAGE_BYTES, Source};

    struct Pages(HashMap<u64, Vec<u8>>);

    impl Source for Pages {
        fn page(&self, base: u64) -> Option<Vec<u8>> {
            self.0.get(&base).cloned()
        }
    }

    const CODE: u64 = 0x7ff0_0000_0000;
    const HEAP: u64 = 0x2000_0000;
    const MEMSET: u64 = CODE + 0x80;

    /// `mov byte [rcx], 0x42; mov rcx, [rsp + 0x28]; mov edx, 7; mov r8d, 4;
    /// call MEMSET; ret`, with MEMSET a stub and arguments (HEAP, 0, 0, 0, HEAP + 8).
    #[test]
    fn reports_stores_and_stubbed_calls_in_order() {
        let mut code = vec![0xccu8; PAGE_BYTES];
        let body = [
            0xc6, 0x01, 0x42, // mov byte [rcx], 0x42
            0x48, 0x8b, 0x4c, 0x24, 0x28, // mov rcx, [rsp + 0x28]
            0xba, 0x07, 0, 0, 0, // mov edx, 7
            0x41, 0xb8, 0x04, 0, 0, 0, // mov r8d, 4
            0xe8, 0, 0, 0, 0,    // call MEMSET (patched below)
            0xc3, // ret
        ];
        code[..body.len()].copy_from_slice(&body);
        let after_call = 24i32;
        let relative = 0x80 - after_call;
        code[20..24].copy_from_slice(&relative.to_le_bytes());

        let game = Pages(HashMap::from([(CODE, code), (HEAP, vec![0u8; PAGE_BYTES])]));
        let emulator = Emulator::new(&game, vec![0]);
        let stubs = HashMap::from([(MEMSET, Stub::Set)]);
        let name = b"x ";
        let call = Invocation {
            entry: CODE,
            teb: 0,
            arguments: &[HEAP, 0, 0, 0, HEAP + 8],
            data: &[(DATA, name.as_slice())],
            stubs: &stubs,
            limit: 1000,
        };

        let mut writes = Vec::new();
        let finish = emulator
            .trace_memory(&call, &mut |access| {
                if let Access::Write { address, bytes } = access
                    && (HEAP..HEAP + 0x1000).contains(&address)
                {
                    writes.push((address, bytes.to_vec()));
                }
            })
            .unwrap();

        assert!(finish.returned);
        assert_eq!(writes, [(HEAP, vec![0x42]), (HEAP + 8, vec![7; 4])]);
    }
}
