//! The constant pool cache and the resolved reference map: after linking, the
//! interpreter's field, invoke and string `ldc` instructions name entries of
//! these instead of constant pool indexes.
//!
//! On the sampled pools of linked classes:
//!
//! - the cache is a pointer of the pool header to a block that points back to the pool;
//! - its entries are `length` records of one stride, and the constant pool
//!   indexes they hold are every member reference of the pool and nothing but
//!   member references (or `invokedynamic` entries, whose tag is not measured);
//! - the reference map is an `Array<u2>` of the pool header that holds the
//!   index of every string of the pool.

use std::collections::BTreeSet;

use super::Discovery;
use super::pool::Pool;
use super::pool_tags::{Sampled, Tags};
use crate::memory::{u16_at, u32_at};
use crate::{Error, Result};

/// Bytes of the cache searched for its header members.
const CACHE_HEADER: u32 = 0x20;

/// The cache entries start at most this far and are at most this long.
const ENTRIES_LIMIT: u32 = 0x40;
const STRIDE_LIMIT: u32 = 0x40;

/// A cache never has more entries than the pool has slots, twice over.
const ENTRIES_PER_SLOT: usize = 2;

/// Linked pools that must fit, in percent.
const MOSTLY_PERCENT: usize = 95;

pub(super) struct CacheLayout {
    /// Offsets in the `ConstantPool`.
    pub pool_cache: u32,
    pub reference_map: u32,
    /// Offsets in the `ConstantPoolCache`.
    pub pool: u32,
    pub length: u32,
    pub first_index: u32,
    pub stride: u32,
}

/// One linked pool: its cache, and what the cache must hold.
struct Linked {
    cache: u64,
    /// Constant pool indexes of the member references.
    references: BTreeSet<u16>,
    /// Tags of the pool by index.
    tags: Vec<u8>,
}

