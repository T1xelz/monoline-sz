//! Methods a class declares: names, flags and code from `Method` and `ConstMethod`.
//!
//! The method array is reached by emulating the measured `Klass` slot; names,
//! descriptors and code sizes the protector keeps encoded are read by calling
//! its decoders in the emulator. Code stays in the protected form the
//! interpreter runs: translating it is the class dump's job.

use sz_emulator::Emulator;

use crate::memory::{Memory, u16_at, u64_at};
use crate::{Error, Jvm, Result};

const NATIVE: u16 = 0x0100;
const ABSTRACT: u16 = 0x0400;

/// `ConstMethod` flags (`HotSpot` 8 meanings): tables stored after the code.
const HAS_CHECKED_EXCEPTIONS: u16 = 0x0002;
const HAS_EXCEPTION_TABLE: u16 = 0x0008;
const HAS_GENERIC_SIGNATURE: u16 = 0x0010;
const HAS_METHOD_PARAMETERS: u16 = 0x0020;
const IS_OVERPASS: u16 = 0x0040;
/// One annotation pointer at the very end per flag.
const ANNOTATIONS: u16 = 0x0780;

/// Bytes of one entry of each table, and of a length word.
const CHECKED_EXCEPTION: u64 = 2;
const EXCEPTION_HANDLER: u64 = 8;
const METHOD_PARAMETER: u64 = 4;
const LENGTH: u64 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Method {
    /// `Klass` of the class that declares the method.
    pub class: u64,
    /// The `Method` in the game's memory.
    pub address: u64,
    pub name: String,
    pub descriptor: String,
    pub flags: u16,
    /// `None` for native and abstract methods.
    pub code: Option<Code>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    /// Where the bytecode is in the game's memory.
    pub address: u64,
    /// Bytecode as the game's interpreter runs it (protected opcodes, rewritten operands).
    pub bytes: Vec<u8>,
    pub max_stack: u16,
    pub max_locals: u16,
    /// Body of the `StackMapTable` attribute, empty when there is none.
    pub stack_map: Vec<u8>,
    pub handlers: Vec<Handler>,
}

/// One entry of the exception table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handler {
    pub start: u16,
    pub end: u16,
    pub handler: u16,
    /// Constant pool index of the caught class, 0 for any.
    pub catch_type: u16,
}

impl Jvm {
    /// Methods `klass` declares, in the order the JVM keeps them (sorted by
    /// name). Methods the JVM generated (overpasses) are left out. Arrays have none.
    ///
    /// # Errors
    ///
    /// The constant pool, the method array or a method cannot be read, or the
    /// records do not hold together.
    pub fn declared_methods(&self, klass: u64) -> Result<Vec<Method>> {
        let memory = Memory::new(&self.process);
        let unreadable = || Error::Classes(format!("Klass at {klass:#x} cannot be read"));
        let layout_helper = memory.u32(klass + 8).ok_or_else(unreadable)?.cast_signed();
        let count = memory
            .u16(klass + u64::from(self.layout.klass_method_count))
            .ok_or_else(unreadable)?;
        if layout_helper < 0 || count == 0 {
            return Ok(Vec::new());
        }

        let pool = self.constant_pool(klass)?;
        let array = self.method_array(klass, pool, count)?;
        let bytes = memory
            .read(array + 8, 8 * usize::from(count))
            .ok_or_else(unreadable)?;

        let emulator = self.emulator(&memory);
        let reader = MethodReader {
            jvm: self,
            memory: &memory,
            emulator: &emulator,
            klass,
            pool,
        };
        let mut methods = Vec::new();
        for index in 0..usize::from(count) {
            if let Some(method) = reader.read(u64_at(&bytes, 8 * index))? {
                methods.push(method);
            }
        }
        self.keep_thread(&emulator);
        Ok(methods)
    }

    /// The method array of `klass`: `count` methods whose `ConstMethod` points at `pool`.
    fn method_array(&self, klass: u64, pool: u64, count: u16) -> Result<u64> {
        let layout = &self.layout;
        self.emulate(klass, layout.slot_method_array, |memory, registers| {
            registers.iter().copied().find(|&value| {
                value >= 0x10000
                    && value.is_multiple_of(8)
                    && memory.u32(value) == Some(u32::from(count))
                    && memory
                        .u64(value + 8)
                        .and_then(|method| {
                            memory.u64(method + u64::from(layout.method_const_method))
                        })
                        .and_then(|constants| {
                            memory.u64(constants + u64::from(layout.const_method_constants))
                        })
                        == Some(pool)
            })
        })
        .ok_or_else(|| Error::Classes(format!("no method array for Klass at {klass:#x}")))
    }
}

/// Reads the methods of one class with one emulator.
struct MethodReader<'r, 'm> {
    jvm: &'r Jvm,
    memory: &'r Memory<'r>,
    emulator: &'r Emulator<'m>,
    klass: u64,
    pool: u64,
}

