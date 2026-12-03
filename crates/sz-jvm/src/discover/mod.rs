//! Measure the [`Layout`] on the running game from invariants of `HotSpot`.
//!
//! - Every `Klass` starts with a C++ vtable inside `.rdata` of `jvm.dll` and lives
//!   in the compressed class space (one reserved gigabyte).
//! - A `Klass` and its `java.lang.Class` mirror point at each other.
//! - Superclass chains of all classes end at one root, `java.lang.Object`.
//! - Classes of one loader form a list that starts in its `ClassLoaderData`.
//! - The constant pool and the field array are reached by emulating virtual
//!   methods of a `Klass` until a register holds a structure that passes the
//!   checks ([`sz_emulator`]).
//! - `FieldInfo` positions are found on `java.lang.Class`, whose fields are known.
//!
//! The steps are in [`klass`] (members of `Klass` and of the mirror) and
//! [`pool`] (constant pool, field array, `String`, `ClassLoader`).

mod klass;
mod pool;

use std::collections::{BTreeMap, BTreeSet};

use sz_emulator::Emulator;
use sz_process::{LiveModule, Process};

use crate::memory::{Memory, i32_at};
use crate::{
    CLASS_SPACE_SIZE, Error, Layout, NARROW_LIMIT, Result, class_space_reservations, layout,
};

/// Bytes at the start of a `Klass` searched for its members.
const KLASS_SCAN: usize = 0x200;

/// `Klass` vtable slots searched for methods that reach the constant pool or the fields.
const VTABLE_SLOTS: u32 = 64;

/// Slots measured on the first analysed build: tried first, never trusted.
const SLOT_HINTS: [u32; 2] = [9, 20];

/// Klass candidates by address: the first [`KLASS_SCAN`] bytes of each.
type Klasses = BTreeMap<u64, Vec<u8>>;

/// Measure the layout of the JVM in `process`; `jvm` is its `jvm.dll`.
///
/// # Errors
///
/// A member cannot be found or is ambiguous, or the game's memory cannot be read.
pub fn discover(process: &Process, jvm: &LiveModule, jvm_sha256: &str) -> Result<Layout> {
    let memory = Memory::new(process);
    let threads = process.thread_environments()?;
    let emulator = Emulator::new(&memory, threads);

    let rdata = jvm
        .sections()?
        .into_iter()
        .find(|section| section.name == ".rdata")
        .ok_or_else(|| Error::Layout("jvm.dll has no .rdata section".into()))?;
    let rdata_start = jvm.base() + u64::from(rdata.rva);

    let (class_space, raw) = klass_candidates(
        process,
        rdata_start..rdata_start + u64::from(rdata.virtual_size),
    )?;

    let discovery = Discovery {
        memory: &memory,
        emulator,
        class_space: class_space..class_space + CLASS_SPACE_SIZE,
        code: jvm.base()..jvm.base() + u64::from(jvm.size()),
    };
    discovery.run(raw, jvm_sha256)
}

struct Discovery<'m> {
    memory: &'m Memory<'m>,
    emulator: Emulator<'m>,
    class_space: std::ops::Range<u64>,
    /// `jvm.dll` in memory: vtable entries outside it are not methods of the JVM.
    code: std::ops::Range<u64>,
}

