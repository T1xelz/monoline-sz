//! Standard bytecode → code the game's interpreter runs: the reverse of
//! [`translate`](super::code::translate).
//!
//! Each standard instruction gets a custom opcode of the format that
//! translates back to it; when several do, the narrowest is taken. Branches
//! and switches are re-laid out, because instruction widths differ. In a
//! linked class field and invoke operands name constant pool cache entries
//! (little-endian) and string `ldc` becomes `fast_aldc` with the index of the
//! resolved reference, as the interpreter's rewriter leaves them.
//!
//! Code shorter than the method it replaces is placed after `nop`s: then no
//! cut-off old instruction is left at the end, and switches are aligned from
//! the real start.
//!
//! The result is translated back and must give the same instructions, so a
//! wrong choice is an error, never wrong code.

use std::collections::HashMap;

use crate::{Error, Result};

use super::code;
use super::format::Format;
use super::pool::{self, Pool};
use super::runtime::{Linked, Live};

const NOP: u8 = 0x00;
const LDC: u8 = 0x12;
const LDC_W: u8 = 0x13;
const RETURN: u8 = 0xb1;
const INVOKEDYNAMIC: u8 = 0xba;
const WIDE: u8 = 0xc4;
const TABLESWITCH: u8 = 0xaa;
const LOOKUPSWITCH: u8 = 0xab;
const GOTO_W: u8 = 0xc8;
const JSR_W: u8 = 0xc9;

/// Field and invoke instructions: their operand names a cache entry once linked.
const MEMBER_OPCODES: std::ops::RangeInclusive<u8> = 0xb2..=0xb9;

/// Encode `code` (standard bytecode) for a class whose constant pool is
/// `pool`. `remap` gives the index in `pool` of each constant pool index the
/// code names; `linked` holds the caches of a linked class. `padding` custom
/// `nop` bytes come first.
///
/// # Errors
///
/// The code has an instruction the format cannot express (`invokedynamic`,
/// `jsr`), names a constant `remap` has no index for, or a branch no longer fits.
pub fn encode(
    code: &[u8],
    pool: &Pool,
    format: &Format,
    linked: Option<&Linked>,
    remap: impl Fn(u16) -> Option<u16>,
    padding: usize,
) -> Result<Vec<u8>> {
    Ok(encode_mapped(code, pool, format, linked, remap, padding)?.0)
}

/// [`encode`], with the offset in the result of each instruction of `code` and of its end.
pub(crate) fn encode_mapped(
    code: &[u8],
    pool: &Pool,
    format: &Format,
    linked: Option<&Linked>,
    remap: impl Fn(u16) -> Option<u16>,
    padding: usize,
) -> Result<(Vec<u8>, HashMap<usize, usize>)> {
    let encoder = Encoder::new(pool, format, linked);
    let mut custom = Output::default();
    let mut standard = Output::default();
    if padding > 0 {
        let nop = encoder.narrow(NOP)?;
        custom.bytes.resize(padding, nop);
        standard.bytes.resize(padding, NOP);
    }
    let mut cursor = 0;

    while cursor < code.len() {
        custom.start(cursor);
        standard.start(cursor);
        cursor = encoder.instruction(code, cursor, &remap, &mut custom, &mut standard)?;
    }

    custom.start(code.len());
    let starts = custom.starts.clone();
    let custom = custom.finish(code.len())?;
    let standard = standard.finish(code.len())?;
    let live = Live {
        opcodes: &format.runtime,
        linked,
    };
    let back = code::translate(&custom, pool, format, Some(&live))?;
    ensure!(
        back.code == standard,
        "encoded code does not translate back to the same instructions"
    );
    Ok((custom, starts))
}

struct Encoder<'e> {
    pool: &'e Pool,
    format: &'e Format,
    linked: Option<&'e Linked>,
    /// Standard opcode → custom opcodes and their widths, narrowest first.
    candidates: HashMap<u8, Vec<(u8, u8)>>,
    /// A custom `return`, closing the probes.
    return_opcode: u8,
}

impl<'e> Encoder<'e> {
    fn new(pool: &'e Pool, format: &'e Format, linked: Option<&'e Linked>) -> Self {
        let opcodes = &format.opcodes;
        let mut candidates: HashMap<u8, Vec<(u8, u8)>> = HashMap::new();
        for custom in 0..=u8::MAX {
            let special = custom == opcodes.wide_prefix
                || format.transforms.by_opcode.contains_key(&custom)
                || opcodes.branches[usize::from(custom)].is_some()
                || opcodes.switches[usize::from(custom)].is_some();
            if let (false, Some((width, standard))) =
                (special, opcodes.instructions[usize::from(custom)])
            {
                candidates
                    .entry(standard)
                    .or_default()
                    .push((custom, width));
            }
        }
        for list in candidates.values_mut() {
            list.sort_by_key(|&(custom, width)| (width, custom));
        }
        let mut encoder = Self {
            pool,
            format,
            linked,
            candidates,
            return_opcode: 0,
        };
        encoder.return_opcode = encoder.narrow(RETURN).unwrap_or_default();
        encoder
    }

