//! Attributes of an encoded record.
//!
//! Payloads stay standard, only their constant pool indexes move to the record
//! pool ([`payload`]). The `Code` attribute gets custom code, and the offsets in its
//! exception table and nested attributes are moved to it by the decoder's own
//! relocation, run with the positions of the encoder ([`code`]).

use crate::{Error, Result};

use super::attributes::{self, show, u16_at};
use super::code::{self, Positions};
use super::encode::encode_mapped;
use super::encode_pool::Remap;
use super::format::Format;
use super::pool::Pool;

/// Annotation attributes, with constant pool indexes in their values.
const ANNOTATIONS: [&[u8]; 5] = [
    b"RuntimeVisibleAnnotations",
    b"RuntimeInvisibleAnnotations",
    b"RuntimeVisibleParameterAnnotations",
    b"RuntimeInvisibleParameterAnnotations",
    b"AnnotationDefault",
];

/// The largest `max_stack` the record holds: it is stored shifted left by 6.
const MAX_STACK: u16 = 0x3ff;

/// A standard attribute payload with its constant pool indexes moved by `remap`.
///
/// # Errors
///
/// The attribute is not one the record format holds, or its payload is malformed.
pub(crate) fn payload(name: &[u8], payload: &[u8], remap: &Remap) -> Result<Vec<u8>> {
    let mut walk = Walk {
        data: payload.to_vec(),
        cursor: 0,
        remap,
    };
    let length = payload.len();

    match name {
        b"ConstantValue" | b"Signature" | b"SourceFile" if length == 2 => walk.index()?,

        b"Deprecated" | b"Synthetic" | b"SourceDebugExtension" | b"LineNumberTable" => {
            walk.cursor = length;
        }

        b"InnerClasses" => {
            for _ in 0..walk.word()? {
                walk.index()?;
                walk.optional()?;
                walk.optional()?;
                walk.skip(2)?;
            }
        }

        b"EnclosingMethod" => {
            walk.index()?;
            walk.optional()?;
        }

        b"LocalVariableTable" | b"LocalVariableTypeTable" => {
            for _ in 0..walk.word()? {
                walk.skip(4)?;
                walk.index()?;
                walk.index()?;
                walk.skip(2)?;
            }
        }

        b"Exceptions" => {
            for _ in 0..walk.word()? {
                walk.index()?;
            }
        }

        b"MethodParameters" => {
            for _ in 0..walk.byte()? {
                walk.optional()?;
                walk.skip(2)?;
            }
        }

        b"StackMapTable" => walk.stack_map()?,

        b"RuntimeVisibleTypeAnnotations" | b"RuntimeInvisibleTypeAnnotations" => {
            for _ in 0..walk.word()? {
                walk.type_target()?;
                walk.annotation(0)?;
            }
        }

        b"AnnotationDefault" => walk.value(0)?,

        _ if ANNOTATIONS.contains(&name) => {
            let groups = if name.ends_with(b"ParameterAnnotations") {
                walk.byte()?
            } else {
                1
            };
            for _ in 0..groups {
                for _ in 0..walk.word()? {
                    walk.annotation(0)?;
                }
            }
        }

        _ => {
            return Err(Error::Record(format!(
                "attribute {} is not supported",
                show(name)
            )));
        }
    }

    ensure!(
        walk.cursor == length,
        "attribute {} has {} bytes after its contents",
        show(name),
        length.saturating_sub(walk.cursor)
    );
    Ok(walk.data)
}

/// The `Code` payload of the record for a standard one: custom code, and every
/// offset moved to it.
///
/// # Errors
///
/// The code has an instruction the format cannot express, a limit does not fit
/// the record, or an attribute inside does not match the code.
pub(crate) fn code(
    payload: &[u8],
    source: &Pool,
    remap: &Remap,
    pool: &Pool,
    format: &Format,
) -> Result<Vec<u8>> {
    let [max_stack, max_locals] = [u16_at(payload, 0)?, u16_at(payload, 2)?];
    ensure!(
        max_stack <= MAX_STACK,
        "max_stack {max_stack} is larger than the record holds ({MAX_STACK})"
    );
    let size = usize::try_from(u32::from_be_bytes(
        payload
            .get(4..8)
            .ok_or_else(|| Error::Record("Code attribute is cut short".to_owned()))?
            .try_into()
            .expect("four bytes"),
    ))
    .expect("u32 fits in usize");
    let code = payload
        .get(8..8 + size)
        .ok_or_else(|| Error::Record(format!("code of {size} bytes does not fit the attribute")))?;

    // The exception table and nested attributes, still standard, with record pool indexes.
    let mut cursor = 8 + size;
    let handlers = usize::from(u16_at(payload, cursor)?);
    let mut table = payload
        .get(cursor..cursor + 2 + 8 * handlers)
        .ok_or_else(|| Error::Record("exception table is cut short".to_owned()))?
        .to_vec();
    for at in (2..table.len()).step_by(8) {
        let catch = remap.optional(u16_at(&table, at + 6)?)?;
        table[at + 6..at + 8].copy_from_slice(&catch.to_be_bytes());
    }
    cursor += table.len();

    let count = u16_at(payload, cursor)?;
    cursor += 2;
    let mut nested = count.to_be_bytes().to_vec();
    for _ in 0..count {
        let index = u16_at(payload, cursor)?;
        let length = payload
            .get(cursor + 2..cursor + 6)
            .map(|bytes| u32::from_be_bytes(bytes.try_into().expect("four bytes")))
            .ok_or_else(|| Error::Record("Code attribute header is cut short".to_owned()))?;
        let start = cursor + 6;
        let data = payload
            .get(start..start + usize::try_from(length).expect("u32 fits in usize"))
            .ok_or_else(|| Error::Record("Code attribute is cut short".to_owned()))?;
        cursor = start + data.len();

        nested.extend_from_slice(&remap.index(index)?.to_be_bytes());
        nested.extend_from_slice(&length.to_be_bytes());
        nested.extend_from_slice(&self::payload(source.utf8(index)?, data, remap)?);
    }
    ensure!(
        cursor == payload.len(),
        "{} bytes after the Code attributes",
        payload.len() - cursor
    );

    let (custom, starts) =
        encode_mapped(code, pool, format, None, |index| remap.index(index).ok(), 0)?;

    // Standard offset → custom offset: the decoder's relocation, run the other way.
    let mut positions = vec![None; size + 1];
    for (standard, custom) in starts {
        positions[standard] = Some(custom);
    }
    let positions = Positions(positions);
    let handlers = code::exception_table(&table, &mut 0, &positions, size, pool)?;
    let (count, nested) = attributes::code_nested(&nested, &mut 0, &positions, size, pool)?;

    let custom_size = u32::try_from(custom.len())
        .map_err(|_| Error::Record(format!("code of {} bytes is too long", custom.len())))?;
    let mut out = Vec::with_capacity(12 + custom.len() + handlers.len() + nested.len());
    out.extend_from_slice(&format.code.size.invert32(custom_size).to_be_bytes());
    out.extend_from_slice(&format.code.max_locals.invert16(max_locals).to_be_bytes());
    out.extend_from_slice(&(max_stack << 6).to_le_bytes());
    out.extend_from_slice(&custom);
    out.extend_from_slice(&handlers);
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&nested);
    Ok(out)
}

