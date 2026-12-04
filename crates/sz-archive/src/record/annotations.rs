//! Annotation attributes: checked against the constant pool everywhere, and
//! relocated inside `Code`, where type annotations hold code offsets.

use crate::{Error, Result};

use super::attributes::{show, u16_at};
use super::code::{Positions, offset_word};
use super::pool::{self, Pool};

pub(crate) const TYPE_ANNOTATIONS: [&[u8]; 2] = [
    b"RuntimeVisibleTypeAnnotations",
    b"RuntimeInvisibleTypeAnnotations",
];

const ANNOTATIONS: [&[u8]; 7] = [
    b"RuntimeVisibleAnnotations",
    b"RuntimeInvisibleAnnotations",
    b"RuntimeVisibleParameterAnnotations",
    b"RuntimeInvisibleParameterAnnotations",
    b"AnnotationDefault",
    b"RuntimeVisibleTypeAnnotations",
    b"RuntimeInvisibleTypeAnnotations",
];

/// Check an attribute outside `Code`: only annotation attributes are allowed there.
pub(crate) fn check_annotations(pool: &Pool, name: &[u8], payload: &[u8]) -> Result<()> {
    match annotations(pool, name, payload, None)? {
        Some(_) => Ok(()),
        None => Err(Error::Record(format!(
            "unsupported attribute {}",
            show(name)
        ))),
    }
}

/// Check an annotation attribute; `None` when `name` is not one.
///
/// Inside `Code` (`code` is set) type annotations hold code offsets, which are relocated.
pub(crate) fn annotations(
    pool: &Pool,
    name: &[u8],
    payload: &[u8],
    code: Option<(&Positions, usize)>,
) -> Result<Option<Vec<u8>>> {
    if !ANNOTATIONS.contains(&name) {
        return Ok(None);
    }

    let mut reader = Annotations {
        pool,
        data: payload.to_vec(),
        cursor: 0,
        code,
    };

    if name == b"AnnotationDefault" {
        reader.value(0)?;
    } else if TYPE_ANNOTATIONS.contains(&name) {
        for _ in 0..reader.word()? {
            reader.type_target()?;
            reader.annotation(0)?;
        }
    } else {
        let groups = if name.ends_with(b"ParameterAnnotations") {
            reader.byte()?
        } else {
            1
        };
        for _ in 0..groups {
            for _ in 0..reader.word()? {
                reader.annotation(0)?;
            }
        }
    }

    ensure!(
        reader.cursor == reader.data.len(),
        "{} has trailing bytes",
        show(name)
    );
    Ok(Some(reader.data))
}

struct Annotations<'a> {
    pool: &'a Pool,
    data: Vec<u8>,
    cursor: usize,
    code: Option<(&'a Positions, usize)>,
}

impl Annotations<'_> {
    fn word(&mut self) -> Result<u16> {
        let value = u16_at(&self.data, self.cursor)?;
        self.cursor += 2;
        Ok(value)
    }

    fn byte(&mut self) -> Result<u8> {
        let value = *self
            .data
            .get(self.cursor)
            .ok_or_else(|| Error::Record("annotation ends early".to_owned()))?;
        self.cursor += 1;
        Ok(value)
    }

    /// Overwrite the word just read.
    fn put(&mut self, value: u16) {
        let at = self.cursor - 2;
        self.data[at..at + 2].copy_from_slice(&value.to_be_bytes());
    }

    fn annotation(&mut self, depth: u32) -> Result<()> {
        self.pool.check(self.word()?, pool::UTF8)?;
        for _ in 0..self.word()? {
            self.pool.check(self.word()?, pool::UTF8)?;
            self.value(depth)?;
        }
        Ok(())
    }

    fn value(&mut self, depth: u32) -> Result<()> {
        ensure!(depth <= 64, "annotations are nested deeper than 64");

        let tag = self.byte()?;
        let constant = match tag {
            b'B' | b'C' | b'I' | b'S' | b'Z' => Some(pool::INTEGER),
            b'F' => Some(pool::FLOAT),
            b'J' => Some(pool::LONG),
            b'D' => Some(pool::DOUBLE),
            b's' | b'c' | b'e' => Some(pool::UTF8),
            _ => None,
        };

        if let Some(constant) = constant {
            self.pool.check(self.word()?, constant)?;
            if tag == b'e' {
                self.pool.check(self.word()?, pool::UTF8)?;
            }
        } else if tag == b'@' {
            self.annotation(depth + 1)?;
        } else if tag == b'[' {
            for _ in 0..self.word()? {
                self.value(depth + 1)?;
            }
        } else {
            return Err(Error::Record(format!(
                "annotation value tag {tag:#04x} is unknown"
            )));
        }

        Ok(())
    }

    /// Read a code offset and replace it with the translated one; returns the original.
    fn relocate_offset(&mut self) -> Result<usize> {
        let offset = usize::from(self.word()?);
        let (positions, code_size) = self
            .code
            .ok_or_else(|| Error::Record("type annotation offset outside Code".to_owned()))?;

        let translated = positions
            .get(offset)
            .filter(|_| offset != code_size)
            .ok_or_else(|| {
                Error::Record(format!(
                    "type annotation offset {offset} does not match the code"
                ))
            })?;
        self.put(offset_word(translated)?);
        Ok(offset)
    }

    /// The target of a type annotation (JVM spec, table 4.7.20-A).
    fn type_target(&mut self) -> Result<()> {
        let target = self.byte()?;

        match target {
            // Local variables: ranges of code.
            0x40 | 0x41 => {
                for _ in 0..self.word()? {
                    let start = self.relocate_offset()?;
                    let end = start + usize::from(self.word()?);

                    let (positions, _) = self.code.expect("relocate_offset checked it");
                    let (Some(translated_start), Some(translated_end)) =
                        (positions.get(start), positions.get(end))
                    else {
                        return Err(Error::Record(format!(
                            "type annotation range {start}..{end} does not match the code"
                        )));
                    };
                    self.put(offset_word(translated_end - translated_start)?);
                    self.word()?;
                }
            }

            0x43..=0x46 => {
                self.relocate_offset()?;
            }
            0x47..=0x4b => {
                self.relocate_offset()?;
                self.byte()?;
            }
            0x42 if self.code.is_some() => {
                self.word()?;
            }

            // Outside Code: targets on declarations.
            0x00 | 0x01 | 0x16 if self.code.is_none() => {
                self.byte()?;
            }
            0x10 | 0x11 | 0x12 | 0x17 if self.code.is_none() => {
                self.word()?;
            }
            0x13..=0x15 if self.code.is_none() => {}

            _ => {
                return Err(Error::Record(format!(
                    "type annotation target {target:#04x} is not allowed here"
                )));
            }
        }

        // Type path.
        for _ in 0..self.byte()? {
            self.byte()?;
            self.byte()?;
        }
        Ok(())
    }
}