    /// The custom opcode of one byte for `standard`, which has no operand.
    fn narrow(&self, standard: u8) -> Result<u8> {
        self.candidates
            .get(&standard)
            .and_then(|list| list.iter().find(|&&(_, width)| width == 1))
            .map(|&(custom, _)| custom)
            .ok_or_else(|| Error::Record(format!("no one-byte custom opcode for {standard:#04x}")))
    }

    /// Encode the instruction at `cursor`; returns the offset after it.
    fn instruction(
        &self,
        code: &[u8],
        cursor: usize,
        remap: &impl Fn(u16) -> Option<u16>,
        custom: &mut Output,
        standard: &mut Output,
    ) -> Result<usize> {
        let opcode = code[cursor];
        let operand = |length: usize| {
            code.get(cursor + 1..cursor + 1 + length).ok_or_else(|| {
                Error::Record(format!(
                    "instruction {opcode:#04x} at {cursor} runs past the code"
                ))
            })
        };

        match opcode {
            0x99..=0xa7 | 0xc6 | 0xc7 | GOTO_W => {
                let width = if opcode == GOTO_W { 4 } else { 2 };
                let displacement = signed(operand(width)?);
                for (output, emitted) in [
                    (&mut *custom, self.branch(opcode)?),
                    (&mut *standard, opcode),
                ] {
                    let at = output.bytes.len();
                    output.bytes.push(emitted);
                    output.jump(cursor, displacement, at, width);
                }
                Ok(cursor + 1 + width)
            }
            TABLESWITCH | LOOKUPSWITCH => self.switch(code, cursor, custom, standard),
            WIDE => {
                let operation = *operand(1)?.first().expect("one byte");
                let length = if operation == 0x84 { 4 } else { 2 };
                let rest = operand(1 + length)?[1..].to_vec();
                let wide = self.wide(operation)?;
                custom
                    .bytes
                    .extend_from_slice(&[self.format.opcodes.wide_prefix, wide]);
                custom.bytes.extend_from_slice(&rest);
                standard.bytes.extend_from_slice(&[WIDE, operation]);
                standard.bytes.extend_from_slice(&rest);
                Ok(cursor + 2 + length)
            }
            INVOKEDYNAMIC | 0xa8 | 0xa9 | JSR_W => Err(Error::Record(format!(
                "instruction {opcode:#04x} at {cursor} is not supported"
            ))),
            _ => {
                let length = operand_length(opcode).ok_or_else(|| {
                    Error::Record(format!("unknown opcode {opcode:#04x} at {cursor}"))
                })?;
                let mut operand = operand(length)?.to_vec();
                let mut opcode = opcode;
                if let Some(index) = pool_index(opcode, &operand) {
                    let mapped = remap(index).ok_or_else(|| {
                        Error::Record(format!(
                            "constant pool entry {index} at {cursor} is not in the class"
                        ))
                    })?;
                    if opcode == LDC && mapped > 0xff {
                        opcode = LDC_W;
                        operand = vec![0, 0];
                    }
                    let width = if opcode == LDC { 1 } else { 2 };
                    operand[..width].copy_from_slice(&mapped.to_be_bytes()[2 - width..]);
                }
                self.plain(opcode, &operand, custom, standard)?;
                Ok(cursor + 1 + length)
            }
        }
    }

