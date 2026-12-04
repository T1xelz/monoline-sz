//! The game's own class parser, run in the emulator on one record: what it
//! reads of the decrypted stream and how it changes it (docs/data-discovery.md, 7b).
//!
//! The parser is reached through the inner part of `JVM_DefineClassWithSource`,
//! which takes the encrypted record, decrypts it into a buffer of its own and
//! parses that. The buffer is recognised by its first bytes, which we decrypt
//! ourselves; from then on every access inside it is kept, in order. Nothing is
//! run or written in the game.

use std::collections::HashMap;

use sz_archive::fit::{Access, final_stream};
use sz_emulator::{Access as MemoryAccess, DATA, Emulator, Finish, Invocation, Stub};
use sz_process::{LiveModule, Process, exports};

use crate::memory::Memory;
use crate::{Error, Result};

/// `JavaThread` members the wrapper needs, from the JDK 9 sources: its
/// `JNIEnv` and a member that is set in every running Java thread.
/// shortcut: not measured; check with `sz format trace` after a jvm.dll update.
const THREAD_ENV: u64 = 0x1d8;
const THREAD_LIVE_MEMBER: u64 = 0x378;

/// Thread-local storage slots of a TEB: where the current `Thread` is kept.
const TEB_TLS_SLOTS: u64 = 0x1480;
const TLS_SLOT_COUNT: u64 = 64;

/// Instructions one byte of a record may take: a 1200-byte record takes 2.1
/// million, nearly all to decrypt it byte by byte.
pub const INSTRUCTIONS_PER_BYTE: usize = 10_000;

/// Bytes the buffer must share with the decrypted stream to be recognised.
const RECOGNISED_PREFIX: usize = 16;

/// Where our copies of the record and the class name go.
const NAME_ADDRESS: u64 = DATA;
const RECORD_ADDRESS: u64 = DATA + 0x1000;

/// What the parser did with one record.
#[derive(Debug)]
pub struct ParserTrace {
    /// Accesses to the stream buffer from the moment it held the whole
    /// decrypted record: the parse.
    pub accesses: Vec<Access>,
    pub finish: Finish,
}

impl ParserTrace {
    /// The stream as the parser left it: `stream` with every write applied.
    #[must_use]
    pub fn final_stream(&self, stream: &[u8]) -> Vec<u8> {
        final_stream(stream, &self.accesses)
    }
}

/// The game, ready to parse records in the emulator.
pub struct Parser<'p> {
    process: &'p Process,
    entry: u64,
    teb: u64,
    thread: u64,
    stubs: HashMap<u64, Stub>,
}

impl<'p> Parser<'p> {
    /// `entry_rva`: the inner wrapper of `JVM_DefineClassWithSource` in `jvm`.
    ///
    /// # Errors
    ///
    /// No game thread holds a `JavaThread`, or the thread list cannot be read.
    pub fn new(process: &'p Process, jvm: &LiveModule, entry_rva: u32) -> Result<Self> {
        let (teb, thread) = java_thread(&Memory::new(process), process, jvm)?;
        Ok(Self {
            process,
            entry: jvm.base() + u64::from(entry_rva),
            teb,
            thread,
            stubs: runtime_stubs(process),
        })
    }

    /// Parse `encrypted` (a record as the archive holds it) under `name`.
    /// `stream` is the same record decrypted, to recognise the parser's buffer.
    ///
    /// # Errors
    ///
    /// The emulator cannot be set up, or the parser never decrypted the record.
    pub fn trace(
        &self,
        name: &str,
        encrypted: &[u8],
        stream: &[u8],
        limit: usize,
    ) -> Result<ParserTrace> {
        if stream.len() < RECOGNISED_PREFIX {
            return Err(Error::Parser("the record is too short".into()));
        }
        let mut name_bytes = name.as_bytes().to_vec();
        name_bytes.push(0);

        // JVM_DefineClassWithSource(env, name, loader, bytes, length, domain, source) + thread.
        let length = u64::try_from(encrypted.len()).unwrap_or(u64::MAX);
        let arguments = [
            self.thread + THREAD_ENV,
            NAME_ADDRESS,
            0,
            RECORD_ADDRESS,
            length,
            0,
            0,
            self.thread,
        ];
        let data = [
            (NAME_ADDRESS, name_bytes.as_slice()),
            (RECORD_ADDRESS, encrypted),
        ];
        let call = Invocation {
            entry: self.entry,
            teb: self.teb,
            arguments: &arguments,
            data: &data,
            stubs: &self.stubs,
            limit,
        };

        let mut recognise = Recognise::new(stream);
        let mut accesses = Vec::new();
        // Pages of the game, read anew for each record: the game runs on and
        // its heap changes under a copy kept from an earlier record.
        let memory = Memory::new(self.process);
        let emulator = Emulator::new(&memory, vec![self.teb]);
        let finish = emulator
            .trace_memory(&call, &mut |access| match access {
                MemoryAccess::Write { address, bytes } => {
                    let Some(offset) = recognise.write(address, bytes) else {
                        return;
                    };
                    if recognise.decrypted() {
                        accesses.push(Access::Write {
                            offset,
                            bytes: bytes.to_vec(),
                        });
                    } else {
                        recognise.decrypting(offset, bytes);
                    }
                }
                MemoryAccess::Read { address, bytes } => {
                    if recognise.decrypted()
                        && let Some(offset) = recognise.offset(address)
                    {
                        accesses.push(Access::Read {
                            offset,
                            size: bytes.len(),
                        });
                    }
                }
            })
            .ok_or_else(|| Error::Parser("the emulator could not be set up".into()))?;

        if !recognise.decrypted() {
            return Err(Error::Parser(format!(
                "the parser never decrypted the record (returned: {}, {} instructions)",
                finish.returned, finish.instructions
            )));
        }
        Ok(ParserTrace { accesses, finish })
    }
}

