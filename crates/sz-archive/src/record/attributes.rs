//! Attributes of fields, methods, the class and the `Code` attribute.
//!
//! Attribute headers are scrambled (formulas in the format), payloads are
//! standard. Payloads are checked against the constant pool, and the ones that
//! hold code offsets (stack maps, line numbers, local variables, type
//! annotations) are relocated to the translated code.

use std::collections::HashSet;

use crate::{Error, Result};

use super::Stream;
use super::annotations::{TYPE_ANNOTATIONS, annotations, check_annotations};
use super::code::{self, Positions};
use super::format::Format;
use super::pool::{self, Pool};

/// Native and abstract methods have no `Code` attribute.
pub(crate) const NO_CODE_FLAGS: u16 = 0x0500;

/// Read and check the attributes of one field; append them to `out`.
pub(crate) fn field(
    stream: &mut Stream,
    pool: &Pool,
    format: &Format,
    count: u16,
    descriptor: u16,
    out: &mut Vec<u8>,
) -> Result<()> {
    let fields = &format.fields;
    let descriptor = pool.utf8(descriptor)?.to_vec();
    let mut seen = HashSet::new();

    for _ in 0..count {
        // Length first, then the name index.
        let length = to_usize(fields.attribute_length.apply32(stream.u32()?));
        let index = fields.attribute_name.apply16(stream.word()?);
        let name = pool.utf8(index)?;
        ensure!(
            seen.insert(name.to_vec()),
            "field attribute {} repeats",
            show(name)
        );

        let payload = stream.take(length)?;
        match (name, length) {
            (b"Signature", 2) => pool.check(u16_at(&payload, 0)?, pool::UTF8)?,
            (b"ConstantValue", 2) => {
                pool.check(u16_at(&payload, 0)?, constant_tag(&descriptor)?)?;
            }
            (b"Deprecated" | b"Synthetic", 0) => {}
            _ => {
                check_annotations(pool, name, &payload)?;
            }
        }

        attribute(out, index, &payload);
    }

    Ok(())
}

/// Read, check and translate the attributes of one method; returns whether it has `Code`.
pub(crate) fn method(
    stream: &mut Stream,
    pool: &Pool,
    format: &Format,
    count: u16,
    flags: u16,
    out: &mut Vec<u8>,
) -> Result<bool> {
    let methods = &format.methods;
    let mut seen = HashSet::new();

    for _ in 0..count {
        // Name index first, then the length.
        let index = methods.attribute_name.apply16(stream.word()?);
        let name = pool.utf8(index)?;
        ensure!(
            seen.insert(name.to_vec()),
            "method attribute {} repeats",
            show(name)
        );

        let length = to_usize(methods.attribute_length.apply32(stream.u32()?));
        let mut payload = stream.take(length)?;

        match (name, length) {
            (b"Code", _) if flags & NO_CODE_FLAGS == 0 => {
                payload = code::attribute(&payload, pool, format)?;
            }
            (b"Signature", 2) => pool.check(u16_at(&payload, 0)?, pool::UTF8)?,
            (b"Deprecated" | b"Synthetic", 0) => {}
            (b"MethodParameters", _) if length > 0 && length == 1 + 4 * usize::from(payload[0]) => {
                for offset in (1..length).step_by(4) {
                    let parameter = u16_at(&payload, offset)?;
                    if parameter != 0 {
                        pool.check(parameter, pool::UTF8)?;
                    }
                }
            }
            (b"Exceptions", _) if length >= 2 => {
                let exceptions = usize::from(u16_at(&payload, 0)?);
                ensure!(
                    length == 2 + 2 * exceptions,
                    "Exceptions attribute has a wrong length"
                );
                for offset in (2..length).step_by(2) {
                    pool.check(u16_at(&payload, offset)?, pool::CLASS)?;
                }
            }
            _ => {
                check_annotations(pool, name, &payload)?;
            }
        }

        attribute(out, index, &payload);
    }

    Ok(seen.contains(b"Code".as_slice()))
}