    /// An instruction mapped one to one: the first candidate that translates back.
    fn plain(
        &self,
        opcode: u8,
        operand: &[u8],
        custom: &mut Output,
        standard: &mut Output,
    ) -> Result<()> {
        if let Some(linked) = self.linked
            && matches!(opcode, LDC | LDC_W)
        {
            let index = u16::from_be_bytes(if opcode == LDC {
                [0, operand[0]]
            } else {
                [operand[0], operand[1]]
            });
            if self.pool.tag(index) == Some(pool::STRING) {
                let reference = first_entry(&linked.references, index, "resolved reference")?;
                let runtime = &self.format.runtime;
                if let Ok(narrow) = u8::try_from(reference) {
                    custom.bytes.extend_from_slice(&[runtime.fast_aldc, narrow]);
                } else {
                    custom.bytes.push(runtime.fast_aldc_w);
                    custom.bytes.extend_from_slice(&reference.to_le_bytes());
                }
                standard.bytes.push(LDC_W);
                standard.bytes.extend_from_slice(&index.to_be_bytes());
                return Ok(());
            }
        }

        let mut expected = vec![opcode];
        expected.extend_from_slice(operand);
        let candidates = self.candidates.get(&opcode).map_or(&[][..], Vec::as_slice);
        for &(candidate, width) in candidates {
            let Some(padding) = usize::from(width).checked_sub(1 + operand.len()) else {
                continue;
            };
            let mut bytes = vec![candidate];
            bytes.extend_from_slice(operand);
            bytes.resize(bytes.len() + padding, 0);
            if self.translates_to(&bytes, &expected) {
                if let Some(linked) = self.linked
                    && MEMBER_OPCODES.contains(&opcode)
                {
                    let index = u16::from_be_bytes([operand[0], operand[1]]);
                    let entry = first_entry(&linked.cache, index, "constant pool cache entry")?;
                    bytes[1..3].copy_from_slice(&entry.to_le_bytes());
                }
                custom.bytes.extend_from_slice(&bytes);
                standard.bytes.extend_from_slice(&expected);
                return Ok(());
            }
        }
        Err(Error::Record(format!(
            "no custom opcode encodes {opcode:#04x} {operand:02x?}"
        )))
    }

    /// `bytes` and a `return` translate (with pool indexes) to `expected` and a `return`.
    fn translates_to(&self, bytes: &[u8], expected: &[u8]) -> bool {
        let mut probe = bytes.to_vec();
        probe.push(self.return_opcode);
        code::translate(&probe, self.pool, self.format, None).is_ok_and(|translated| {
            translated.code.len() == expected.len() + 1
                && translated.code.starts_with(expected)
                && translated.code.last() == Some(&RETURN)
        })
    }

    fn switch(
        &self,
        code: &[u8],
        cursor: usize,
        custom: &mut Output,
        standard: &mut Output,
    ) -> Result<usize> {
        let opcode = code[cursor];
        let custom_opcode = (0..=u8::MAX)
            .find(|&custom| self.format.opcodes.switches[usize::from(custom)] == Some(opcode))
            .ok_or_else(|| Error::Record(format!("no custom opcode for switch {opcode:#04x}")))?;
        let word = |at: usize| -> Result<i32> {
            code.get(at..at + 4)
                .map(|bytes| i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
                .ok_or_else(|| Error::Record(format!("switch at {cursor} runs past the code")))
        };

        let start = (cursor + 4) & !3;
        let default = word(start)?;
        let (header, targets): (Vec<i32>, Vec<(Option<i32>, i32)>) = if opcode == TABLESWITCH {
            let (first, last) = (word(start + 4)?, word(start + 8)?);
            let count = usize::try_from(i64::from(last) - i64::from(first) + 1)
                .ok()
                .filter(|&count| count > 0 && start + 12 + 4 * count <= code.len())
                .ok_or_else(|| Error::Record(format!("tableswitch at {cursor} is invalid")))?;
            let targets = (0..count)
                .map(|index| Ok((None, word(start + 12 + 4 * index)?)))
                .collect::<Result<_>>()?;
            (vec![first, last], targets)
        } else {
            let count = usize::try_from(word(start + 4)?)
                .ok()
                .filter(|&count| start + 8 + 8 * count <= code.len())
                .ok_or_else(|| Error::Record(format!("lookupswitch at {cursor} is invalid")))?;
            let targets: Vec<(Option<i32>, i32)> = (0..count)
                .map(|index| {
                    let at = start + 8 + 8 * index;
                    Ok((Some(word(at)?), word(at + 4)?))
                })
                .collect::<Result<_>>()?;
            ensure!(
                targets.windows(2).all(|pair| pair[0].0 < pair[1].0),
                "lookupswitch at {cursor} keys are not sorted and unique"
            );
            let count = i32::try_from(count).expect("bounded by the code");
            (vec![count], targets)
        };

        for (output, emitted) in [(&mut *custom, custom_opcode), (&mut *standard, opcode)] {
            let at = output.bytes.len();
            output.bytes.push(emitted);
            while !output.bytes.len().is_multiple_of(4) {
                output.bytes.push(0);
            }
            output.jump(cursor, i64::from(default), at, 4);
            for value in &header {
                output.bytes.extend_from_slice(&value.to_be_bytes());
            }
            for &(key, target) in &targets {
                if let Some(key) = key {
                    output.bytes.extend_from_slice(&key.to_be_bytes());
                }
                output.jump(cursor, i64::from(target), at, 4);
            }
        }
        let table = if opcode == TABLESWITCH { 12 } else { 8 };
        let pair = if opcode == TABLESWITCH { 4 } else { 8 };
        Ok(start + table + pair * targets.len())
    }

    fn branch(&self, standard: u8) -> Result<u8> {
        (0..=u8::MAX)
            .find(|&custom| self.format.opcodes.branches[usize::from(custom)] == Some(standard))
            .ok_or_else(|| Error::Record(format!("no custom opcode for branch {standard:#04x}")))
    }

    fn wide(&self, operation: u8) -> Result<u8> {
        let opcodes = &self.format.opcodes;
        (0..=u8::MAX)
            .find(|&custom| {
                opcodes.wide_operations[usize::from(custom)]
                    && opcodes.instructions[usize::from(custom)].map(|(_, standard)| standard)
                        == Some(operation)
                    && (operation == 0x84) == (custom == opcodes.wide_iinc)
            })
            .ok_or_else(|| Error::Record(format!("no custom opcode for wide {operation:#04x}")))
    }
}

/// Code being written, with its branches patched at the end.
#[derive(Default)]
struct Output {
    bytes: Vec<u8>,
    /// Offset in the source code → offset here.
    starts: HashMap<usize, usize>,
    jumps: Vec<Jump>,
}

struct Jump {
    /// Source offsets of the instruction and of its target.
    from: usize,
    target: i64,
    /// Offset here of the instruction and of the displacement to write.
    instruction: usize,
    patch: usize,
    width: usize,
}

impl Output {
    fn start(&mut self, source: usize) {
        self.starts.insert(source, self.bytes.len());
    }

