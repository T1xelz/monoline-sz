//! Code the game's interpreter runs → a standard `Code` attribute.
//!
//! The interpreter runs the same custom opcodes as the archive, and more once it
//! links a class: quickened field access, combined instructions, and operands
//! rewritten to name entries of the class's caches instead of constant pool
//! indexes. [`Linked`] maps those back. Opcodes only the interpreter writes are
//! in the `[runtime]` section of the format.

use crate::{Error, Result};

use super::attributes;
use super::code::{self, Positions};
use super::format::{Format, Runtime};
use super::pool::{self, Pool};

const LDC_W: u8 = 0x13;
const ILOAD: u8 = 0x15;
const ALOAD_0: u8 = 0x2a;
const GETFIELD: u8 = 0xb4;

/// Field and invoke instructions: their operand names a cache entry once linked.
const MEMBER_OPCODES: std::ops::RangeInclusive<u8> = 0xb2..=0xb9;

/// The method's code as the interpreter keeps it.
pub struct RuntimeCode<'c> {
    pub bytes: &'c [u8],
    pub max_stack: u16,
    pub max_locals: u16,
    /// Body of the `StackMapTable` attribute, empty when there is none.
    pub stack_map: &'c [u8],
    /// Exception table: start, end, handler, caught class.
    pub handlers: &'c [[u16; 4]],
}

/// Constant pool indexes of the caches of a linked class.
pub struct Linked {
    /// Of each constant pool cache entry.
    pub cache: Vec<u16>,
    /// Of each resolved reference.
    pub references: Vec<u16>,
}

/// The `Code` attribute body (name and length not included) of `code`.
/// `linked` is `None` for a class the interpreter has not linked: its operands
/// are still constant pool indexes. `stack_map_name` is the `Utf8` index of
/// `StackMapTable`, needed when the code has a stack map.
///
/// # Errors
///
/// The code does not translate, or its tables do not match it.
pub fn code_attribute(
    code: &RuntimeCode,
    pool: &Pool,
    linked: Option<&Linked>,
    format: &Format,
    stack_map_name: Option<u16>,
) -> Result<Vec<u8>> {
    let live = Live {
        opcodes: &format.runtime,
        linked,
    };
    let translated = code::translate(code.bytes, pool, format, Some(&live))?;
    let length = u16::try_from(translated.code.len()).map_err(|_| {
        Error::Record(format!(
            "translated code is {} bytes",
            translated.code.len()
        ))
    })?;

    let mut out = Vec::with_capacity(16 + translated.code.len());
    out.extend_from_slice(&(code.max_stack + translated.extra_stack).to_be_bytes());
    out.extend_from_slice(&code.max_locals.to_be_bytes());
    out.extend_from_slice(&u32::from(length).to_be_bytes());
    out.extend_from_slice(&translated.code);

    let count = u16::try_from(code.handlers.len())
        .map_err(|_| Error::Record("more than 65535 exception handlers".to_owned()))?;
    out.extend_from_slice(&count.to_be_bytes());
    for &handler in code.handlers {
        out.extend_from_slice(&exception_handler(
            handler,
            &translated.positions,
            code.bytes.len(),
            pool,
        )?);
    }

    if code.stack_map.is_empty() {
        out.extend_from_slice(&0u16.to_be_bytes());
    } else {
        let name = stack_map_name
            .ok_or_else(|| Error::Record("no StackMapTable name for the stack map".to_owned()))?;
        let table = attributes::stack_map(
            code.stack_map,
            &translated.positions,
            code.bytes.len(),
            pool,
        )?;
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&name.to_be_bytes());
        let table_length = u32::try_from(table.len())
            .map_err(|_| Error::Record("stack map longer than 4 GiB".to_owned()))?;
        out.extend_from_slice(&table_length.to_be_bytes());
        out.extend_from_slice(&table);
    }
    Ok(out)
}

/// One exception table entry moved to the translated code.
fn exception_handler(
    [start, end, handler, catch]: [u16; 4],
    positions: &Positions,
    code_size: usize,
    pool: &Pool,
) -> Result<[u8; 8]> {
    let moved = [start, end, handler].map(|offset| positions.get(usize::from(offset)));
    ensure!(
        moved.iter().all(Option::is_some) && start < end && usize::from(handler) < code_size,
        "exception handler {start}..{end} -> {handler} does not match the code"
    );
    if catch != 0 {
        pool.check(catch, pool::CLASS)?;
    }

    let mut out = [0; 8];
    for (at, offset) in moved.into_iter().enumerate() {
        let word = code::offset_word(offset.expect("checked above"))?;
        out[2 * at..2 * at + 2].copy_from_slice(&word.to_be_bytes());
    }
    out[6..].copy_from_slice(&catch.to_be_bytes());
    Ok(out)
}

