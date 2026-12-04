//! Bytecode of the `Code` attribute: custom opcodes → standard ones.
//!
//! Most custom opcodes map one to one to a standard opcode, sometimes with a
//! wider operand. Branches and switches are re-laid out, because the standard
//! code has different lengths, so every offset is translated through
//! [`Positions`]. Transform opcodes stand for a chain of arithmetic and become
//! several standard instructions.

use std::collections::HashSet;

use crate::{Error, Result};

use super::attributes;
use super::format::{Arithmetic, Chain, Format, TransformKind};
use super::pool::{self, Pool};
use super::runtime::Live;

// Standard opcodes the translation needs to know.
const NOP: u8 = 0x00;
const BIPUSH: u8 = 0x10;
const SIPUSH: u8 = 0x11;
const LDC: u8 = 0x12;
const LDC_W: u8 = 0x13;
const LDC2_W: u8 = 0x14;
const IINC: u8 = 0x84;
const I2S: u8 = 0x93;
const TABLESWITCH: u8 = 0xaa;
const INVOKESPECIAL: u8 = 0xb7;
const INVOKESTATIC: u8 = 0xb8;
const INVOKEINTERFACE: u8 = 0xb9;
const WIDE: u8 = 0xc4;
const MULTIANEWARRAY: u8 = 0xc5;
const GOTO_W: u8 = 0xc8;

/// Standard opcode → the constant pool tag its index must point at.
fn reference_tag(opcode: u8) -> Option<u8> {
    match opcode {
        0xb2..=0xb5 => Some(pool::FIELD),
        0xb6..=0xb8 => Some(pool::METHOD),
        0xb9 => Some(pool::INTERFACE_METHOD),
        0xbb | 0xbd | 0xc0 | 0xc1 => Some(pool::CLASS),
        _ => None,
    }
}

/// Opcodes after which execution cannot fall off the end of the code.
fn is_terminal(opcode: u8) -> bool {
    matches!(opcode, 0xac..=0xb1 | 0xbf | 0xa7 | 0xc8 | 0xaa | 0xab)
}

/// Translate the custom `Code` attribute payload into a standard one.
pub(crate) fn attribute(payload: &[u8], pool: &Pool, format: &Format) -> Result<Vec<u8>> {
    ensure!(
        payload.len() >= 8,
        "Code attribute is {} bytes, shorter than its header",
        payload.len()
    );

    let size_word = u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let size = usize::try_from(format.code.size.apply32(size_word)).expect("u32 fits in usize");
    let max_locals = format
        .code
        .max_locals
        .apply16(u16::from_be_bytes([payload[4], payload[5]]));

    // max_stack is little-endian and shifted left by 6.
    let stack_word = u16::from_le_bytes([payload[6], payload[7]]);
    ensure!(
        stack_word.trailing_zeros() >= 6,
        "max_stack word {stack_word:#06x} has low bits set"
    );

    let end = 8 + size;
    ensure!(
        end + 4 <= payload.len(),
        "code of {size} bytes does not fit the attribute"
    );

    let translated = translate(&payload[8..end], pool, format, None)?;
    ensure!(
        translated.code.len() <= 65535,
        "translated code is {} bytes",
        translated.code.len()
    );

    let mut cursor = end;
    let handlers = exception_table(payload, &mut cursor, &translated.positions, size, pool)?;
    let (count, nested) =
        attributes::code_nested(payload, &mut cursor, &translated.positions, size, pool)?;
    ensure!(
        cursor == payload.len(),
        "{} bytes after the Code attributes",
        payload.len() - cursor
    );

    let max_stack = (stack_word >> 6) + translated.extra_stack;
    let code_length = u32::try_from(translated.code.len()).expect("checked above");

    let mut out = Vec::with_capacity(12 + translated.code.len() + handlers.len() + nested.len());
    out.extend_from_slice(&max_stack.to_be_bytes());
    out.extend_from_slice(&max_locals.to_be_bytes());
    out.extend_from_slice(&code_length.to_be_bytes());
    out.extend_from_slice(&translated.code);
    out.extend_from_slice(&handlers);
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&nested);
    Ok(out)
}