impl MethodReader<'_, '_> {
    /// The method at `address`, or `None` when the JVM generated it.
    fn read(&self, address: u64) -> Result<Option<Method>> {
        let layout = &self.jvm.layout;
        let invalid = |what: &str| {
            Error::Classes(format!(
                "method at {address:#x} of Klass {:#x}: {what}",
                self.klass
            ))
        };

        let const_method = self
            .memory
            .u64(address + u64::from(layout.method_const_method))
            .ok_or_else(|| invalid("cannot be read"))?;
        let header = self
            .memory
            .read(const_method, layout.const_method_code as usize)
            .ok_or_else(|| invalid("ConstMethod cannot be read"))?;
        if u64_at(&header, layout.const_method_constants as usize) != self.pool {
            return Err(invalid("its ConstMethod belongs to another class"));
        }
        let const_flags = u16_at(&header, layout.const_method_flags as usize);
        if const_flags & IS_OVERPASS != 0 {
            return Ok(None);
        }

        let name = self.decoded_symbol(address, layout.method_name_decoder)?;
        let descriptor = self.decoded_symbol(address, layout.method_signature_decoder)?;
        let flags = self
            .memory
            .u16(address + u64::from(layout.method_flags))
            .ok_or_else(|| invalid("cannot be read"))?;

        let code = if flags & (NATIVE | ABSTRACT) == 0 {
            Some(
                self.code(address, const_method, &header)
                    .map_err(|what| invalid(&what))?,
            )
        } else {
            None
        };
        Ok(Some(Method {
            class: self.klass,
            address,
            name,
            descriptor,
            flags,
            code,
        }))
    }

    /// Text of the constant pool symbol whose index `decoder` gives for `method`.
    fn decoded_symbol(&self, method: u64, decoder: u32) -> Result<String> {
        let index = self
            .call(decoder, method)
            .ok_or_else(|| Error::Classes(format!("cannot decode method at {method:#x}")))?;
        self.jvm.pool_symbol(self.memory, self.pool, index)
    }

    fn call(&self, decoder: u32, method: u64) -> Option<u16> {
        let value = self
            .emulator
            .call(self.jvm.code.start + u64::from(decoder), method)?;
        Some((value & 0xffff) as u16)
    }

    fn code(
        &self,
        method: u64,
        const_method: u64,
        header: &[u8],
    ) -> std::result::Result<Code, String> {
        let layout = &self.jvm.layout;
        let start = u64::from(layout.const_method_code);
        let size = 8 * u64::from(crate::memory::u32_at(
            header,
            layout.const_method_size as usize,
        ));
        let length = self
            .call(layout.method_code_size_decoder, method)
            .ok_or("cannot decode the code size")?;
        if length == 0 || start + u64::from(length) > size {
            return Err(format!(
                "code size {length} does not fit the ConstMethod of {size} bytes"
            ));
        }

        let read = |address: u64, length: u64| {
            usize::try_from(length)
                .ok()
                .and_then(|length| self.memory.read(address, length))
                .ok_or_else(|| format!("{length} bytes at {address:#x} cannot be read"))
        };
        let bytes = read(const_method + start, u64::from(length))?;

        let stack_map = match u64_at(header, layout.const_method_stack_map as usize) {
            0 => Vec::new(),
            table => {
                let length = self
                    .memory
                    .u32(table)
                    .ok_or("the stack map cannot be read")?;
                read(table + 4, u64::from(length))?
            }
        };

        let flags = u16_at(header, layout.const_method_flags as usize);
        let handlers = if flags & HAS_EXCEPTION_TABLE == 0 {
            Vec::new()
        } else {
            let tables = Tables {
                memory: self.memory,
                code_end: const_method + start + u64::from(length),
            };
            tables.handlers(const_method + size, flags)?
        };

        Ok(Code {
            address: const_method + start,
            bytes,
            max_stack: u16_at(header, layout.const_method_max_stack as usize),
            max_locals: u16_at(header, layout.const_method_max_locals as usize),
            stack_map,
            handlers,
        })
    }
}

/// The tables after the code of one `ConstMethod`.
struct Tables<'m> {
    memory: &'m Memory<'m>,
    /// Tables cannot start before this.
    code_end: u64,
}

impl Tables<'_> {
    /// The exception table, found the way `HotSpot` 8 does: walking back from the
    /// end over the annotation pointers, the generic signature, the method
    /// parameters and the checked exceptions. The local variable table, when
    /// there is one, lies before it.
    fn handlers(&self, end: u64, flags: u16) -> std::result::Result<Vec<Handler>, String> {
        let annotations = u64::from((flags & ANNOTATIONS).count_ones());
        // The address of the length word of the next table, going back.
        let mut length_word = end - 8 * annotations - LENGTH;
        if flags & HAS_GENERIC_SIGNATURE != 0 {
            length_word -= LENGTH;
        }
        for (flag, entry) in [
            (HAS_METHOD_PARAMETERS, METHOD_PARAMETER),
            (HAS_CHECKED_EXCEPTIONS, CHECKED_EXCEPTION),
        ] {
            if flags & flag != 0 {
                length_word = self.entries_start(length_word, entry)? - LENGTH;
            }
        }

        let start = self.entries_start(length_word, EXCEPTION_HANDLER)?;
        let bytes = self
            .memory
            .read(start, usize::try_from(length_word - start).unwrap_or(0))
            .ok_or("the exception table cannot be read")?;
        Ok(bytes
            .as_chunks::<8>() // EXCEPTION_HANDLER: four u16
            .0
            .iter()
            .map(|entry| Handler {
                start: u16_at(entry, 0),
                end: u16_at(entry, 2),
                handler: u16_at(entry, 4),
                catch_type: u16_at(entry, 6),
            })
            .collect())
    }

    /// Where the entries of the table whose length word is at `length_word` start.
    fn entries_start(&self, length_word: u64, entry: u64) -> std::result::Result<u64, String> {
        let count = self
            .memory
            .u16(length_word)
            .ok_or("a table after the code cannot be read")?;
        length_word
            .checked_sub(entry * u64::from(count))
            .filter(|&start| start >= self.code_end)
            .ok_or_else(|| format!("a table of {count} entries overlaps the code"))
    }
}
