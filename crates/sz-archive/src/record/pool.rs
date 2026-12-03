//! The constant pool: custom entries → standard ones.
//!
//! Every entry starts with a custom tag. Utf8 and Integer entries are read
//! directly. Every other tag is followed by a variant byte, and the pair
//! (tag, variant) selects how the entry is scrambled: an xor mask, a swap of two
//! ranges and a byte substitution applied to the stream ahead of the cursor,
//! then a formula for each index the entry holds.

use crate::tables::{ParserKey, Tables};
use crate::{Error, Result};

use super::Stream;
use super::format::Format;

// Standard constant pool tags (JVM spec, table 4.4-A).
pub const UTF8: u8 = 1;
pub const INTEGER: u8 = 3;
pub const FLOAT: u8 = 4;
pub const LONG: u8 = 5;
pub const DOUBLE: u8 = 6;
pub const CLASS: u8 = 7;
pub const STRING: u8 = 8;
pub const FIELD: u8 = 9;
pub const METHOD: u8 = 10;
pub const INTERFACE_METHOD: u8 = 11;
pub const NAME_AND_TYPE: u8 = 12;

#[derive(Debug, Clone)]
enum Entry {
    /// Index 0, and the slot after a Long or Double.
    Empty,
    Utf8(Vec<u8>),
    Integer,
    Float,
    Wide(u8),
    Class(u16),
    String(u16),
    Pair(u8, u16, u16),
}

impl Entry {
    fn tag(&self) -> u8 {
        match self {
            Self::Empty => 0,
            Self::Utf8(_) => UTF8,
            Self::Integer => INTEGER,
            Self::Float => FLOAT,
            Self::Wide(tag) | Self::Pair(tag, _, _) => *tag,
            Self::Class(_) => CLASS,
            Self::String(_) => STRING,
        }
    }
}

/// The decoded pool, for checking the indices the rest of the class uses.
pub struct Pool(Vec<Entry>);

impl Pool {
    /// A pool in the standard class-file encoding, count included.
    ///
    /// # Errors
    ///
    /// The bytes are not a pool of the entries a class file without
    /// `invokedynamic` holds, or an entry points at one of the wrong kind.
    pub fn parse(encoded: &[u8]) -> Result<Self> {
        let short = || Error::Record("constant pool is cut short".to_owned());
        let word = |at: usize| {
            encoded
                .get(at..at + 2)
                .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
                .ok_or_else(short)
        };
        let count = usize::from(word(0)?);
        let mut entries = vec![Entry::Empty];
        let mut cursor = 2;
        while entries.len() < count {
            let tag = *encoded.get(cursor).ok_or_else(short)?;
            cursor += 1;
            let (entry, length) = match tag {
                UTF8 => {
                    let length = usize::from(word(cursor)?);
                    let text = encoded
                        .get(cursor + 2..cursor + 2 + length)
                        .ok_or_else(short)?;
                    (Entry::Utf8(text.to_vec()), 2 + length)
                }
                INTEGER => (Entry::Integer, 4),
                FLOAT => (Entry::Float, 4),
                LONG | DOUBLE => (Entry::Wide(tag), 8),
                CLASS => (Entry::Class(word(cursor)?), 2),
                STRING => (Entry::String(word(cursor)?), 2),
                FIELD | METHOD | INTERFACE_METHOD | NAME_AND_TYPE => {
                    (Entry::Pair(tag, word(cursor)?, word(cursor + 2)?), 4)
                }
                _ => {
                    return Err(Error::Record(format!(
                        "constant pool entry {} has tag {tag}",
                        entries.len()
                    )));
                }
            };
            if cursor + length > encoded.len() {
                return Err(short());
            }
            cursor += length;
            let wide = matches!(entry, Entry::Wide(_));
            entries.push(entry);
            if wide {
                entries.push(Entry::Empty);
            }
        }
        ensure!(
            entries.len() == count && cursor == encoded.len(),
            "constant pool does not end where its count says"
        );

        let pool = Self(entries);
        check_references(&pool)?;
        Ok(pool)
    }

    /// Tag of entry `index`, or `None` outside the pool.
    #[must_use]
    pub fn tag(&self, index: u16) -> Option<u8> {
        let index = usize::from(index);
        (index > 0 && index < self.0.len()).then(|| self.0[index].tag())
    }

    /// Check that entry `index` exists and has the standard `tag`.
    ///
    /// # Errors
    ///
    /// It does not, and the message says what it is.
    pub fn check(&self, index: u16, tag: u8) -> Result<()> {
        ensure!(
            self.tag(index) == Some(tag),
            "constant pool entry {index} is not of tag {tag} (it is {:?})",
            self.tag(index)
        );
        Ok(())
    }

    pub(crate) fn utf8(&self, index: u16) -> Result<&[u8]> {
        self.check(index, UTF8)?;
        match &self.0[usize::from(index)] {
            Entry::Utf8(value) => Ok(value),
            _ => unreachable!("checked tag"),
        }
    }

    pub(crate) fn class(&self, index: u16) -> Result<u16> {
        self.check(index, CLASS)?;
        match &self.0[usize::from(index)] {
            Entry::Class(name) => Ok(*name),
            _ => unreachable!("checked tag"),
        }
    }

    /// The two indices of a field, method, interface method or name-and-type entry.
    pub(crate) fn pair(&self, index: u16, tag: u8) -> Result<(u16, u16)> {
        self.check(index, tag)?;
        match &self.0[usize::from(index)] {
            Entry::Pair(_, first, second) => Ok((*first, *second)),
            _ => unreachable!("checked tag"),
        }
    }
}

