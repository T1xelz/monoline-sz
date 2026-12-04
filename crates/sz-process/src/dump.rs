//! A dump of `jvm.dll` saved as a PE file.
//!
//! Offsets in memory (RVAs) become file offsets through the section table. A
//! dump made from memory may keep sections without file data; those bytes are
//! not in the dump and reading them is an error.

use std::fs;
use std::path::Path;

use crate::{Error, Memory, Result};

/// A PE file read into memory, with its section table.
pub struct Dump {
    data: Vec<u8>,
    sections: Vec<Section>,
}

/// One entry of a PE section table.
#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub rva: u32,
    pub virtual_size: u32,
    pub file_offset: u32,
    pub file_size: u32,
}

impl Dump {
    /// The section table of the dump.
    #[must_use]
    pub fn sections(&self) -> &[Section] {
        &self.sections
    }

    /// Read a dump of `jvm.dll`.
    ///
    /// # Errors
    ///
    /// The file cannot be read or is not a PE file.
    pub fn open(path: &Path) -> Result<Self> {
        let data = fs::read(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;

        let sections = sections(&data).ok_or_else(|| Error::NotPe(path.display().to_string()))?;
        Ok(Self { data, sections })
    }
}

impl Memory for Dump {
    fn read(&self, rva: u32, length: usize) -> Result<Vec<u8>> {
        let outside = || Error::OutsideModule { rva, length };

        let section = self
            .sections
            .iter()
            .find(|section| {
                rva >= section.rva
                    && rva - section.rva < section.virtual_size.max(section.file_size)
            })
            .ok_or_else(outside)?;

        // Only bytes the file holds: past file_size the section is not in the dump.
        let inside = usize::try_from(rva - section.rva).expect("u32 fits in usize");
        if inside + length > usize::try_from(section.file_size).expect("u32 fits in usize") {
            return Err(outside());
        }

        let start = usize::try_from(section.file_offset).expect("u32 fits in usize") + inside;
        self.data
            .get(start..start + length)
            .map(<[u8]>::to_vec)
            .ok_or_else(outside)
    }
}

/// Section table of a PE file (or of its headers), or `None` when they do not hold together.
pub(crate) fn sections(data: &[u8]) -> Option<Vec<Section>> {
    let u16_at = |at: usize| {
        data.get(at..at + 2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
    };
    let u32_at = |at: usize| {
        data.get(at..at + 4)
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };

    if data.get(..2) != Some(b"MZ") {
        return None;
    }

    // e_lfanew → "PE\0\0", then the COFF header: section count at +6, optional header size at +20.
    let pe = usize::try_from(u32_at(0x3c)?).ok()?;
    if data.get(pe..pe + 4) != Some(b"PE\0\0") {
        return None;
    }
    let count = usize::from(u16_at(pe + 6)?);
    let table = pe + 24 + usize::from(u16_at(pe + 20)?);

    (0..count)
        .map(|index| {
            let entry = table + 40 * index;
            let name = data.get(entry..entry + 8)?;
            let end = name.iter().position(|&byte| byte == 0).unwrap_or(8);

            Some(Section {
                name: String::from_utf8_lossy(&name[..end]).into_owned(),
                virtual_size: u32_at(entry + 8)?,
                rva: u32_at(entry + 12)?,
                file_size: u32_at(entry + 16)?,
                file_offset: u32_at(entry + 20)?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Dump, sections};
    use crate::Memory;

    /// A minimal PE: one section at RVA 0x1000 with 0x10 bytes of file data at 0x200.
    fn small_pe() -> Vec<u8> {
        let mut data = vec![0u8; 0x210];
        data[..2].copy_from_slice(b"MZ");
        data[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        data[0x40..0x44].copy_from_slice(b"PE\0\0");
        data[0x46..0x48].copy_from_slice(&1u16.to_le_bytes());
        data[0x54..0x56].copy_from_slice(&0u16.to_le_bytes());

        let section = 0x40 + 24;
        data[section + 8..section + 12].copy_from_slice(&0x2000u32.to_le_bytes());
        data[section + 12..section + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        data[section + 16..section + 20].copy_from_slice(&0x10u32.to_le_bytes());
        data[section + 20..section + 24].copy_from_slice(&0x200u32.to_le_bytes());

        for (index, byte) in data[0x200..0x210].iter_mut().enumerate() {
            *byte = u8::try_from(index).unwrap();
        }
        data
    }

    #[test]
    fn rvas_map_through_the_section_table() {
        let data = small_pe();
        let dump = Dump {
            sections: sections(&data).unwrap(),
            data,
        };

        assert_eq!(dump.read(0x1004, 3).unwrap(), [4, 5, 6]);
        assert!(
            dump.read(0x100e, 4).is_err(),
            "past the file data of the section"
        );
        assert!(dump.read(0x5000, 1).is_err(), "outside every section");
    }

    #[test]
    fn other_files_are_not_pe() {
        assert!(sections(b"not a PE file").is_none());
    }
}