/// Read and check the class attributes; returns them with their count.
pub(crate) fn class(stream: &mut Stream, pool: &Pool, format: &Format) -> Result<Vec<u8>> {
    let class = &format.class;
    let count = class.attribute_count.apply16(stream.word()?);
    let mut out = count.to_be_bytes().to_vec();

    for _ in 0..count {
        // Length first, then the name index.
        let length = to_usize(class.attribute_length.apply32(stream.u32()?));
        let index = class.attribute_name.apply16(stream.word()?);
        let name = pool.utf8(index)?;
        let data = stream.take(length)?;

        match (name, length) {
            (b"SourceFile" | b"Signature", 2) => pool.check(u16_at(&data, 0)?, pool::UTF8)?,
            (b"Deprecated" | b"Synthetic", 0) | (b"SourceDebugExtension", _) => {}
            (b"EnclosingMethod", 4) => {
                pool.check(u16_at(&data, 0)?, pool::CLASS)?;
                let method = u16_at(&data, 2)?;
                if method != 0 {
                    pool.check(method, pool::NAME_AND_TYPE)?;
                }
            }
            (b"InnerClasses", _) if length >= 2 && (length - 2).is_multiple_of(8) => {
                ensure!(
                    length == 2 + 8 * usize::from(u16_at(&data, 0)?),
                    "InnerClasses attribute has a wrong length"
                );
                for offset in (2..length).step_by(8) {
                    pool.check(u16_at(&data, offset)?, pool::CLASS)?;
                    let [outer, simple] = [u16_at(&data, offset + 2)?, u16_at(&data, offset + 4)?];
                    if outer != 0 {
                        pool.check(outer, pool::CLASS)?;
                    }
                    if simple != 0 {
                        pool.check(simple, pool::UTF8)?;
                    }
                }
            }
            _ => {
                check_annotations(pool, name, &data)?;
            }
        }

        attribute(&mut out, index, &data);
    }

    Ok(out)
}

/// The attributes inside `Code`, relocated to the translated code; returns their count and bytes.
pub(crate) fn code_nested(
    payload: &[u8],
    cursor: &mut usize,
    positions: &Positions,
    code_size: usize,
    pool: &Pool,
) -> Result<(u16, Vec<u8>)> {
    let count = u16_at(payload, *cursor)?;
    let mut dropped = 0;
    *cursor += 2;
    let mut out = Vec::new();

    for _ in 0..count {
        let index = u16_at(payload, *cursor)?;
        let length = payload
            .get(*cursor + 2..*cursor + 6)
            .map(|bytes| to_usize(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])))
            .ok_or_else(|| {
                Error::Record("Code attribute header runs past the payload".to_owned())
            })?;
        *cursor += 6;

        let data = payload.get(*cursor..*cursor + length).ok_or_else(|| {
            Error::Record(format!(
                "Code attribute of {length} bytes runs past the payload"
            ))
        })?;
        *cursor += length;

        let name = pool.utf8(index)?;
        let relocated = match name {
            b"StackMapTable" => stack_map(data, positions, code_size, pool)?,

            // The old CLDC StackMap is dropped: the JVM ignores it for these versions.
            b"StackMap" => {
                dropped += 1;
                continue;
            }

            b"LocalVariableTable" | b"LocalVariableTypeTable" => {
                local_variables(data, positions, code_size, pool)?
            }
            b"LineNumberTable" => line_numbers(data, positions, code_size)?,
            _ if TYPE_ANNOTATIONS.contains(&name) => {
                annotations(pool, name, data, Some((positions, code_size)))?
                    .expect("type annotations are annotations")
            }
            _ => {
                return Err(Error::Record(format!(
                    "unsupported Code attribute {}",
                    show(name)
                )));
            }
        };

        attribute(&mut out, index, &relocated);
    }

    Ok((count - dropped, out))
}

// ---------------------------------------------------------------- offsets inside Code