impl Discovery<'_> {
    pub(super) fn pool_cache(
        &self,
        pools: &[Sampled],
        pool: &Pool,
        tags: &Tags,
    ) -> Result<CacheLayout> {
        let pointers: Vec<u32> = (0..pool.symbols)
            .step_by(8)
            .filter(|&offset| offset != pool.tags && offset != pool.holder)
            .collect();

        let (pool_cache, back) = self.cache_pointer(pools, &pointers)?;
        let members = [tags.field, tags.method, tags.interface_method];
        let linked: Vec<Linked> = pools
            .iter()
            .filter_map(|sampled| {
                let cache = self.memory.u64(sampled.address + u64::from(pool_cache))?;
                (cache != 0).then(|| Linked {
                    cache,
                    references: (1..sampled.tags.len())
                        .filter(|&index| members.contains(&sampled.tags[index]))
                        .filter_map(|index| u16::try_from(index).ok())
                        .collect(),
                    tags: sampled.tags.clone(),
                })
            })
            .collect();
        let (length, first_index, stride) =
            self.cache_entries(&linked, back, tags, pool.utf8_tag)?;

        let others: Vec<u32> = pointers
            .into_iter()
            .filter(|&offset| offset != pool_cache)
            .collect();
        let reference_map = self.reference_map(pools, &others, pool_cache, tags.string)?;

        Ok(CacheLayout {
            pool_cache,
            reference_map,
            pool: back,
            length,
            first_index,
            stride,
        })
    }

    /// `(pointer in the pool, pointer back in the cache)`: non-null on some pools,
    /// and pointing back on most of those.
    fn cache_pointer(&self, pools: &[Sampled], pointers: &[u32]) -> Result<(u32, u32)> {
        let mut found = Vec::new();
        for &pointer in pointers {
            let caches: Vec<(u64, u64)> = pools
                .iter()
                .filter_map(|pool| {
                    let cache = self.memory.u64(pool.address + u64::from(pointer))?;
                    (cache != 0 && cache.is_multiple_of(8)).then_some((pool.address, cache))
                })
                .collect();
            for back in (0..CACHE_HEADER).step_by(8) {
                let fits = caches
                    .iter()
                    .filter(|&&(pool, cache)| {
                        self.memory.u64(cache + u64::from(back)) == Some(pool)
                    })
                    .count();
                if mostly(fits, caches.len()) {
                    found.push((pointer, back));
                }
            }
        }
        one("constant pool cache", &found)
    }

    /// `(length, first index, stride)` of the cache entries (see the module).
    fn cache_entries(
        &self,
        linked: &[Linked],
        back: u32,
        tags: &Tags,
        utf8: u8,
    ) -> Result<(u32, u32, u32)> {
        // Tags no cache entry may name.
        let other = [
            0,
            utf8,
            tags.class,
            tags.unresolved_class,
            tags.string,
            tags.integer,
            tags.float,
            tags.long,
            tags.double,
            tags.name_and_type,
        ];
        let lengths: Vec<u32> = (0..CACHE_HEADER)
            .step_by(4)
            .filter(|&offset| offset != back && offset != back + 4)
            .collect();
        // One read of each cache, long enough for any plausible length.
        let caches: Vec<Option<Vec<u8>>> = linked
            .iter()
            .map(|pool| {
                let longest = ENTRIES_LIMIT as usize
                    + STRIDE_LIMIT as usize * ENTRIES_PER_SLOT * pool.tags.len();
                self.memory.read(pool.cache, longest)
            })
            .collect();

        let mut found = Vec::new();
        for &length in &lengths {
            for stride in (16..=STRIDE_LIMIT).step_by(8) {
                for first in (length + 4..ENTRIES_LIMIT + stride).step_by(2) {
                    let fits = linked
                        .iter()
                        .zip(&caches)
                        .filter(|(pool, bytes)| {
                            bytes.as_ref().is_some_and(|bytes| {
                                holds_references(pool, bytes, (length, first, stride), &other)
                            })
                        })
                        .count();
                    if mostly(fits, linked.len()) {
                        found.push((length, first, stride));
                    }
                }
            }
        }
        one("constant pool cache entries", &found)
    }

    /// The `Array<u2>*` of the pool header that holds the index of every string
    /// of each pool that has strings and a cache.
    fn reference_map(
        &self,
        pools: &[Sampled],
        pointers: &[u32],
        pool_cache: u32,
        string: u8,
    ) -> Result<u32> {
        let with_strings: Vec<(&Sampled, BTreeSet<u16>)> = pools
            .iter()
            .filter(|pool| {
                self.memory
                    .u64(pool.address + u64::from(pool_cache))
                    .is_some_and(|cache| cache != 0)
            })
            .map(|pool| {
                let strings = pool
                    .entries(string)
                    .filter_map(|(index, _)| u16::try_from(index).ok())
                    .collect();
                (pool, strings)
            })
            .filter(|(_, strings): &(_, BTreeSet<u16>)| !strings.is_empty())
            .collect();

        let found: Vec<u32> = pointers
            .iter()
            .copied()
            .filter(|&pointer| {
                let fits = with_strings
                    .iter()
                    .filter(|(pool, strings)| {
                        self.u16_array(pool.address + u64::from(pointer))
                            .is_some_and(|map| {
                                let map: BTreeSet<u16> = map.into_iter().collect();
                                strings.is_subset(&map)
                                    && map
                                        .iter()
                                        .all(|&index| usize::from(index) < pool.tags.len())
                            })
                    })
                    .count();
                mostly(fits, with_strings.len())
            })
            .collect();
        one("resolved reference map", &found)
    }

    /// The `Array<u2>` the pointer at `address` points at.
    fn u16_array(&self, address: u64) -> Option<Vec<u16>> {
        let array = self.memory.u64(address).filter(|&array| array != 0)?;
        let length = self.memory.u32(array).filter(|&length| length <= 0x10000)? as usize;
        let bytes = self.memory.read(array + 4, 2 * length)?;
        Some((0..length).map(|index| u16_at(&bytes, 2 * index)).collect())
    }
}

/// The cache in `bytes` read with `(length, first index, stride)` holds every
/// member reference of `pool` and no index of another kind.
fn holds_references(
    pool: &Linked,
    bytes: &[u8],
    (length, first, stride): (u32, u32, u32),
    other: &[u8],
) -> bool {
    let count = u32_at(bytes, length as usize) as usize;
    if count < pool.references.len() || count > ENTRIES_PER_SLOT * pool.tags.len() {
        return false;
    }
    let mut seen = BTreeSet::new();
    for entry in 0..count {
        let at = first as usize + entry * stride as usize;
        let Some(index) = bytes.get(at..at + 2).map(|word| u16_at(word, 0)) else {
            return false;
        };
        match pool.tags.get(usize::from(index)) {
            Some(tag) if index != 0 && !other.contains(tag) => {
                seen.insert(index);
            }
            _ => return false,
        }
    }
    pool.references.is_subset(&seen)
}

fn mostly(fits: usize, total: usize) -> bool {
    total > 0 && fits * 100 >= total * MOSTLY_PERCENT
}

fn one<T: std::fmt::Debug + Copy>(what: &str, found: &[T]) -> Result<T> {
    match found {
        [one] => Ok(*one),
        _ => Err(Error::Layout(format!("{what} is ambiguous: {found:x?}"))),
    }
}
