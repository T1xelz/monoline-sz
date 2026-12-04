//! The constant pool of an encoded record: the reverse of `pool::read`.
//!
//! The game's parser takes the class name from entry 2, and the game's own
//! classes keep the superclass at entry 4 or 5. When the source pool differs,
//! the entries in slots 1 to 4 (and 5, under a long or double at 4) move to
//! the end, and the two names and their Class entries take their place, the
//! superclass at 4. Every other index stays, so `ldc` operands keep their
//! width.
//! [`Remap`] gives the record index of each source index.
//!
//! Each entry is written with the first variant the format knows for its tag;
//! the scrambling that variant selects is recorded on the [`Writer`] and undone
//! once the whole stream is built.

use std::collections::HashMap;

use crate::tables::{ParserKey, Tables};
use crate::{Error, Result};

use super::encode_class::{Mutation, Writer};
use super::format::{Format, Pair};
use super::formula::Formula;
use super::pool::{self, Entry, Pool};

/// Source constant pool index → index in the record pool.
pub(crate) struct Remap {
    /// (source index, record index) of the entries moved to the end.
    moved: Vec<(u16, u16)>,
    count: usize,
    /// Record index of the superclass, 0 for none.
    pub super_index: u16,
}

impl Remap {
    /// The record index of a source index; 0 and indexes outside the pool are refused.
    pub fn index(&self, source: u16) -> Result<u16> {
        ensure!(
            source > 0 && usize::from(source) < self.count,
            "constant pool index {source} is outside the pool"
        );

        Ok(self
            .moved
            .iter()
            .find(|(from, _)| *from == source)
            .map_or(source, |(_, to)| *to))
    }

    /// [`Remap::index`], with 0 kept for "none".
    pub fn optional(&self, source: u16) -> Result<u16> {
        if source == 0 {
            Ok(0)
        } else {
            self.index(source)
        }
    }
}

/// Pool indexes the game's own classes keep their superclass at. The header
/// formula for it holds only there: the game read an encoded 35 as 39.
const SUPER_INDEXES: [u16; 2] = [4, 5];

/// The record pool for a class whose `this_class` is `this` and superclass
/// `super_class` (0 for `java/lang/Object`) in `source`.
pub(crate) fn remap(source: &Pool, this: u16, super_class: u16) -> Result<(Pool, Remap)> {
    let name = source.utf8(source.class(this)?)?.to_vec();
    let super_name = if super_class == 0 {
        None
    } else {
        Some(source.utf8(source.class(super_class)?)?.to_vec())
    };
    let mut entries = source.0.clone();
    if this == 2 && (super_class == 0 || SUPER_INDEXES.contains(&super_class)) {
        let remap = Remap {
            moved: Vec::new(),
            count: entries.len(),
            super_index: super_class,
        };
        return Ok((Pool(entries), remap));
    }

    // Slots 1..=2, or 1..=4 with a superclass, and one more when a long or
    // double starts at the last of them.
    let reserved = if super_name.is_some() { 4 } else { 2 };
    ensure!(
        entries.len() > reserved,
        "constant pool has {} entries, fewer than {reserved}",
        entries.len() - 1
    );
    let wide = |entry: &Entry| matches!(entry, Entry::Number(pool::LONG | pool::DOUBLE, _));
    let freed = if wide(&entries[reserved]) {
        reserved + 1
    } else {
        reserved
    };
    ensure!(
        u16::try_from(entries.len() + freed).is_ok(),
        "constant pool has {} entries, {freed} more do not fit",
        entries.len()
    );

    let mut moved = Vec::new();
    for slot in 1..=freed {
        let entry = entries[slot].clone();
        if matches!(entry, Entry::Empty) {
            continue;
        }
        let to = u16::try_from(entries.len()).expect("checked above");
        moved.push((u16::try_from(slot).expect("a small slot"), to));
        entries.push(entry.clone());
        if wide(&entry) {
            entries.push(Entry::Empty);
        }
    }
    let remap = Remap {
        moved,
        count: source.count(),
        super_index: if super_name.is_some() { 4 } else { 0 },
    };

    for entry in &mut entries {
        *entry = match *entry {
            Entry::Class(name) => Entry::Class(remap.index(name)?),
            Entry::String(text) => Entry::String(remap.index(text)?),
            Entry::Pair(tag, first, second) => {
                Entry::Pair(tag, remap.index(first)?, remap.index(second)?)
            }
            ref other => other.clone(),
        };
    }

    entries[1] = Entry::Utf8(name.clone());
    entries[2] = Entry::Class(1);
    if let Some(super_name) = super_name {
        entries[3] = Entry::Utf8(super_name);
        entries[4] = Entry::Class(3);
    }
    // A freed slot after them holds the name again: any entry would do.
    if freed > reserved {
        entries[freed] = Entry::Utf8(name);
    }

    let pool = Pool(entries);
    pool::check_references(&pool)?;
    Ok((pool, remap))
}

