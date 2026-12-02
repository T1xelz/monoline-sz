//! Class families: classes the archive holds in several variants.
//!
//! A family class has no record of its own. Instead the archive holds
//! `<name>_$$ext$0` … `<name>_$$ext$9`, and the game loads one of them at random
//! on each launch. The entry name of a variant hashes the suffixed name, but its
//! IV comes from the plain class name.
//!
//! Family names appear nowhere in the archive, so they are found the way the
//! game would ask for them: every class name other classes refer to is tried.

use std::collections::{BTreeMap, BTreeSet};

use crate::cipher::Cipher;
use crate::{Error, Result};

/// Number of variants of every family.
pub const VARIANTS: usize = 10;

/// One family: its class name and the entry of each variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    pub name: String,
    pub entries: [String; VARIANTS],
}

impl Family {
    /// IV of every variant: from the family name, not from the entry name.
    ///
    /// # Errors
    ///
    /// Never for names made by [`Cipher::entry_name`]; kept for the shared error type.
    pub fn iv(&self, cipher: &Cipher) -> Result<[u8; 16]> {
        Cipher::iv(&cipher.entry_name(&self.name))
    }
}

/// Find the families among `candidates`: names with all variants in `records`.
///
/// # Errors
///
/// A family has only some of its variants, which means the archive is not what
/// this code expects.
pub fn find(
    cipher: &Cipher,
    candidates: &BTreeSet<String>,
    records: &BTreeSet<String>,
) -> Result<Vec<Family>> {
    let mut families = Vec::new();

    for name in candidates {
        let entries: [String; VARIANTS] =
            std::array::from_fn(|number| cipher.entry_name(&format!("{name}_$$ext${number}")));
        let present = entries
            .iter()
            .filter(|entry| records.contains(*entry))
            .count();

        match present {
            0 => {}
            VARIANTS => families.push(Family {
                name: name.clone(),
                entries,
            }),
            _ => {
                return Err(Error::Archive(format!(
                    "family {name} has {present} of {VARIANTS} variants"
                )));
            }
        }
    }

    Ok(families)
}

/// Every class name a standard class file refers to: Class entries and `L…;` in descriptors.
///
/// # Errors
///
/// The bytes are not a class file with a readable constant pool.
pub fn referenced_names(class: &[u8]) -> Result<BTreeSet<String>> {
    let pool = constant_pool(class)?;
    let mut names = BTreeSet::new();

    for &name_index in pool.classes.values() {
        let Some(value) = pool.utf8.get(&name_index) else {
            continue;
        };

        // Array classes name their element: `[Lfoo/Bar;` → `foo/Bar`.
        let value = value.trim_start_matches('[');
        let value = value
            .strip_prefix('L')
            .and_then(|value| value.strip_suffix(';'))
            .unwrap_or(value);
        if !value.is_empty() {
            names.insert(value.to_owned());
        }
    }

    for value in pool.utf8.values() {
        names.extend(descriptor_classes(value));
    }

    Ok(names)
}

/// `L…;` names inside a descriptor or signature, scanned left to right without overlaps.
fn descriptor_classes(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut from = 0;

    while let Some(offset) = text[from..].find('L') {
        let start = from + offset + 1;
        let name_end = text[start..].find(';').map(|end| start + end);

        match name_end {
            // Generic signatures: `<` and `>` are not part of a plain name.
            Some(end) if end > start && !text[start..end].contains(['<', '>', '\0']) => {
                names.push(text[start..end].to_owned());
                from = end + 1;
            }
            _ => from = start,
        }
    }

    names
}

// ---------------------------------------------------------------- constant pool

/// The parts of a standard constant pool needed here.
struct Pool {
    /// Index → text of Utf8 entries (lossy for invalid modified UTF-8).
    utf8: BTreeMap<u16, String>,

    /// Index of a Class entry → index of its name.
    classes: BTreeMap<u16, u16>,
}

fn constant_pool(class: &[u8]) -> Result<Pool> {
    let invalid = || Error::Archive("not a class file".to_owned());
    let word = |at: usize| {
        class
            .get(at..at + 2)
            .map(|bytes| u16::from_be_bytes([bytes[0], bytes[1]]))
    };

    if class.get(..4) != Some(&[0xca, 0xfe, 0xba, 0xbe]) {
        return Err(invalid());
    }

    let count = word(8).ok_or_else(invalid)?;
    let mut pool = Pool {
        utf8: BTreeMap::new(),
        classes: BTreeMap::new(),
    };

    let mut cursor = 10;
    let mut index = 1;
    while index < count {
        let tag = *class.get(cursor).ok_or_else(invalid)?;

        let size = match tag {
            1 => {
                let length = usize::from(word(cursor + 1).ok_or_else(invalid)?);
                let bytes = class
                    .get(cursor + 3..cursor + 3 + length)
                    .ok_or_else(invalid)?;
                pool.utf8
                    .insert(index, String::from_utf8_lossy(bytes).into_owned());
                3 + length
            }
            7 => {
                pool.classes
                    .insert(index, word(cursor + 1).ok_or_else(invalid)?);
                3
            }
            8 | 16 | 19 | 20 => 3,
            15 => 4,
            3 | 4 | 9..=12 | 17 | 18 => 5,
            5 | 6 => 9,
            _ => {
                return Err(Error::Archive(format!(
                    "constant pool tag {tag} at entry {index}"
                )));
            }
        };

        cursor += size;
        // Long and Double take two entries.
        index += if tag == 5 || tag == 6 { 2 } else { 1 };
    }

    Ok(pool)
}

#[cfg(test)]
mod tests {
    use super::descriptor_classes;

    #[test]
    fn descriptors_name_their_classes() {
        let names = descriptor_classes("(Ljava/lang/String;[Lfoo/Bar;I)Lbaz/Qux;");

        assert_eq!(names, ["java/lang/String", "foo/Bar", "baz/Qux"]);
    }

    #[test]
    fn generic_signatures_are_skipped_where_they_are_not_plain() {
        let names = descriptor_classes("Ljava/util/List<Lfoo/Bar;>;");

        assert_eq!(names, ["foo/Bar"]);
    }
}