/// A payload being read, with each constant pool index replaced as it is read.
struct Walk<'r> {
    data: Vec<u8>,
    cursor: usize,
    remap: &'r Remap,
}

impl Walk<'_> {
    fn skip(&mut self, length: usize) -> Result<()> {
        ensure!(
            self.cursor + length <= self.data.len(),
            "attribute ends inside a value at {}",
            self.cursor
        );
        self.cursor += length;
        Ok(())
    }

    fn byte(&mut self) -> Result<u8> {
        self.skip(1)?;
        Ok(self.data[self.cursor - 1])
    }

    fn word(&mut self) -> Result<u16> {
        let value = u16_at(&self.data, self.cursor)?;
        self.cursor += 2;
        Ok(value)
    }

    fn put(&mut self, value: u16) {
        let at = self.cursor - 2;
        self.data[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }

    fn index(&mut self) -> Result<()> {
        let index = self.remap.index(self.word()?)?;
        self.put(index);
        Ok(())
    }

    fn optional(&mut self) -> Result<()> {
        let index = self.remap.optional(self.word()?)?;
        self.put(index);
        Ok(())
    }

    fn stack_map(&mut self) -> Result<()> {
        for _ in 0..self.word()? {
            let frame = self.byte()?;
            let types = match frame {
                0..=63 => 0,
                64..=127 => 1,
                247 => {
                    self.skip(2)?;
                    1
                }
                248..=251 => {
                    self.skip(2)?;
                    0
                }
                252..=254 => {
                    self.skip(2)?;
                    u16::from(frame - 251)
                }
                255 => {
                    self.skip(2)?;
                    let locals = self.word()?;
                    self.verification_types(locals)?;
                    self.word()?
                }
                _ => {
                    return Err(Error::Record(format!(
                        "stack map frame type {frame} is reserved"
                    )));
                }
            };
            self.verification_types(types)?;
        }
        Ok(())
    }

    fn verification_types(&mut self, count: u16) -> Result<()> {
        for _ in 0..count {
            match self.byte()? {
                0..=6 => {}
                7 => self.index()?,
                8 => self.skip(2)?,
                tag => {
                    return Err(Error::Record(format!("verification type {tag} is unknown")));
                }
            }
        }
        Ok(())
    }

    fn annotation(&mut self, depth: u32) -> Result<()> {
        self.index()?;
        for _ in 0..self.word()? {
            self.index()?;
            self.value(depth)?;
        }
        Ok(())
    }

    fn value(&mut self, depth: u32) -> Result<()> {
        ensure!(depth <= 64, "annotations are nested deeper than 64");

        match self.byte()? {
            b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' | b's' | b'c' => self.index()?,
            b'e' => {
                self.index()?;
                self.index()?;
            }
            b'@' => self.annotation(depth + 1)?,
            b'[' => {
                for _ in 0..self.word()? {
                    self.value(depth + 1)?;
                }
            }
            tag => {
                return Err(Error::Record(format!(
                    "annotation value tag {tag:#04x} is unknown"
                )));
            }
        }
        Ok(())
    }

    /// The target of a type annotation (JVM spec, table 4.7.20-A): no pool indexes.
    fn type_target(&mut self) -> Result<()> {
        match self.byte()? {
            0x00 | 0x01 | 0x16 => self.skip(1)?,
            0x10..=0x12 | 0x17 | 0x42..=0x46 => self.skip(2)?,
            0x13..=0x15 => {}
            0x40 | 0x41 => {
                let ranges = usize::from(self.word()?);
                self.skip(6 * ranges)?;
            }
            0x47..=0x4b => self.skip(3)?,
            target => {
                return Err(Error::Record(format!(
                    "type annotation target {target:#04x} is unknown"
                )));
            }
        }

        let path = usize::from(self.byte()?);
        self.skip(2 * path)
    }
}
