//! The live constant pool as standard class-file entries.
//!
//! Each live tag has its measured value (see the layout). Names and strings are
//! `Symbol*`, resolved classes `Klass*`, member references and name-and-type two
//! u16 indexes (the low one first), numbers the value itself in little-endian.
//! The class file needs entries the pool may lack (`Code`, names of classes);
//! they are added at the end, and an entry that exists is reused.

use std::collections::{BTreeSet, HashMap};

use crate::memory::{Memory, u16_at, u64_at};
use crate::{Error, Jvm, Result};

// Standard tags (JVM spec, table 4.4-A).
const UTF8: u8 = 1;
const INTEGER: u8 = 3;
const FLOAT: u8 = 4;
const LONG: u8 = 5;
const DOUBLE: u8 = 6;
const CLASS: u8 = 7;
const STRING: u8 = 8;
const FIELD: u8 = 9;
const METHOD: u8 = 10;
const INTERFACE_METHOD: u8 = 11;
const NAME_AND_TYPE: u8 = 12;

/// The most entries a class file's pool holds.
const MAX_ENTRIES: usize = 0xffff;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Entry {
    /// Index 0, and the slot after a long or a double.
    Empty,
    Utf8(Vec<u8>),
    /// Class or string: the index of its `Utf8`.
    Named(u8, u16),
    /// Member reference or name-and-type: two indexes.
    Pair(u8, u16, u16),
    /// Integer, float, long or double: the big-endian value.
    Number(u8, Vec<u8>),
}

/// The pool of a class file being written.
pub(super) struct ClassPool {
    entries: Vec<Entry>,
    /// Entries of the pool in the game; the ones after are added for the class file.
    live: u16,
    /// The first index of each entry.
    indices: HashMap<Entry, u16>,
}

impl ClassPool {
    /// The pool of the class whose live `ConstantPool` is at `address`.
    pub fn read(jvm: &Jvm, memory: &Memory, address: u64) -> Result<Self> {
        let layout = jvm.layout();
        let unreadable =
            || Error::ClassFile(format!("constant pool at {address:#x} cannot be read"));
        let tag_array = memory
            .u64(address + u64::from(layout.cp_tags))
            .ok_or_else(unreadable)?;
        let length = memory.u32(tag_array).ok_or_else(unreadable)? as usize;
        if !(1..=MAX_ENTRIES).contains(&length) {
            return Err(Error::ClassFile(format!(
                "constant pool of {length} entries"
            )));
        }
        let tags = memory.read(tag_array + 4, length).ok_or_else(unreadable)?;
        let bytes = memory
            .read(address + u64::from(layout.cp_symbols), 8 * length)
            .ok_or_else(unreadable)?;
        let slot = |index: usize| u64_at(&bytes, 8 * index);
        // A slot's bytes, most significant first.
        let big_endian = |index: usize, width: usize| -> Vec<u8> {
            bytes[8 * index..8 * index + width]
                .iter()
                .rev()
                .copied()
                .collect()
        };

        let mut pool = Self {
            entries: vec![Entry::Empty; length],
            live: u16::try_from(length).expect("held under MAX_ENTRIES"),
            indices: HashMap::new(),
        };
        let symbol = |index: usize| {
            jvm.symbol_bytes(memory, slot(index))
                .ok_or_else(|| Error::ClassFile(format!("symbol of constant pool entry {index}")))
        };

        // Names first: the other entries point at them.
        for (index, &tag) in tags.iter().enumerate().skip(1) {
            if tag == layout.cp_utf8_tag {
                pool.set(index, Entry::Utf8(symbol(index)?));
            }
        }
        for (index, &tag) in tags.iter().enumerate().skip(1) {
            let entry = if tag == 0 || tag == layout.cp_utf8_tag {
                continue;
            } else if tag == layout.cp_class_tag {
                match jvm.class_name(slot(index)) {
                    Some(name) => Entry::Named(CLASS, pool.utf8(name.as_bytes())?),
                    // A resolved class whose name is unknown follows the entry of its name.
                    None if matches!(pool.entries[index - 1], Entry::Utf8(_)) => {
                        Entry::Named(CLASS, u16::try_from(index - 1).expect("pool index"))
                    }
                    None => {
                        return Err(Error::ClassFile(format!(
                            "class of constant pool entry {index} has no name"
                        )));
                    }
                }
            } else if tag == layout.cp_unresolved_class_tag {
                Entry::Named(CLASS, pool.utf8(&symbol(index)?)?)
            } else if tag == layout.cp_string_tag {
                Entry::Named(STRING, pool.utf8(&symbol(index)?)?)
            } else if let Some(standard) = pair_tag(layout, tag) {
                let first = u16_at(&bytes, 8 * index);
                let second = u16_at(&bytes, 8 * index + 2);
                Entry::Pair(standard, first, second)
            } else if let Some(standard) = number_tag(layout, tag) {
                let width = if matches!(standard, LONG | DOUBLE) {
                    8
                } else {
                    4
                };
                Entry::Number(standard, big_endian(index, width))
            } else {
                return Err(Error::ClassFile(format!(
                    "constant pool entry {index} has the unknown tag {tag}"
                )));
            };
            pool.set(index, entry);
        }
        Ok(pool)
    }