fn local_variables(
    data: &[u8],
    positions: &Positions,
    code_size: usize,
    pool: &Pool,
) -> Result<Vec<u8>> {
    let count = usize::from(u16_at(data, 0)?);
    ensure!(
        data.len() == 2 + 10 * count,
        "local variable table has a wrong length"
    );

    let mut out = data[..2].to_vec();
    for offset in (2..data.len()).step_by(10) {
        let [start, width, name, descriptor, slot] =
            [0, 2, 4, 6, 8].map(|at| u16_at(data, offset + at));
        let (start, width, name, descriptor, slot) = (start?, width?, name?, descriptor?, slot?);

        let start_at = usize::from(start);
        let translated_start = positions.get(start_at);
        let translated_end = positions.get(start_at + usize::from(width));
        let (Some(translated_start), Some(translated_end)) = (translated_start, translated_end)
        else {
            return Err(Error::Record(format!(
                "local variable at {start}+{width} does not match the code"
            )));
        };
        ensure!(
            start_at != code_size,
            "local variable starts at the code end"
        );

        pool.check(name, pool::UTF8)?;
        pool.check(descriptor, pool::UTF8)?;

        for value in [
            code::offset_word(translated_start)?,
            code::offset_word(translated_end - translated_start)?,
            name,
            descriptor,
            slot,
        ] {
            out.extend_from_slice(&value.to_be_bytes());
        }
    }

    Ok(out)
}

/// Line numbers; in code longer than 64 KiB the 16-bit pc wraps, which shows as pc going down.
fn line_numbers(data: &[u8], positions: &Positions, code_size: usize) -> Result<Vec<u8>> {
    ensure!(data.len() >= 2, "LineNumberTable is too short");
    let count = usize::from(u16_at(data, 0)?);
    ensure!(
        data.len() == 2 + 4 * count,
        "LineNumberTable has a wrong length"
    );

    let mut out = data[..2].to_vec();
    let mut high = 0;
    let mut previous = 0;

    for offset in (2..data.len()).step_by(4) {
        let pc = usize::from(u16_at(data, offset)?);
        let line = u16_at(data, offset + 2)?;

        if pc < previous && code_size > 0xffff {
            high += 0x10000;
        }
        previous = pc;

        let pc = pc + high;
        let translated = positions.get(pc).filter(|_| pc != code_size);
        let translated = translated
            .ok_or_else(|| Error::Record(format!("line number at {pc} does not match the code")))?;

        out.extend_from_slice(&code::offset_word(translated)?.to_be_bytes());
        out.extend_from_slice(&line.to_be_bytes());
    }

    Ok(out)
}

