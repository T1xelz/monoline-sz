//! A record walked in step with the same class in plain form: the header and
//! the constant pool, the raw words at each place and the values they stand for.
//!
//! The walk reads the scalars of the stream as the parser left it, so the
//! changes the parser made are already in. What it needs of the format is
//! only the structure in code: Utf8 and Integer have no variant byte, a Utf8
//! length is a little-endian word, Long and Double are eight plain bytes.
//! Which custom tag is which comes from the plain entry at the same index.

use std::collections::BTreeSet;

use super::fields::Section;
use crate::record::pool::{
    CLASS, DOUBLE, Entry, FIELD, FLOAT, INTEGER, INTERFACE_METHOD, LONG, METHOD, NAME_AND_TYPE,
    STRING, UTF8,
};
use crate::record::{FIELD_FLAGS, Pool};
use crate::{Error, Result};

/// The header of the record: raw words and the plain values.
#[derive(Clone, Debug)]
pub struct Header {
    pub major: (u16, u16),
    pub minor: (u16, u16),
    pub pool_count: (u16, u16),
}

/// What a pool entry holds in the record and in the plain class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    /// The little-endian length word and the length.
    Utf8 { word: u16, length: u16 },
    /// Integer and Float: the raw u32 and the value bits.
    Number { raw: u32, value: u32 },
    /// Long and Double: eight bytes as they are.
    Wide,
    /// Class and String: the raw word and the index.
    Index { raw: u16, value: u16 },
    /// Member references and `NameAndType`: two raw words and the two indexes.
    Pair { raw: [u16; 2], value: [u16; 2] },
}

/// One pool entry of the record.
#[derive(Clone, Debug)]
pub struct PoolEntry {
    /// Offset of the tag byte in the stream.
    pub start: usize,
    pub tag: u8,
    /// The standard tag of the plain entry.
    pub standard: u8,
    pub variant: Option<u8>,
    pub payload: Payload,
}

#[derive(Clone, Debug)]
pub struct Walk {
    pub header: Header,
    pub entries: Vec<PoolEntry>,
    /// Offset of the first byte after the pool.
    pub end: usize,
    pub class: ClassHeader,
    pub(super) scalar_read_end: Option<usize>,
}

impl Walk {
    /// Attach the exclusive end of the scalar reads seen in the parser trace.
    #[must_use]
    pub fn with_scalar_read_end(mut self, end: usize) -> Self {
        self.scalar_read_end = Some(end);
        self
    }
}

/// Words after the pool, paired with the same class's standard header.
#[derive(Clone, Debug)]
pub struct ClassHeader {
    pub flags: (u16, u16),
    pub this_word: u16,
    pub interface_base: u16,
    pub super_index: Option<(u16, u16)>,
    pub interfaces: Vec<(u16, u16)>,
    pub fields: Option<FieldEvidence>,
}

/// Field count and the unambiguous header pairing for a one-field class.
#[derive(Clone, Debug)]
pub struct FieldEvidence {
    /// Offset of the field count in the record.
    pub start: usize,
    pub count: (u16, u16),
    /// Attribute count, descriptor index, name index and masked access flags.
    pub single: Option<[(u16, u16); 4]>,
    pub attribute: Option<FieldAttribute>,
    pub(super) section: Option<Section>,
}

/// A single field attribute whose payload agrees with the plain class.
#[derive(Clone, Debug)]
pub struct FieldAttribute {
    pub length: (u32, u32),
    pub name: (u16, u16),
}

/// Constant kinds that are easy to miss when sampling only by record size.
///
/// # Errors
///
/// The class pool is invalid or contains unsupported entries.
pub fn rare_tags(class: &[u8]) -> Result<BTreeSet<u8>> {
    Ok(Pool::of_class(class)?
        .0
        .iter()
        .map(standard_tag)
        .filter(|tag| matches!(*tag, STRING | FLOAT | LONG | DOUBLE))
        .collect())
}