    pub fn live_entries(&self) -> u16 {
        self.live
    }

    fn set(&mut self, index: usize, entry: Entry) {
        let index16 = u16::try_from(index).expect("pool index");
        self.indices.entry(entry.clone()).or_insert(index16);
        self.entries[index] = entry;
    }

    /// The index of `entry`, added at the end when the pool has none.
    fn add(&mut self, entry: Entry) -> Result<u16> {
        if let Some(&index) = self.indices.get(&entry) {
            return Ok(index);
        }
        let index = u16::try_from(self.entries.len())
            .ok()
            .filter(|&index| usize::from(index) < MAX_ENTRIES)
            .ok_or_else(|| Error::ClassFile("constant pool is full".to_owned()))?;
        self.indices.insert(entry.clone(), index);
        self.entries.push(entry);
        Ok(index)
    }

    pub fn utf8(&mut self, text: &[u8]) -> Result<u16> {
        self.add(Entry::Utf8(text.to_vec()))
    }

    pub fn class(&mut self, name: &str) -> Result<u16> {
        let name = self.utf8(name.as_bytes())?;
        self.add(Entry::Named(CLASS, name))
    }

    /// Names of the classes the pool holds.
    pub fn class_names(&self) -> BTreeSet<&[u8]> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Named(CLASS, name) => self.text(*name),
                _ => None,
            })
            .collect()
    }

    /// Names of the owners of the interface method references.
    pub fn interface_owners(&self) -> BTreeSet<&[u8]> {
        self.entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Pair(INTERFACE_METHOD, owner, _) => match self.entry(*owner) {
                    Some(Entry::Named(CLASS, name)) => self.text(*name),
                    _ => None,
                },
                _ => None,
            })
            .collect()
    }

    /// Entry `index` is a constant for a field of type `descriptor`.
    pub fn holds_constant(&self, index: u16, descriptor: &str) -> bool {
        let tag = match descriptor {
            "J" => LONG,
            "F" => FLOAT,
            "D" => DOUBLE,
            "Ljava/lang/String;" => STRING,
            _ => INTEGER,
        };
        match self.entry(index) {
            Some(Entry::Number(found, _) | Entry::Named(found, _)) => *found == tag,
            _ => false,
        }
    }

    fn entry(&self, index: u16) -> Option<&Entry> {
        self.entries.get(usize::from(index))
    }

    fn text(&self, index: u16) -> Option<&[u8]> {
        match self.entry(index) {
            Some(Entry::Utf8(text)) => Some(text),
            _ => None,
        }
    }

    /// The standard encoding, count included.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let count = u16::try_from(self.entries.len()).expect("held under MAX_ENTRIES");
        let mut out = count.to_be_bytes().to_vec();
        for (index, entry) in self.entries.iter().enumerate().skip(1) {
            match entry {
                Entry::Empty => {
                    let after_wide =
                        matches!(self.entries[index - 1], Entry::Number(LONG | DOUBLE, _));
                    if !after_wide {
                        return Err(Error::ClassFile(format!(
                            "constant pool entry {index} is empty"
                        )));
                    }
                }
                Entry::Utf8(text) => {
                    let length = u16::try_from(text.len()).map_err(|_| {
                        Error::ClassFile(format!("constant pool text {index} is too long"))
                    })?;
                    out.push(UTF8);
                    out.extend_from_slice(&length.to_be_bytes());
                    out.extend_from_slice(text);
                }
                Entry::Named(tag, name) => {
                    out.push(*tag);
                    out.extend_from_slice(&name.to_be_bytes());
                }
                Entry::Pair(tag, first, second) => {
                    out.push(*tag);
                    out.extend_from_slice(&first.to_be_bytes());
                    out.extend_from_slice(&second.to_be_bytes());
                }
                Entry::Number(tag, bytes) => {
                    out.push(*tag);
                    out.extend_from_slice(bytes);
                }
            }
        }
        Ok(out)
    }
}

fn pair_tag(layout: &crate::Layout, tag: u8) -> Option<u8> {
    [
        (layout.cp_field_tag, FIELD),
        (layout.cp_method_tag, METHOD),
        (layout.cp_interface_method_tag, INTERFACE_METHOD),
        (layout.cp_name_and_type_tag, NAME_AND_TYPE),
    ]
    .into_iter()
    .find_map(|(live, standard)| (live == tag).then_some(standard))
}

fn number_tag(layout: &crate::Layout, tag: u8) -> Option<u8> {
    [
        (layout.cp_integer_tag, INTEGER),
        (layout.cp_float_tag, FLOAT),
        (layout.cp_long_tag, LONG),
        (layout.cp_double_tag, DOUBLE),
    ]
    .into_iter()
    .find_map(|(live, standard)| (live == tag).then_some(standard))
}