pub(crate) fn exception_table(
    payload: &[u8],
    cursor: &mut usize,
    positions: &Positions,
    size: usize,
    pool: &Pool,
) -> Result<Vec<u8>> {
    let count = attributes::u16_at(payload, *cursor)?;
    *cursor += 2;

    let mut out = count.to_be_bytes().to_vec();
    for _ in 0..count {
        let [start, stop, handler, catch] =
            [0, 2, 4, 6].map(|at| attributes::u16_at(payload, *cursor + at));
        let (start, stop, handler, catch) = (start?, stop?, handler?, catch?);
        *cursor += 8;

        let translated = [start, stop, handler].map(|offset| positions.get(usize::from(offset)));
        ensure!(
            translated.iter().all(Option::is_some) && start < stop && usize::from(handler) < size,
            "exception handler {start}..{stop} -> {handler} does not match the code"
        );
        if catch != 0 {
            pool.check(catch, pool::CLASS)?;
        }

        for value in translated.map(|offset| offset.expect("checked above")) {
            out.extend_from_slice(&offset_word(value)?.to_be_bytes());
        }
        out.extend_from_slice(&catch.to_be_bytes());
    }

    Ok(out)
}

// ---------------------------------------------------------------- translation

/// Custom code offset → standard code offset. The code end maps too.
pub(crate) struct Positions(pub(crate) Vec<Option<usize>>);

impl Positions {
    pub fn get(&self, offset: usize) -> Option<usize> {
        self.0.get(offset).copied().flatten()
    }
}

/// A standard code offset as the u16 that attributes store.
pub(crate) fn offset_word(offset: usize) -> Result<u16> {
    u16::try_from(offset)
        .map_err(|_| Error::Record(format!("code offset {offset} does not fit in 16 bits")))
}

pub(crate) struct Translated {
    pub code: Vec<u8>,
    pub positions: Positions,

    /// Stack slots the transform sequences need above the original `max_stack`.
    pub extra_stack: u16,
}

/// A branch to patch once all instructions are placed.
struct Branch {
    from: usize,
    target: i64,
    patch: usize,
    width: usize,
}

/// Translate custom code; `live` is the code the interpreter runs, with its own
/// opcodes and operands.
pub(crate) fn translate(
    code: &[u8],
    pool: &Pool,
    format: &Format,
    live: Option<&Live>,
) -> Result<Translated> {
    let opcodes = &format.opcodes;

    let mut result = Vec::with_capacity(code.len() * 2);
    let mut positions = vec![None; code.len() + 1];
    let mut branches = Vec::new();
    let mut extra_stack = 0;
    let mut last = NOP;
    let mut cursor = 0;

    while cursor < code.len() {
        let opcode = code[cursor];
        positions[cursor] = Some(result.len());

        if let Some(live) = live
            && let Some((end, standard)) =
                live.combined(code, cursor, pool, &mut result, &mut positions)?
        {
            last = standard;
            cursor = end;
            continue;
        }

        if let Some((kind, chains)) = format.transforms.by_opcode.get(&opcode) {
            ensure!(
                cursor + 2 <= code.len(),
                "transform at {cursor} has no selector"
            );
            let chain = chains.get(&code[cursor + 1]);

            last = emit_transform(*kind, chain, &mut result);
            if chain.is_some() {
                extra_stack = extra_stack.max(if *kind == TransformKind::Long { 4 } else { 2 });
            }
            cursor += 2;
            continue;
        }

        if opcode == opcodes.wide_prefix {
            (cursor, last) = translate_wide(code, cursor, format, &mut result)?;
            continue;
        }

        if let Some(switch) = opcodes.switches[usize::from(opcode)] {
            last = switch;
            cursor = translate_switch(code, cursor, switch, &mut result, &mut branches)?;
            continue;
        }

        if let Some(branch) = opcodes.branches[usize::from(opcode)] {
            last = branch;
            let width = if branch == GOTO_W { 4 } else { 2 };
            ensure!(
                cursor + 1 + width <= code.len(),
                "branch at {cursor} runs past the code"
            );

            let displacement = if width == 2 {
                i64::from(i16::from_be_bytes([code[cursor + 1], code[cursor + 2]]))
            } else {
                i64::from(i32_at(code, cursor + 1)?)
            };

            branches.push(Branch {
                from: cursor,
                target: offset_i64(cursor) + displacement,
                patch: result.len() + 1,
                width,
            });
            result.push(branch);
            result.resize(result.len() + width, 0);
            cursor += 1 + width;
            continue;
        }

        let (width, standard) = live
            .and_then(|live| live.instruction(opcode))
            .or(opcodes.instructions[usize::from(opcode)])
            .ok_or_else(|| Error::Record(format!("unknown opcode {opcode:#04x} at {cursor}")))?;
        let end = cursor + usize::from(width);
        ensure!(
            end <= code.len(),
            "instruction {opcode:#04x} at {cursor} runs past the code"
        );

        last = standard;
        result.push(standard);
        translate_operand(&code[cursor + 1..end], standard, pool, live, &mut result)?;
        cursor = end;
    }

    ensure!(
        !result.is_empty() && is_terminal(last),
        "code does not end with a return, throw or jump"
    );

    for branch in &branches {
        patch_branch(branch, code.len(), &positions, &mut result)?;
    }

    positions[code.len()] = Some(result.len());
    Ok(Translated {
        code: result,
        positions: Positions(positions),
        extra_stack,
    })
}