/// Walk `scalars` (of the stream as the parser left it) along `class`.
///
/// # Errors
///
/// The class has entries the record format has no place for (invokedynamic),
/// or the record does not line up with the class: plain bytes differ.
#[allow(clippy::too_many_lines)] // one entry kind per arm
pub fn walk(scalars: &[u8], class: &[u8]) -> Result<Walk> {
    let (plain, plain_pool_size) = Pool::parse_prefix(
        class
            .get(8..)
            .ok_or_else(|| Error::Record("class file is cut short".into()))?,
    )?;
    let word = |at: usize| -> Result<u16> {
        scalars
            .get(at..at + 2)
            .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
            .ok_or_else(|| Error::Record("the record ends inside the pool".into()))
    };
    let plain_word = |at: usize| u16::from_be_bytes([class[at], class[at + 1]]);

    let header = Header {
        minor: (word(4)?, plain_word(4)),
        major: (word(2)?, plain_word(6)),
        pool_count: (word(6)?, plain_word(8)),
    };

    let mut entries = Vec::new();
    let mut cursor = 8;
    let mut index = 1;
    while index < plain.0.len() {
        let start = cursor;
        let byte = |at: usize| -> Result<u8> {
            scalars
                .get(at)
                .copied()
                .ok_or_else(|| Error::Record("the record ends inside the pool".into()))
        };
        let tag = byte(cursor)?;
        cursor += 1;
        let entry = &plain.0[index];
        let standard = standard_tag(entry);

        let mut variant = None;
        if !matches!(standard, UTF8 | INTEGER) {
            variant = Some(byte(cursor)?);
            cursor += 1;
        }

        let payload = match entry {
            Entry::Utf8(text) => {
                let raw = scalars
                    .get(cursor..cursor + 2 + text.len())
                    .ok_or_else(|| Error::Record("the record ends inside a Utf8 entry".into()))?;
                if raw[2..] != text[..] {
                    return Err(Error::Record(format!(
                        "pool entry {index} at {start:#x}: the Utf8 bytes {} differ from the class: {}",
                        hex::encode(&raw[2..]),
                        hex::encode(text)
                    )));
                }
                cursor += 2 + text.len();
                Payload::Utf8 {
                    word: u16::from_le_bytes([raw[0], raw[1]]),
                    length: u16::try_from(text.len()).unwrap_or(u16::MAX),
                }
            }
            Entry::Number(LONG | DOUBLE, value) => {
                let raw = scalars.get(cursor..cursor + 8);
                if raw != Some(value.as_slice()) {
                    return Err(Error::Record(format!(
                        "pool entry {index} at {start:#x}: the Long or Double bytes differ from the class"
                    )));
                }
                cursor += 8;
                Payload::Wide
            }
            Entry::Number(_, value) => {
                let raw = u32::from(word(cursor)?) << 16 | u32::from(word(cursor + 2)?);
                cursor += 4;
                Payload::Number {
                    raw,
                    value: u32::from_be_bytes(value.as_slice().try_into().unwrap_or_default()),
                }
            }
            &Entry::Class(value) | &Entry::String(value) => {
                let raw = word(cursor)?;
                cursor += 2;
                Payload::Index { raw, value }
            }
            &Entry::Pair(_, first, second) => {
                let raw = [word(cursor)?, word(cursor + 2)?];
                cursor += 4;
                Payload::Pair {
                    raw,
                    value: [first, second],
                }
            }
            Entry::Empty => {
                return Err(Error::Record(format!("pool entry {index} is empty")));
            }
        };

        entries.push(PoolEntry {
            start,
            tag,
            standard,
            variant,
            payload,
        });
        index += if matches!(standard, LONG | DOUBLE) {
            2
        } else {
            1
        };
    }

    let plain_body = &class[8 + plain_pool_size..];
    let mut class = class_header(&scalars[cursor..], plain_body)?;
    if let Some(fields) = &mut class.fields {
        fields.section = Section::from_reference(
            &scalars[cursor + fields.start..],
            &plain_body[fields.start..],
            &plain,
        );
        fields.start += cursor;
    }
    if let Some(fields) = &class.fields {
        if let Some([_, (_, descriptor), (_, name), _]) = fields.single {
            plain.check(descriptor, UTF8)?;
            plain.check(name, UTF8)?;
        }
        if let Some(attribute) = &fields.attribute {
            plain.check(attribute.name.1, UTF8)?;
        }
    }
    Ok(Walk {
        header,
        entries,
        end: cursor,
        class,
        scalar_read_end: None,
    })
}

fn class_header(raw: &[u8], plain: &[u8]) -> Result<ClassHeader> {
    fn word(bytes: &[u8], offset: usize) -> Result<u16> {
        let pair = bytes
            .get(offset..offset + 2)
            .ok_or_else(|| Error::Record("class header ends before all interface words".into()))?;
        Ok(u16::from_be_bytes([pair[0], pair[1]]))
    }

    let count = word(plain, 6)?;
    let interface_word = word(raw, 2)?;
    let interface_base = count
        .checked_mul(256)
        .and_then(|delta| interface_word.checked_sub(delta))
        .ok_or_else(|| {
            Error::Record("class header interface count cannot fit the record word".into())
        })?;
    let super_index = word(plain, 4)?;
    let fields_offset = 8 + usize::from(count) * 2;
    Ok(ClassHeader {
        flags: (word(raw, 0)?, word(plain, 0)?),
        this_word: word(raw, 4)?,
        interface_base,
        super_index: (super_index != 0).then_some((word(raw, 6)?, super_index)),
        interfaces: (0..usize::from(count))
            .map(|index| {
                let offset = 8 + index * 2;
                Ok((word(raw, offset)?, word(plain, offset)?))
            })
            .collect::<Result<_>>()?,
        fields: field_evidence(
            fields_offset,
            raw.get(fields_offset..),
            plain.get(fields_offset..),
        ),
    })
}

