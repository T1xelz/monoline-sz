//! The caches of a linked class, as constant pool indexes: field and invoke
//! instructions name an entry of the constant pool cache, `ldc` of a string a
//! resolved reference. A class not linked yet has no cache.

use sz_archive::record::runtime::Linked;

use crate::memory::{Memory, u16_at};
use crate::{Error, Jvm, Result};

/// Caches index entries with a u16.
const MAX_ENTRIES: u32 = 0x10000;

impl Jvm {
    /// The caches of the constant pool at `pool`, or `None` before linking.
    pub(super) fn linked(&self, memory: &Memory, pool: u64) -> Result<Option<Linked>> {
        let layout = self.layout();
        let invalid = |what: &str| Error::ClassFile(format!("constant pool at {pool:#x}: {what}"));
        let cache = memory
            .u64(pool + u64::from(layout.cp_cache))
            .ok_or_else(|| invalid("cannot be read"))?;
        if cache == 0 {
            return Ok(None);
        }
        if memory.u64(cache + u64::from(layout.cache_pool)) != Some(pool) {
            return Err(invalid("its cache belongs to another pool"));
        }

        let length = memory
            .u32(cache + u64::from(layout.cache_length))
            .filter(|&length| length <= MAX_ENTRIES)
            .ok_or_else(|| invalid("cache length"))?;
        let stride = layout.cache_stride as usize;
        let bytes = if length == 0 {
            Vec::new()
        } else {
            memory
                .read(
                    cache + u64::from(layout.cache_first_index),
                    stride * (length as usize - 1) + 2,
                )
                .ok_or_else(|| invalid("cache cannot be read"))?
        };
        let cache = (0..length as usize)
            .map(|entry| u16_at(&bytes, entry * stride))
            .collect();

        let map = memory
            .u64(pool + u64::from(layout.cp_reference_map))
            .ok_or_else(|| invalid("cannot be read"))?;
        let references = if map == 0 {
            Vec::new()
        } else {
            let length = memory
                .u32(map)
                .filter(|&length| length <= MAX_ENTRIES)
                .ok_or_else(|| invalid("reference map length"))? as usize;
            let bytes = memory
                .read(map + 4, 2 * length)
                .ok_or_else(|| invalid("reference map cannot be read"))?;
            (0..length).map(|index| u16_at(&bytes, 2 * index)).collect()
        };

        Ok(Some(Linked { cache, references }))
    }
}