/// Finds the parser's buffer and the end of decryption: the parser decrypts
/// byte by byte, in between other stores, so the last byte written at each
/// address is kept and the buffer is where the first bytes of the stream
/// appear. Decryption is over when the buffer holds the whole stream.
struct Recognise<'s> {
    stream: &'s [u8],
    written: HashMap<u64, u8>,
    base: Option<u64>,
    /// The buffer while it is decrypted, and how many of its bytes are right.
    buffer: Vec<u8>,
    right: usize,
}

impl<'s> Recognise<'s> {
    fn new(stream: &'s [u8]) -> Self {
        Self {
            stream,
            written: HashMap::new(),
            base: None,
            buffer: Vec::new(),
            right: 0,
        }
    }

    fn decrypted(&self) -> bool {
        self.base.is_some() && self.right == self.stream.len()
    }

    fn offset(&self, address: u64) -> Option<usize> {
        offset_in(self.base?, self.stream.len() as u64, address)
    }

    /// Note a write; its offset in the buffer once the buffer is known.
    fn write(&mut self, address: u64, bytes: &[u8]) -> Option<usize> {
        if self.base.is_none() {
            self.find(address, bytes);
            return None;
        }
        self.offset(address)
    }

    /// A write while the buffer is decrypted.
    fn decrypting(&mut self, offset: usize, bytes: &[u8]) {
        for (at, &byte) in (offset..self.stream.len()).zip(bytes) {
            let was = self.buffer[at] == self.stream[at];
            self.buffer[at] = byte;
            let is = byte == self.stream[at];
            match (was, is) {
                (false, true) => self.right += 1,
                (true, false) => self.right -= 1,
                _ => {}
            }
        }
    }

    fn find(&mut self, address: u64, bytes: &[u8]) {
        let last = RECOGNISED_PREFIX as u64 - 1;
        for (at, &byte) in (address..).zip(bytes) {
            self.written.insert(at, byte);
            if byte != self.stream[RECOGNISED_PREFIX - 1] || at < last {
                continue;
            }
            let start = at - last;
            let found = (start..at)
                .zip(self.stream)
                .all(|(address, byte)| self.written.get(&address) == Some(byte));
            if found {
                // What else the buffer holds is not known yet: count it wrong
                // unless an earlier write put the right byte there.
                self.buffer = (start..)
                    .zip(self.stream)
                    .map(|(address, &byte)| match self.written.get(&address) {
                        Some(&known) => known,
                        None => !byte,
                    })
                    .collect();
                self.right = self
                    .buffer
                    .iter()
                    .zip(self.stream)
                    .filter(|(known, byte)| known == byte)
                    .count();
                self.base = Some(start);
                self.written = HashMap::new();
                return;
            }
        }
    }
}

fn offset_in(base: u64, span: u64, address: u64) -> Option<usize> {
    let offset = address.checked_sub(base)?;
    (offset < span).then(|| usize::try_from(offset).ok())?
}

/// A game thread whose TLS holds a running `JavaThread`: its TEB and the thread.
fn java_thread(memory: &Memory<'_>, process: &Process, jvm: &LiveModule) -> Result<(u64, u64)> {
    let module = jvm.base()..jvm.base() + u64::from(jvm.size());
    for teb in process.thread_environments()? {
        for slot in 0..TLS_SLOT_COUNT {
            let Some(thread) = memory.u64(teb + TEB_TLS_SLOTS + slot * 8) else {
                continue;
            };
            let is_java_thread = memory
                .u64(thread)
                .is_some_and(|vtable| module.contains(&vtable))
                && memory
                    .u64(thread + THREAD_LIVE_MEMBER)
                    .is_some_and(|member| member != 0);
            if is_java_thread {
                return Ok((teb, thread));
            }
        }
    }
    Err(Error::Parser("no game thread holds a JavaThread".into()))
}

/// The C runtime functions of the game we run ourselves, by address.
fn runtime_stubs(process: &Process) -> HashMap<u64, Stub> {
    let names = [
        ("memmove", Stub::Move),
        ("memcpy", Stub::Move),
        ("memset", Stub::Set),
        ("strlen", Stub::Length),
        ("strnlen", Stub::LengthWithin),
    ];
    let mut stubs = HashMap::new();
    for module_name in ["VCRUNTIME140.dll", "ucrtbase.dll", "msvcrt.dll"] {
        let Ok(module) = process.module(module_name) else {
            continue;
        };
        let Some(found) = exports(&module) else {
            continue;
        };
        for (name, stub) in names {
            if let Some(&rva) = found.get(name) {
                stubs.insert(module.base() + u64::from(rva), stub);
            }
        }
    }
    stubs
}