/// Instructions the interpreter combines (see [`Runtime`]).
#[derive(Clone, Copy)]
enum Combined {
    Aldc,
    AldcWide,
    IloadPair,
    AloadGetfield,
}

/// What the translation needs for code the interpreter runs.
pub(crate) struct Live<'l> {
    pub opcodes: &'l Runtime,
    pub linked: Option<&'l Linked>,
}

impl Live<'_> {
    /// An instruction only the interpreter writes: (width, standard opcode).
    pub fn instruction(&self, opcode: u8) -> Option<(u8, u8)> {
        self.opcodes.instructions[usize::from(opcode)]
    }

    /// The constant pool index the operand of a field, invoke or class
    /// instruction (`standard`) names.
    pub fn member_index(&self, standard: u8, operand: &[u8]) -> Result<u16> {
        let operand = operand
            .get(..2)
            .ok_or_else(|| Error::Record(format!("{standard:#04x} without a u2 operand")))?;
        match self.linked {
            Some(linked) if MEMBER_OPCODES.contains(&standard) => {
                let entry = u16::from_le_bytes([operand[0], operand[1]]);
                linked_index(&linked.cache, entry, "constant pool cache entry")
            }
            _ => Ok(u16::from_be_bytes([operand[0], operand[1]])),
        }
    }

    /// A combined instruction at `cursor`, translated into `result`: the offset
    /// after it and the last standard opcode, or `None` for any other opcode.
    pub fn combined(
        &self,
        code: &[u8],
        cursor: usize,
        pool: &Pool,
        result: &mut Vec<u8>,
        positions: &mut [Option<usize>],
    ) -> Result<Option<(usize, u8)>> {
        let Some(combined) = self.kind(code[cursor]) else {
            return Ok(None);
        };
        let width = match combined {
            Combined::Aldc => 2,
            Combined::AldcWide => 3,
            Combined::IloadPair | Combined::AloadGetfield => 4,
        };
        let operand = code
            .get(cursor + 1..cursor + width)
            .ok_or_else(|| Error::Record(format!("instruction at {cursor} runs past the code")))?;

        let standard = match combined {
            Combined::IloadPair => {
                result.extend_from_slice(&[ILOAD, operand[0]]);
                positions[cursor + 2] = Some(result.len());
                result.extend_from_slice(&[ILOAD, operand[2]]);
                ILOAD
            }
            Combined::AloadGetfield => {
                let index = self.member_index(GETFIELD, &operand[1..])?;
                pool.check(index, pool::FIELD)?;
                result.extend_from_slice(&[ALOAD_0, GETFIELD]);
                result.extend_from_slice(&index.to_be_bytes());
                GETFIELD
            }
            Combined::Aldc | Combined::AldcWide => {
                let index = self.reference_index(operand)?;
                pool.check(index, pool::STRING)?;
                result.push(LDC_W);
                result.extend_from_slice(&index.to_be_bytes());
                LDC_W
            }
        };
        Ok(Some((cursor + width, standard)))
    }

    fn kind(&self, opcode: u8) -> Option<Combined> {
        let opcodes = self.opcodes;
        if opcode == opcodes.fast_aldc {
            Some(Combined::Aldc)
        } else if opcode == opcodes.fast_aldc_w {
            Some(Combined::AldcWide)
        } else if opcode == opcodes.iload_pair {
            Some(Combined::IloadPair)
        } else if opcodes.aload_getfield.contains(&opcode) {
            Some(Combined::AloadGetfield)
        } else {
            None
        }
    }

    /// The constant pool index of the string a `fast_aldc` operand names.
    fn reference_index(&self, operand: &[u8]) -> Result<u16> {
        let little = operand
            .iter()
            .rev()
            .fold(0, |value, &byte| value << 8 | u16::from(byte));
        match self.linked {
            Some(linked) => linked_index(&linked.references, little, "resolved reference"),
            None => Ok(operand
                .iter()
                .fold(0, |value, &byte| value << 8 | u16::from(byte))),
        }
    }
}

/// The nonzero constant pool index `indexes[entry]`.
fn linked_index(indexes: &[u16], entry: u16, what: &str) -> Result<u16> {
    indexes
        .get(usize::from(entry))
        .copied()
        .filter(|&index| index != 0)
        .ok_or_else(|| Error::Record(format!("no {what} {entry}")))
}