/// Read `count - 1` entries. Returns the pool and its standard encoding, count included.
pub(crate) fn read(
    stream: &mut Stream,
    count: usize,
    tables: &Tables,
    format: &Format,
) -> Result<(Pool, Vec<u8>)> {
    let mut entries = vec![Entry::Empty];
    let mut encoded = u16::try_from(count)
        .expect("count comes from a u16")
        .to_be_bytes()
        .to_vec();

    while entries.len() < count {
        let index = entries.len();
        let entry = read_entry(stream, count, index, tables, format, &mut encoded)?;

        let wide = matches!(entry, Entry::Wide(_));
        entries.push(entry);
        if wide {
            ensure!(
                entries.len() < count,
                "Long or Double entry {index} is the last one"
            );
            entries.push(Entry::Empty);
        }
    }

    let pool = Pool(entries);
    check_references(&pool)?;

    Ok((pool, encoded))
}

fn read_entry(
    stream: &mut Stream,
    count: usize,
    index: usize,
    tables: &Tables,
    format: &Format,
    encoded: &mut Vec<u8>,
) -> Result<Entry> {
    let pool = &format.pool;
    let tags = pool.tags;
    let start = stream.cursor;

    stream.xor(start + pool.entry_xor.offset, &pool.entry_xor.bytes);
    let tag = stream.byte()?;

    if tag == tags.utf8 {
        return read_utf8(stream, format, encoded);
    }

    if tag == tags.integer {
        let value = pool.integer.apply32(stream.u32()?);
        encoded.push(INTEGER);
        encoded.extend_from_slice(&value.to_be_bytes());
        return Ok(Entry::Integer);
    }

    // Every other entry: a variant byte, then the scrambling the pair selects.
    let variant = stream.byte()?;
    let key = u16::from(tag) << 8 | u16::from(variant);

    if let Some(mask) = pool.xors.get(&key) {
        stream.xor(start + mask.offset, &mask.bytes);
    }
    if let Some(swap) = pool.swaps.get(&key) {
        stream.swap(start + swap.offset, swap.left, swap.right, swap.width);
    }
    if let Some(substitution) = tables.substitutions.get(&ParserKey { tag, variant }) {
        let at = start + usize::from(substitution.offset);
        stream.substitute(at, usize::from(substitution.width), &substitution.table);
    }

    if tag == tags.class
        && let Some(formula) = pool.class.get(&variant)
    {
        let name = formula.apply16(stream.word()?);
        encoded.push(CLASS);
        encoded.extend_from_slice(&name.to_be_bytes());
        return Ok(Entry::Class(name));
    }

    if tag == tags.string
        && let Some(formula) = pool.string.get(&variant)
    {
        let value = formula.apply16(stream.word()?);
        ensure!(
            value > 0 && usize::from(value) < count,
            "String entry {index} points outside the pool: {value}"
        );
        encoded.push(STRING);
        encoded.extend_from_slice(&value.to_be_bytes());
        return Ok(Entry::String(value));
    }

    if tag == tags.float
        && let Some(formula) = pool.float.get(&variant)
    {
        let bits = formula.apply32(stream.u32()?);
        encoded.push(FLOAT);
        encoded.extend_from_slice(&bits.to_be_bytes());
        return Ok(Entry::Float);
    }

    if tag == tags.long || tag == tags.double {
        let standard = if tag == tags.long { LONG } else { DOUBLE };
        encoded.push(standard);
        stream.take_into(8, encoded)?;
        return Ok(Entry::Wide(standard));
    }

    if let Some(pair) = pool.pairs.get(&key) {
        let words = [stream.word()?, stream.word()?];
        let [(first_source, first), (second_source, second)] = &pair.outputs;
        let first = first.apply16(words[*first_source]);
        let second = second.apply16(words[*second_source]);

        encoded.push(pair.standard_tag);
        encoded.extend_from_slice(&first.to_be_bytes());
        encoded.extend_from_slice(&second.to_be_bytes());
        return Ok(Entry::Pair(pair.standard_tag, first, second));
    }

    Err(Error::Record(format!(
        "constant pool entry {index}: unknown tag {tag:#04x} with variant {variant:#04x}"
    )))
}

/// Utf8: a little-endian length word through a formula and two bit fixups, then the bytes.
fn read_utf8(stream: &mut Stream, format: &Format, encoded: &mut Vec<u8>) -> Result<Entry> {
    let word = stream.take(2)?;
    let mut length = i32::from(
        format
            .pool
            .utf8_length
            .apply16(u16::from_le_bytes([word[0], word[1]])),
    );

    // Fixups of the game's parser that a formula cannot express.
    if length & 0x200 == 0 {
        length -= 0x400;
    }
    ensure!(length >= 0, "Utf8 entry has a negative length {length}");
    length ^= (length & 0x4000) << 1;

    let length = u16::try_from(length)
        .map_err(|_| crate::Error::Record(format!("Utf8 length {length} is too large")))?;
    let mut value = Vec::with_capacity(usize::from(length));
    stream.take_into(usize::from(length), &mut value)?;

    encoded.push(UTF8);
    encoded.extend_from_slice(&length.to_be_bytes());
    encoded.extend_from_slice(&value);
    Ok(Entry::Utf8(value))
}

/// Every index an entry holds must point at an entry of the right tag.
fn check_references(pool: &Pool) -> Result<()> {
    for entry in &pool.0[1..] {
        match *entry {
            Entry::Class(name) | Entry::String(name) => pool.check(name, UTF8)?,

            Entry::Pair(NAME_AND_TYPE, name, descriptor) => {
                pool.check(name, UTF8)?;
                pool.check(descriptor, UTF8)?;
            }

            Entry::Pair(_, class, name_and_type) => {
                pool.check(class, CLASS)?;
                pool.check(name_and_type, NAME_AND_TYPE)?;
            }

            _ => {}
        }
    }

    Ok(())
}