/// Write every entry of `pool` in the format of the record.
pub(crate) fn write(
    pool: &Pool,
    writer: &mut Writer,
    tables: &Tables,
    format: &Format,
) -> Result<()> {
    let formats = &format.pool;
    let tags = formats.tags;

    for entry in &pool.0[1..] {
        if matches!(entry, Entry::Empty) {
            continue;
        }

        let start = writer.cursor();
        writer.mutate(Mutation::Xor(
            start + formats.entry_xor.offset,
            formats.entry_xor.bytes.clone(),
        ));

        match entry {
            Entry::Empty => unreachable!("skipped above"),

            Entry::Utf8(text) => {
                writer.byte(tags.utf8);
                writer.bytes(&utf8_length_word(format, text.len())?.to_le_bytes());
                writer.bytes(text);
            }

            Entry::Number(pool::INTEGER, value) => {
                writer.byte(tags.integer);
                writer.u32(formats.integer.invert32(u32_of(value)));
            }

            Entry::Number(pool::FLOAT, value) => {
                let (variant, formula) = float_variant(&formats.float)?;
                scramble(writer, start, tags.float, variant, tables, format)?;
                writer.u32(formula.invert32(u32_of(value)));
            }

            Entry::Number(standard, value) => {
                let tag = if *standard == pool::LONG {
                    tags.long
                } else {
                    tags.double
                };
                scramble(
                    writer,
                    start,
                    tag,
                    wide_variant(tag, tables, format)?,
                    tables,
                    format,
                )?;
                writer.bytes(value);
            }

            Entry::Class(name) => {
                let (variant, formula) = first_variant(&formats.class)?;
                scramble(writer, start, tags.class, variant, tables, format)?;
                writer.word(formula.invert16(*name));
            }

            Entry::String(text) => {
                let (variant, formula) = first_variant(&formats.string)?;
                scramble(writer, start, tags.string, variant, tables, format)?;
                writer.word(formula.invert16(*text));
            }

            Entry::Pair(standard, first, second) => {
                let (key, pair) = pair_variant(*standard, &formats.pairs)?;
                let [tag, variant] = key.to_be_bytes();
                scramble(writer, start, tag, variant, tables, format)?;

                let mut words = [0; 2];
                for ((source, formula), value) in pair.outputs.iter().zip([first, second]) {
                    words[*source] = formula.invert16(*value);
                }
                writer.word(words[0]);
                writer.word(words[1]);
            }
        }
    }

    Ok(())
}

/// Write the tag and variant bytes and record the scrambling they select, in
/// the order the parser applies it.
fn scramble(
    writer: &mut Writer,
    start: usize,
    tag: u8,
    variant: u8,
    tables: &Tables,
    format: &Format,
) -> Result<()> {
    writer.byte(tag);
    writer.byte(variant);

    let key = u16::from(tag) << 8 | u16::from(variant);
    if let Some(mask) = format.pool.xors.get(&key) {
        writer.mutate(Mutation::Xor(start + mask.offset, mask.bytes.clone()));
    }
    if let Some(swap) = format.pool.swaps.get(&key) {
        writer.mutate(Mutation::Swap(start + swap.offset, *swap));
    }
    if let Some(substitution) = tables.substitutions.get(&ParserKey { tag, variant }) {
        writer.mutate(Mutation::Substitute(
            start + usize::from(substitution.offset),
            usize::from(substitution.width),
            Box::new(inverse(&substitution.table)?),
        ));
    }

    Ok(())
}

