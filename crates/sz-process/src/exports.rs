//! Named exports of a module, read from its export directory in memory.

use std::collections::HashMap;

use crate::Memory;

/// Export names past this length are not C runtime names we look for.
const NAME_LIMIT: u32 = 256;

/// RVA of every named export that points into the module; forwarders are
/// left out. `None` when the export directory cannot be read.
#[must_use]
pub fn exports(module: &dyn Memory) -> Option<HashMap<String, u32>> {
    let u32_at = |rva: u32| {
        module
            .read(rva, 4)
            .ok()
            .map(|bytes| u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let u16_at = |rva: u32| {
        module
            .read(rva, 2)
            .ok()
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
    };

    // e_lfanew → PE header; the export directory is the first data directory (+0x88 in PE32+).
    let pe = u32_at(0x3c)?;
    let directory = u32_at(pe + 0x88)?;
    let directory_size = u32_at(pe + 0x8c)?;
    if directory == 0 {
        return Some(HashMap::new());
    }

    let functions = u32_at(directory + 0x1c)?;
    let names = u32_at(directory + 0x20)?;
    let ordinals = u32_at(directory + 0x24)?;
    let count = u32_at(directory + 0x18)?;

    let mut found = HashMap::new();
    for index in 0..count {
        let name = u32_at(names + 4 * index)?;
        let ordinal = u32::from(u16_at(ordinals + 2 * index)?);
        let rva = u32_at(functions + 4 * ordinal)?;
        let forwarder = (directory..directory + directory_size).contains(&rva);
        if forwarder {
            continue;
        }
        found.insert(text(module, name)?, rva);
    }
    Some(found)
}

fn text(module: &dyn Memory, rva: u32) -> Option<String> {
    let mut name = Vec::new();
    for at in rva..rva + NAME_LIMIT {
        let byte = module.read(at, 1).ok()?[0];
        if byte == 0 {
            return String::from_utf8(name).ok();
        }
        name.push(byte);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::exports;
    use crate::{Error, Memory, Result};

    struct Image(Vec<u8>);

    impl Memory for Image {
        fn read(&self, rva: u32, length: usize) -> Result<Vec<u8>> {
            let start = rva as usize;
            self.0
                .get(start..start + length)
                .map(<[u8]>::to_vec)
                .ok_or(Error::OutsideModule { rva, length })
        }
    }

    #[test]
    fn reads_named_exports_and_skips_forwarders() {
        let mut image = vec![0u8; 0x400];
        let mut put =
            |at: usize, value: u32| image[at..at + 4].copy_from_slice(&value.to_le_bytes());
        put(0x3c, 0x80);
        put(0x80 + 0x88, 0x200);
        put(0x80 + 0x8c, 0x100);
        put(0x200 + 0x18, 2);
        put(0x200 + 0x1c, 0x240);
        put(0x200 + 0x20, 0x250);
        put(0x200 + 0x24, 0x260);
        put(0x240, 0x1000);
        put(0x244, 0x2f0); // inside the directory: a forwarder
        put(0x250, 0x280);
        put(0x254, 0x290);
        image[0x260] = 0;
        image[0x262] = 1;
        image[0x280..0x288].copy_from_slice(b"memmove\0");
        image[0x290..0x294].copy_from_slice(b"fwd\0");

        let found = exports(&Image(image)).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found["memmove"], 0x1000);
    }
}