/// A `wide` instruction: the offset after it and its standard operation.
fn translate_wide(
    code: &[u8],
    cursor: usize,
    format: &Format,
    result: &mut Vec<u8>,
) -> Result<(usize, u8)> {
    let opcodes = &format.opcodes;
    ensure!(cursor + 1 < code.len(), "wide at {cursor} has no operation");
    let operation = code[cursor + 1];
    let instruction = opcodes.instructions[usize::from(operation)];
    ensure!(
        opcodes.wide_operations[usize::from(operation)] && instruction.is_some(),
        "wide at {cursor}: {operation:#04x} cannot be wide"
    );

    let end = cursor + if operation == opcodes.wide_iinc { 6 } else { 4 };
    ensure!(end <= code.len(), "wide at {cursor} runs past the code");

    let standard = instruction.expect("checked above").1;
    result.extend_from_slice(&[WIDE, standard]);
    result.extend_from_slice(&code[cursor + 2..end]);
    Ok((end, standard))
}

/// Copy the operand of a mapped instruction, checking pool references.
fn translate_operand(
    operand: &[u8],
    standard: u8,
    pool: &Pool,
    live: Option<&Live>,
    result: &mut Vec<u8>,
) -> Result<()> {
    let index =
        || u16::try_from(big_endian(&operand[..operand.len().min(2)])).expect("at most two bytes");

    if matches!(standard, LDC | LDC_W | LDC2_W) {
        // The whole operand is the index, whatever its custom width.
        let entry = u16::try_from(big_endian(operand)).ok();
        let tag = entry.and_then(|entry| pool.tag(entry));
        let loadable = match tag {
            Some(tag) if standard == LDC2_W => tag == pool::LONG || tag == pool::DOUBLE,
            Some(tag) => matches!(
                tag,
                pool::INTEGER | pool::FLOAT | pool::CLASS | pool::STRING
            ),
            None => false,
        };
        ensure!(
            loadable,
            "ldc of constant pool entry {entry:?} with tag {tag:?}"
        );
        result.extend_from_slice(operand);
        return Ok(());
    }

    if let Some(tag) = reference_tag(standard) {
        let index = match live {
            Some(live) => live.member_index(standard, operand)?,
            None => index(),
        };
        result.extend_from_slice(&index.to_be_bytes());

        if standard == INVOKEINTERFACE {
            result.push(interface_argument_slots(pool, index)?);
            result.push(0);
        } else if !((standard == INVOKESPECIAL || standard == INVOKESTATIC)
            && pool.tag(index) == Some(pool::INTERFACE_METHOD))
        {
            pool.check(index, tag)?;
        }
        return Ok(());
    }

    if standard == MULTIANEWARRAY {
        ensure!(
            operand.len() >= 3,
            "multianewarray operand is {} bytes",
            operand.len()
        );
        pool.check(index(), pool::CLASS)?;
        ensure!(operand[2] != 0, "multianewarray with 0 dimensions");
        result.extend_from_slice(operand);
        return Ok(());
    }

    // Only these keep their operand; other custom widths are padding.
    if standard == SIPUSH || standard == IINC || operand.len() == 1 {
        result.extend_from_slice(operand);
    }
    Ok(())
}