/// The Utf8 length word that `pool::utf8_length` reads as `length`.
fn utf8_length_word(format: &Format, length: usize) -> Result<u16> {
    let cannot = || Error::Record(format!("Utf8 length {length} cannot be encoded"));
    let length = u16::try_from(length).map_err(|_| cannot())?;

    // Undo the parser's fixups, then the formula, and check the result.
    let value = length ^ ((length & 0x4000) << 1);
    let value = if value & 0x200 == 0 {
        value.checked_add(0x400).ok_or_else(cannot)?
    } else {
        value
    };
    let word = format.pool.utf8_length.invert16(value);

    match pool::utf8_length(format, word) {
        Ok(decoded) if decoded == length => Ok(word),
        _ => Err(cannot()),
    }
}

/// Float variant checked in the game (412 raw-bit checks, 2026-11-28). The
/// game reads variant 0x00 differently from its formula: 7/3 0x40155555
/// came back as 0x40154555.
const FLOAT_VARIANT: u8 = 0xef;

fn float_variant(formulas: &HashMap<u8, Formula>) -> Result<(u8, &Formula)> {
    formulas
        .get_key_value(&FLOAT_VARIANT)
        .map(|(variant, formula)| (*variant, formula))
        .ok_or_else(|| {
            Error::Record(format!(
                "the format has no float variant {FLOAT_VARIANT:#04x}, the one checked in the game"
            ))
        })
}

/// The lowest variant with a formula: any of them reads the same value.
fn first_variant(formulas: &HashMap<u8, Formula>) -> Result<(u8, &Formula)> {
    formulas
        .iter()
        .min_by_key(|(variant, _)| **variant)
        .map(|(variant, formula)| (*variant, formula))
        .ok_or_else(|| Error::Record("the format has no variant for a constant".to_owned()))
}

/// Long and double values are stored as they are; the variant only has to be
/// one the parser knows, so the lowest one the format or tables scramble.
fn wide_variant(tag: u8, tables: &Tables, format: &Format) -> Result<u8> {
    let pool = &format.pool;
    let keyed = pool.xors.keys().chain(pool.swaps.keys()).copied();
    let substituted = tables
        .substitutions
        .keys()
        .map(|key| u16::from(key.tag) << 8 | u16::from(key.variant));

    keyed
        .chain(substituted)
        .filter(|key| key >> 8 == u16::from(tag))
        .map(|key| key.to_be_bytes()[1])
        .min()
        .ok_or_else(|| Error::Record(format!("the format knows no variant of tag {tag:#04x}")))
}

/// The lowest (tag, variant) of a standard pair tag whose two words can be undone.
fn pair_variant(standard: u8, pairs: &HashMap<u16, Pair>) -> Result<(u16, &Pair)> {
    pairs
        .iter()
        .filter(|(_, pair)| pair.standard_tag == standard && pair.outputs[0].0 != pair.outputs[1].0)
        .min_by_key(|(key, _)| **key)
        .map(|(key, pair)| (*key, pair))
        .ok_or_else(|| Error::Record(format!("the format has no variant for pool tag {standard}")))
}

/// The inverse of a byte substitution.
pub(crate) fn inverse(table: &[u8; 256]) -> Result<[u8; 256]> {
    let mut inverse = [0u8; 256];
    let mut seen = [false; 256];
    for (source, &target) in table.iter().enumerate() {
        ensure!(
            !seen[usize::from(target)],
            "byte substitution maps two bytes to {target:#04x}"
        );
        seen[usize::from(target)] = true;
        inverse[usize::from(target)] = u8::try_from(source).expect("256 entries");
    }
    Ok(inverse)
}

fn u32_of(value: &[u8]) -> u32 {
    u32::from_be_bytes([value[0], value[1], value[2], value[3]])
}