impl Discovery<'_> {
    fn run(&self, raw: Klasses, jvm_sha256: &str) -> Result<Layout> {
        // Klass ↔ mirror: keep only candidates whose mirror points back.
        let (klass_mirror, mirror_klass) = self.mirror(&raw)?;
        let mut mirror_of = BTreeMap::new();
        for (&klass, bytes) in &raw {
            let mirror = crate::memory::u64_at(bytes, klass_mirror as usize);
            if mirror != 0
                && mirror.is_multiple_of(8)
                && mirror < NARROW_LIMIT
                && self.memory.u64(mirror + u64::from(mirror_klass)) == Some(klass)
            {
                mirror_of.insert(klass, mirror);
            }
        }
        let raw: Klasses = raw
            .into_iter()
            .filter(|(klass, _)| mirror_of.contains_key(klass))
            .collect();
        let klasses: BTreeSet<u64> = raw.keys().copied().collect();

        let (narrow_shift, class_klass) = self.narrow_shift(&klasses, &mirror_of)?;
        let klass_super = Self::superclass(&raw, &klasses)?;
        let lists = self.loader_lists(&raw, &klasses)?;
        let klass_array_element =
            Self::array_element(&raw, &klasses, &[klass_super, lists.klass_next])?;

        // Constant pool and fields of java.lang.Class, then FieldInfo positions from them.
        let (slot_constant_pool, pool) = self.constant_pool(class_klass)?;
        let other_slots: Vec<u32> = slot_order()
            .filter(|&slot| slot != slot_constant_pool)
            .collect();
        let (slot_field_array, array) = self.field_array(class_klass, &pool, &other_slots)?;
        let record = self.field_record(array, &pool)?;

        let fields = pool::Fields {
            slot_constant_pool,
            slot_field_array,
            record: &record,
        };
        let klass_field_count = self.field_count(&raw, &klasses, class_klass, &fields)?;

        let mirror_name = record.offset_of("name");
        let mirror_class_loader = record.offset_of("classLoader");

        let strings = self.strings(&mirror_of, mirror_name, narrow_shift, &fields)?;
        let class_loader_scl =
            self.system_loader_field(&raw, &mirror_of, mirror_name, &strings, &fields)?;
        let class_loader_data = self.loader_data_field(
            &raw,
            &mirror_of,
            mirror_class_loader,
            lists.klass_loader_data,
            narrow_shift,
        )?;

        Ok(Layout {
            jvm_sha256: jvm_sha256.to_owned(),
            version: layout::VERSION,
            narrow_shift,
            klass_next: lists.klass_next,
            klass_loader_data: lists.klass_loader_data,
            klass_mirror,
            klass_super,
            klass_array_element,
            klass_field_count,
            mirror_klass,
            mirror_name,
            mirror_class_loader,
            string_value: strings.value,
            string_coder: strings.coder,
            loader_data_classes: lists.loader_data_classes,
            class_loader_data,
            class_loader_scl,
            cp_tags: pool.tags,
            cp_holder: pool.holder,
            cp_symbols: pool.symbols,
            cp_utf8_tag: pool.utf8_tag,
            symbol_header: pool.symbol_header,
            slot_constant_pool,
            slot_field_array,
            field_stride: record.stride,
            field_flags: record.flags,
            field_name: record.name,
            field_signature: record.signature,
            field_offset: record.offset,
            field_initval: record.initval,
        })
    }

    /// Entry of vtable `slot` of `klass`, when it is code of `jvm.dll`.
    fn virtual_method(&self, klass: u64, slot: u32) -> Option<u64> {
        let vtable = self.memory.u64(klass)?;
        let entry = self.memory.u64(vtable + 8 * u64::from(slot))?;
        self.code.contains(&entry).then_some(entry)
    }

    fn in_class_space(&self, address: u64) -> bool {
        self.class_space.contains(&address)
    }
}

/// Scan the compressed class space for words that look like the start of a `Klass`:
/// a vtable pointer into `.rdata` followed by a plausible layout helper.
fn klass_candidates(process: &Process, vtables: std::ops::Range<u64>) -> Result<(u64, Klasses)> {
    let mut found = Klasses::new();
    let mut class_space = None;

    for region in class_space_reservations(process) {
        // The committed part comes first in the reservation, region by region.
        let mut address = region.allocation_base;
        while let Some(committed) = process.region_at(address) {
            if !committed.is_readable() || committed.base >= region.end() {
                break;
            }
            let bytes =
                process.read(committed.base, usize::try_from(committed.size).unwrap_or(0))?;

            for offset in (0..bytes.len().saturating_sub(KLASS_SCAN)).step_by(8) {
                let word = crate::memory::u64_at(&bytes, offset);
                let layout_helper = i32_at(&bytes, offset + 8);
                if vtables.contains(&word)
                    && layout_helper != 0
                    && layout_helper != i32::MIN
                    && layout_helper < 1 << 20
                {
                    found.insert(
                        committed.base + offset as u64,
                        bytes[offset..offset + KLASS_SCAN].to_vec(),
                    );
                }
            }
            address = committed.end();
        }
        class_space = Some(region.allocation_base);
    }

    match class_space {
        Some(base) if !found.is_empty() => Ok((base, found)),
        _ => Err(Error::Layout(
            "no Klass candidates in the compressed class space".into(),
        )),
    }
}

/// Vtable slots in the order they are tried: the hints first.
fn slot_order() -> impl Iterator<Item = u32> {
    SLOT_HINTS
        .into_iter()
        .chain((0..VTABLE_SLOTS).filter(|slot| !SLOT_HINTS.contains(slot)))
}

/// The most frequent value; on a tie the smallest, so the result does not depend on order.
fn most_common<K: Copy + Ord>(votes: &BTreeMap<K, usize>) -> Option<(K, usize)> {
    votes
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .map(|(&key, &count)| (key, count))
}

/// Every `step`-th item, the way the old tool sampled: `items[::step]`.
fn sample<T: Copy>(items: impl IntoIterator<Item = T>, count: usize, wanted: usize) -> Vec<T> {
    items.into_iter().step_by((count / wanted).max(1)).collect()
}