fn field_evidence(start: usize, raw: Option<&[u8]>, plain: Option<&[u8]>) -> Option<FieldEvidence> {
    let raw = raw?;
    let plain = plain?;
    let word = |bytes: &[u8], offset| {
        let pair: [u8; 2] = bytes.get(offset..offset + 2)?.try_into().ok()?;
        Some(u16::from_be_bytes(pair))
    };
    let count = (word(raw, 0)?, word(plain, 0)?);
    // The next eight bytes are a header only if the class actually has a field.
    // With multiple fields their order need not match the recovered class.
    let single = if count.1 == 1 && raw.len() >= 10 && plain.len() >= 10 {
        Some([
            (word(raw, 2)?, word(plain, 8)?),
            (word(raw, 4)?, word(plain, 6)?),
            (word(raw, 6)?, word(plain, 4)?),
            (word(raw, 8)?, word(plain, 2)? & FIELD_FLAGS),
        ])
    } else {
        None
    };
    let attribute = if single.is_some_and(|header| header[0].1 == 1) {
        field_attribute(raw.get(10..)?, plain.get(10..)?)
    } else {
        None
    };
    Some(FieldEvidence {
        start,
        count,
        single,
        attribute,
        section: None,
    })
}

fn field_attribute(raw: &[u8], plain: &[u8]) -> Option<FieldAttribute> {
    let raw_length = u32::from_be_bytes(raw.get(..4)?.try_into().ok()?);
    let length = u32::from_be_bytes(plain.get(2..6)?.try_into().ok()?);
    let end = usize::try_from(length).ok()?.checked_add(6)?;
    if length == 0 || raw.get(6..end)? != plain.get(6..end)? {
        return None;
    }
    Some(FieldAttribute {
        length: (raw_length, length),
        name: (
            u16::from_be_bytes(raw.get(4..6)?.try_into().ok()?),
            u16::from_be_bytes(plain.get(..2)?.try_into().ok()?),
        ),
    })
}

fn standard_tag(entry: &Entry) -> u8 {
    match entry {
        Entry::Empty => 0,
        Entry::Utf8(_) => UTF8,
        Entry::Number(tag, _) | Entry::Pair(tag, _, _) => *tag,
        Entry::Class(_) => CLASS,
        Entry::String(_) => STRING,
    }
}

/// Standard tags whose entries are a pair of indexes.
pub const PAIR_TAGS: [u8; 4] = [FIELD, METHOD, INTERFACE_METHOD, NAME_AND_TYPE];

/// Standard tags of four-byte numbers.
pub const NUMBER_TAGS: [u8; 2] = [INTEGER, FLOAT];

#[cfg(test)]
mod tests {
    use super::{class_header, field_attribute, field_evidence};

    #[test]
    fn aligns_class_words_and_checks_the_interface_list() {
        let plain = [0, 0x21, 0, 2, 0, 4, 0, 1, 0, 6];
        let raw = [0x12, 0x34, 0x23, 0x45, 0xab, 0xcd, 0x34, 0x56, 0x77, 0x88];
        let header = class_header(&raw, &plain).unwrap();
        assert_eq!(header.flags, (0x1234, 0x21));
        assert_eq!(header.this_word, 0xabcd);
        assert_eq!(header.interface_base, 0x2245);
        assert_eq!(header.super_index, Some((0x3456, 4)));
        assert_eq!(header.interfaces, [(0x7788, 6)]);
        assert!(class_header(&raw[..9], &plain).is_err());
    }

    #[test]
    fn field_evidence_pairs_words_only_for_one_field() {
        let raw = [0x12, 0x34, 0x23, 0x45, 0x34, 0x56, 0x45, 0x67, 0, 0];
        let mut plain = [0, 1, 0, 1, 0, 2, 0, 3, 0, 4];
        let evidence = field_evidence(20, Some(&raw), Some(&plain)).unwrap();
        assert_eq!(evidence.start, 20);
        assert_eq!(evidence.count, (0x1234, 1));
        assert_eq!(
            evidence.single,
            Some([(0x2345, 4), (0x3456, 3), (0x4567, 2), (0, 1)])
        );
        assert!(
            field_evidence(20, Some(&raw[..6]), Some(&plain))
                .unwrap()
                .single
                .is_none()
        );
        plain[1] = 2;
        assert!(
            field_evidence(20, Some(&raw), Some(&plain))
                .unwrap()
                .single
                .is_none()
        );
    }

    #[test]
    fn attribute_evidence_requires_a_complete_matching_payload() {
        let raw = [0x12, 0x34, 0x56, 0x78, 0x90, 0xab, 0xcd, 0xef];
        let mut plain = [0, 3, 0, 0, 0, 2, 0xcd, 0xef];
        let attribute = field_attribute(&raw, &plain).unwrap();
        assert_eq!(attribute.name, (0x90ab, 3));
        assert_eq!(attribute.length, (0x1234_5678, 2));
        assert!(field_attribute(&raw[..7], &plain).is_none());
        plain[7] = 0;
        assert!(field_attribute(&raw, &plain).is_none());
    }
}