fn translate_switch(
    code: &[u8],
    cursor: usize,
    standard: u8,
    result: &mut Vec<u8>,
    branches: &mut Vec<Branch>,
) -> Result<usize> {
    let mut start = (cursor + 4) & !3;
    let default = i32_at(code, start)?;
    let first = i32_at(code, start + 4)?;

    result.push(standard);
    while !result.len().is_multiple_of(4) {
        result.push(0);
    }

    let mut target = |offset: i32, result: &mut Vec<u8>| {
        branches.push(Branch {
            from: cursor,
            target: offset_i64(cursor) + i64::from(offset),
            patch: result.len(),
            width: 4,
        });
        result.extend_from_slice(&[0; 4]);
    };
    target(default, result);

    if standard == TABLESWITCH {
        let last = i32_at(code, start + 8)?;
        start += 12;

        let count = i64::from(last) - i64::from(first) + 1;
        let room = (offset_i64(code.len()) - offset_i64(start)).div_euclid(4);
        ensure!(
            count > 0 && count <= room,
            "tableswitch at {cursor} has {count} targets"
        );

        result.extend_from_slice(&first.to_be_bytes());
        result.extend_from_slice(&last.to_be_bytes());
        let count = usize::try_from(count).expect("checked positive");
        for index in 0..count {
            target(i32_at(code, start + index * 4)?, result);
        }
        return Ok(start + count * 4);
    }

    // lookupswitch: pairs are sorted by key, as the verifier requires.
    start += 8;
    let room = (offset_i64(code.len()) - offset_i64(start)).div_euclid(8);
    ensure!(
        first >= 0 && i64::from(first) <= room,
        "lookupswitch at {cursor} has {first} pairs"
    );

    let count = usize::try_from(first).expect("checked non-negative");
    let mut pairs = (0..count)
        .map(|index| {
            Ok((
                i32_at(code, start + index * 8)?,
                i32_at(code, start + index * 8 + 4)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    pairs.sort_unstable();

    let keys: HashSet<i32> = pairs.iter().map(|pair| pair.0).collect();
    ensure!(
        keys.len() == count,
        "lookupswitch at {cursor} repeats a key"
    );

    result.extend_from_slice(&first.to_be_bytes());
    for (key, offset) in pairs {
        result.extend_from_slice(&key.to_be_bytes());
        target(offset, result);
    }
    Ok(start + count * 8)
}

fn patch_branch(
    branch: &Branch,
    code_length: usize,
    positions: &[Option<usize>],
    result: &mut [u8],
) -> Result<()> {
    // A branch may not target the code end, which is mapped only after this loop.
    let target = usize::try_from(branch.target)
        .ok()
        .filter(|&target| target < code_length)
        .and_then(|target| positions[target]);
    let target = target.ok_or_else(|| {
        Error::Record(format!(
            "branch at {} jumps to {}",
            branch.from, branch.target
        ))
    })?;

    let from = positions[branch.from].expect("every instruction start is mapped");
    let displacement = offset_i64(target) - offset_i64(from);

    if branch.width == 2 {
        let value = i16::try_from(displacement)
            .map_err(|_| Error::Record(format!("branch at {} is too far", branch.from)))?;
        result[branch.patch..branch.patch + 2].copy_from_slice(&value.to_be_bytes());
    } else {
        let value = i32::try_from(displacement)
            .map_err(|_| Error::Record(format!("branch at {} is too far", branch.from)))?;
        result[branch.patch..branch.patch + 4].copy_from_slice(&value.to_be_bytes());
    }
    Ok(())
}

// ---------------------------------------------------------------- transforms

/// Emit a transform as standard bytecode; returns the last standard opcode.
///
/// Constants are built from 16-bit pushes so that the constant pool stays
/// unchanged. A selector without a chain is a `nop`.
fn emit_transform(kind: TransformKind, chain: Option<&Chain>, result: &mut Vec<u8>) -> u8 {
    match kind {
        TransformKind::Integer => {
            emit_integer_chain(chain, result);
            NOP
        }

        TransformKind::Short => {
            emit_integer_chain(chain, result);
            result.push(I2S);
            I2S
        }

        TransformKind::Long => {
            match chain {
                Some(chain) => emit_long_chain(chain, result),
                None => result.push(NOP),
            }
            NOP
        }
    }
}

/// `value` as `sipush high; bipush 16; ishl; sipush low; iadd`, then the operation.
fn emit_integer_chain(chain: Option<&Chain>, result: &mut Vec<u8>) {
    let Some(chain) = chain else {
        result.push(NOP);
        return;
    };

    for &(operation, value) in chain {
        // Rounding the high half makes `high << 16 + (short) low` equal to value.
        let high = (value + 0x8000) >> 16;

        result.push(SIPUSH);
        result.extend_from_slice(&low_word(high));
        result.extend_from_slice(&[BIPUSH, 16, 0x78]); // ishl
        result.push(SIPUSH);
        result.extend_from_slice(&low_word(value));
        result.push(0x60); // iadd
        result.push(match operation {
            Arithmetic::Add => 0x60,
            Arithmetic::Sub => 0x64,
            Arithmetic::Xor => 0x82,
        });
    }
}

/// A long built from four 16-bit chunks: `sipush; i2c; i2l`, shifted and or-ed in.
fn emit_long_chain(chain: &Chain, result: &mut Vec<u8>) {
    for &(operation, value) in chain {
        for shift in [48, 32, 16, 0] {
            if shift != 48 {
                result.extend_from_slice(&[BIPUSH, 16, 0x79]); // lshl
            }
            result.push(SIPUSH);
            result.extend_from_slice(&low_word(value >> shift));
            result.extend_from_slice(&[0x92, 0x85]); // i2c, i2l
            if shift != 48 {
                result.push(0x81); // lor
            }
        }

        result.push(match operation {
            Arithmetic::Add => 0x61,
            Arithmetic::Sub => 0x65,
            Arithmetic::Xor => 0x83,
        });
    }
}

fn low_word(value: i128) -> [u8; 2] {
    u16::try_from(value & 0xffff)
        .expect("masked to 16 bits")
        .to_be_bytes()
}

// ---------------------------------------------------------------- helpers

/// Argument slots of an `invokeinterface`, counted from the method descriptor.
fn interface_argument_slots(pool: &Pool, index: u16) -> Result<u8> {
    let (_, name_and_type) = pool.pair(index, pool::INTERFACE_METHOD)?;
    let (_, descriptor) = pool.pair(name_and_type, pool::NAME_AND_TYPE)?;
    let descriptor = pool.utf8(descriptor)?;

    let invalid = || {
        Error::Record(format!(
            "invokeinterface descriptor {:?} is invalid",
            String::from_utf8_lossy(descriptor)
        ))
    };
    let close = descriptor
        .iter()
        .position(|&byte| byte == b')')
        .ok_or_else(invalid)?;
    let parameters = &descriptor[..close];
    if parameters.first() != Some(&b'(') {
        return Err(invalid());
    }

    // The receiver takes one slot.
    let mut slots = 1usize;
    let mut cursor = 1;
    while cursor < parameters.len() {
        let start = cursor;
        while parameters.get(cursor) == Some(&b'[') {
            cursor += 1;
        }

        let kind = *parameters.get(cursor).ok_or_else(invalid)?;
        cursor += 1;

        if kind == b'L' {
            let end = parameters[cursor..]
                .iter()
                .position(|&byte| byte == b';')
                .ok_or_else(invalid)?;
            if end == 0 {
                return Err(invalid());
            }
            cursor += end + 1;
        } else if !b"BCDFIJSZ".contains(&kind) {
            return Err(invalid());
        }

        // long and double take two slots, arrays of them only one.
        let array = cursor != start + 1;
        slots += if !array && (kind == b'J' || kind == b'D') {
            2
        } else {
            1
        };
    }

    u8::try_from(slots).map_err(|_| invalid())
}

fn big_endian(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |value, &byte| value << 8 | u64::from(byte))
}

fn i32_at(code: &[u8], at: usize) -> Result<i32> {
    let bytes = code
        .get(at..at + 4)
        .ok_or_else(|| Error::Record(format!("code ends inside a 4-byte operand at {at}")))?;
    Ok(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn offset_i64(offset: usize) -> i64 {
    i64::try_from(offset).expect("code offsets are small")
}