    /// A displacement of `width` bytes, written once all offsets are known.
    fn jump(&mut self, from: usize, displacement: i64, instruction: usize, width: usize) {
        self.jumps.push(Jump {
            from,
            target: i64::try_from(from).expect("code offsets are small") + displacement,
            instruction,
            patch: self.bytes.len(),
            width,
        });
        self.bytes.resize(self.bytes.len() + width, 0);
    }

    fn finish(mut self, end: usize) -> Result<Vec<u8>> {
        for jump in &self.jumps {
            let target = usize::try_from(jump.target)
                .ok()
                .filter(|&target| target < end)
                .and_then(|target| self.starts.get(&target))
                .ok_or_else(|| {
                    Error::Record(format!("branch at {} jumps to {}", jump.from, jump.target))
                })?;
            let displacement = i64::try_from(*target).expect("small")
                - i64::try_from(jump.instruction).expect("small");
            let too_far = || Error::Record(format!("branch at {} is too far", jump.from));
            let bytes = &mut self.bytes[jump.patch..jump.patch + jump.width];
            if jump.width == 2 {
                bytes.copy_from_slice(
                    &i16::try_from(displacement)
                        .map_err(|_| too_far())?
                        .to_be_bytes(),
                );
            } else {
                bytes.copy_from_slice(
                    &i32::try_from(displacement)
                        .map_err(|_| too_far())?
                        .to_be_bytes(),
                );
            }
        }
        Ok(self.bytes)
    }
}

/// Operand bytes of a standard instruction that is not a branch, switch or `wide`.
fn operand_length(opcode: u8) -> Option<usize> {
    match opcode {
        0x00..=0x0f
        | 0x1a..=0x35
        | 0x3b..=0x83
        | 0x85..=0x98
        | 0xac..=0xb1
        | 0xbe
        | 0xbf
        | 0xc2
        | 0xc3 => Some(0),
        0x10 | LDC | 0x15..=0x19 | 0x36..=0x3a | 0xbc => Some(1),
        0x11 | LDC_W | 0x14 | 0x84 | 0xb2..=0xb8 | 0xbb | 0xbd | 0xc0 | 0xc1 => Some(2),
        0xc5 => Some(3),
        0xb9 => Some(4),
        _ => None,
    }
}

/// The constant pool index the operand names, if the instruction names one.
fn pool_index(opcode: u8, operand: &[u8]) -> Option<u16> {
    match opcode {
        LDC => Some(u16::from(operand[0])),
        LDC_W | 0x14 | 0xb2..=0xb9 | 0xbb | 0xbd | 0xc0 | 0xc1 | 0xc5 => {
            Some(u16::from_be_bytes([operand[0], operand[1]]))
        }
        _ => None,
    }
}

/// The first position of `index` in `indexes`: the cache entry that names it.
fn first_entry(indexes: &[u16], index: u16, what: &str) -> Result<u16> {
    indexes
        .iter()
        .position(|&entry| entry == index)
        .map(|position| u16::try_from(position).expect("caches have u16 indexes"))
        .ok_or_else(|| Error::Record(format!("constant pool entry {index} has no {what}")))
}

fn signed(bytes: &[u8]) -> i64 {
    if bytes.len() == 2 {
        i64::from(i16::from_be_bytes([bytes[0], bytes[1]]))
    } else {
        i64::from(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}