/// `StackMapTable`: frame offsets are deltas, so every frame is re-encoded for the new code.
pub(crate) fn stack_map(
    data: &[u8],
    positions: &Positions,
    code_size: usize,
    pool: &Pool,
) -> Result<Vec<u8>> {
    let count = u16_at(data, 0)?;
    let mut out = data[..2].to_vec();
    let mut cursor = 2;
    let mut previous: i64 = -1;
    let mut translated_previous: i64 = -1;

    let relocate = |offset: usize| -> Result<usize> {
        positions
            .get(offset)
            .filter(|_| offset != code_size)
            .ok_or_else(|| {
                Error::Record(format!("stack map offset {offset} does not match the code"))
            })
    };

    for _ in 0..count {
        let frame = *data
            .get(cursor)
            .ok_or_else(|| Error::Record("stack map ends early".to_owned()))?;
        cursor += 1;

        let mut types = Vec::new();
        let delta = match frame {
            0..=63 => u16::from(frame),
            64..=127 => {
                verification_types(data, &mut cursor, 1, &mut types, pool, &relocate)?;
                u16::from(frame - 64)
            }
            247..=255 => {
                let delta = u16_at(data, cursor)?;
                cursor += 2;

                match frame {
                    247 => verification_types(data, &mut cursor, 1, &mut types, pool, &relocate)?,
                    248..=251 => {}
                    252..=254 => {
                        verification_types(
                            data,
                            &mut cursor,
                            usize::from(frame - 251),
                            &mut types,
                            pool,
                            &relocate,
                        )?;
                    }
                    _ => {
                        for _ in 0..2 {
                            let size = u16_at(data, cursor)?;
                            cursor += 2;
                            types.extend_from_slice(&size.to_be_bytes());
                            verification_types(
                                data,
                                &mut cursor,
                                usize::from(size),
                                &mut types,
                                pool,
                                &relocate,
                            )?;
                        }
                    }
                }
                delta
            }
            _ => {
                return Err(Error::Record(format!(
                    "stack map frame type {frame} is reserved"
                )));
            }
        };

        previous += i64::from(delta) + 1;
        let offset = usize::try_from(previous).expect("offsets only grow from -1");
        let translated = i64::try_from(relocate(offset)?).expect("code offsets are small");

        let delta = translated - translated_previous - 1;
        let delta = u16::try_from(delta)
            .map_err(|_| Error::Record(format!("stack map delta {delta} out of range")))?;
        translated_previous = translated;

        // Short frame forms hold the delta in the type byte, which may no longer fit.
        match frame {
            0..=63 if delta < 64 => out.push(u8::try_from(delta).expect("checked")),
            0..=63 => {
                out.push(251);
                out.extend_from_slice(&delta.to_be_bytes());
            }
            64..=127 if delta < 64 => out.push(64 + u8::try_from(delta).expect("checked")),
            64..=127 => {
                out.push(247);
                out.extend_from_slice(&delta.to_be_bytes());
            }
            _ => {
                out.push(frame);
                out.extend_from_slice(&delta.to_be_bytes());
            }
        }
        out.extend_from_slice(&types);
    }

    ensure!(
        cursor == data.len(),
        "{} bytes after the stack map frames",
        data.len() - cursor
    );
    Ok(out)
}

fn verification_types(
    data: &[u8],
    cursor: &mut usize,
    count: usize,
    out: &mut Vec<u8>,
    pool: &Pool,
    relocate: &dyn Fn(usize) -> Result<usize>,
) -> Result<()> {
    for _ in 0..count {
        let tag = *data
            .get(*cursor)
            .ok_or_else(|| Error::Record("stack map ends early".to_owned()))?;
        *cursor += 1;
        ensure!(tag <= 8, "verification type {tag} is unknown");
        out.push(tag);

        // Object: a class index. Uninitialized: the offset of its `new`.
        if tag == 7 || tag == 8 {
            let value = u16_at(data, *cursor)?;
            *cursor += 2;

            let value = if tag == 7 {
                pool.check(value, pool::CLASS)?;
                value
            } else {
                u16::try_from(relocate(usize::from(value))?)
                    .map_err(|_| Error::Record("uninitialized offset does not fit".to_owned()))?
            };
            out.extend_from_slice(&value.to_be_bytes());
        }
    }

    Ok(())
}

// ---------------------------------------------------------------- helpers

/// The type of the constant a `ConstantValue` attribute points at.
fn constant_tag(descriptor: &[u8]) -> Result<u8> {
    match descriptor {
        b"F" => Ok(pool::FLOAT),
        b"J" => Ok(pool::LONG),
        b"D" => Ok(pool::DOUBLE),
        b"Ljava/lang/String;" => Ok(pool::STRING),
        b"B" | b"C" | b"I" | b"S" | b"Z" => Ok(pool::INTEGER),
        _ => Err(Error::Record(format!(
            "ConstantValue on a field of type {}",
            show(descriptor)
        ))),
    }
}

fn attribute(out: &mut Vec<u8>, index: u16, payload: &[u8]) {
    let length = u32::try_from(payload.len()).expect("attributes are smaller than 4 GiB");

    out.extend_from_slice(&index.to_be_bytes());
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(payload);
}

pub(crate) fn u16_at(data: &[u8], at: usize) -> Result<u16> {
    let bytes = data
        .get(at..at + 2)
        .ok_or_else(|| Error::Record(format!("attribute ends inside a word at {at}")))?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
}

fn to_usize(value: u32) -> usize {
    usize::try_from(value).expect("u32 fits in usize on 64-bit Windows")
}

pub(crate) fn show(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}
