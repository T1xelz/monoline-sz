//! Constant pool, field array and the Java classes whose fields the layout needs.
//!
//! Both structures are reached only through emulated virtual methods of a
//! `Klass`: the run stops when a register holds something that passes the
//! checks below. Field positions are then learned from `java.lang.Class`.

use std::collections::{BTreeMap, BTreeSet};

use super::klass::as_offset;
use super::{Discovery, Klasses, most_common, sample, slot_order};
use crate::memory::{i32_at, u16_at, u32_at, u64_at};
use crate::{ARRAY_BASE, ARRAY_LENGTH, NARROW_LIMIT};
use crate::{Error, Result, names};

/// Tag values a constant pool may hold, permuted or not.
const VALID_TAGS: [u8; 23] = [
    0, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 15, 16, 17, 18, 19, 20, 100, 101, 102, 103, 104,
];

/// `java.lang.Class` fields present in every JDK since 9, with their access flags.
const CLASS_FIELDS: [(&str, u16); 2] = [("name", 0x0082), ("classLoader", 0x0012)];

/// A constant pool of one class and where its members are.
pub(super) struct Pool {
    pub address: u64,
    /// Offset of the pointer back to the `Klass`.
    pub holder: u32,
    /// Offset of the pointer to the tag array (u32 length, then one byte per entry).
    pub tags: u32,
    /// Offset of the entries: one pointer per index, `Symbol*` for `Utf8`.
    pub symbols: u32,
    pub symbol_header: u32,
    pub utf8_tag: u8,
}

/// Positions of the members of a `FieldInfo` record, in 16-bit words.
pub(super) struct FieldRecord {
    pub stride: u32,
    pub flags: u32,
    pub name: u32,
    pub signature: u32,
    pub offset: u32,
    pub initval: u32,
    /// Fields of `java.lang.Class`: name → value of the offset word.
    offsets: BTreeMap<String, u16>,
}

/// Everything needed to read the fields of any class.
pub(super) struct Fields<'f> {
    pub slot_constant_pool: u32,
    pub slot_field_array: u32,
    pub record: &'f FieldRecord,
}

/// Offsets of `java.lang.String.value` and `.coder`.
pub(super) struct Strings {
    pub value: u32,
    pub coder: u32,
    narrow_shift: u32,
}

/// One field of a class: name → (offset, access flags).
type FieldMap = BTreeMap<String, (u32, u16)>;

impl FieldRecord {
    /// Byte offset of a field of `java.lang.Class` (the offset word keeps it shifted by 2).
    pub fn offset_of(&self, name: &str) -> u32 {
        u32::from(self.offsets[name] >> 2)
    }
}

impl Discovery<'_> {
    /// The first vtable slot of `klass` whose method reaches its constant pool.
    pub(super) fn constant_pool(&self, klass: u64) -> Result<(u32, Pool)> {
        slot_order()
            .find_map(|slot| self.constant_pool_at(klass, slot).map(|pool| (slot, pool)))
            .ok_or_else(|| Error::Layout("no Klass virtual method yields a constant pool".into()))
    }

    pub(super) fn constant_pool_at(&self, klass: u64, slot: u32) -> Option<Pool> {
        let entry = self.virtual_method(klass, slot)?;

        self.emulator.run(entry, klass, |registers| {
            registers.iter().find_map(|&value| {
                let plausible = value != 0
                    && value != klass
                    && value % 8 == 0
                    && value >= NARROW_LIMIT
                    && !self.in_class_space(value);
                if !plausible {
                    return None;
                }

                // A constant pool points back at its class.
                let head = self.memory.read(value, 0x60)?;
                (0..0x60)
                    .step_by(8)
                    .filter(|&holder| u64_at(&head, holder) == klass)
                    .find_map(|holder| self.pool_layout(value, as_offset(holder)))
            })
        })
    }

    /// Tag array and entries of a constant pool, when `address` is one.
    fn pool_layout(&self, address: u64, holder: u32) -> Option<Pool> {
        let head = self.memory.read(address, 0x100)?;

        for tags in (0..0x100).step_by(8) {
            let tag_array = u64_at(&head, tags);
            if tag_array == 0 || !tag_array.is_multiple_of(8) {
                continue;
            }
            let Some(length) = self.memory.u32(tag_array) else {
                continue;
            };
            if !(2..=0x10000).contains(&length) {
                continue;
            }
            let Some(body) = self.memory.read(tag_array + 4, length as usize) else {
                continue;
            };
            if body[0] != 0 || !body.iter().all(|tag| VALID_TAGS.contains(tag)) {
                continue;
            }

            // The protector permutes tag values: Utf8 is the tag whose entries are Symbols.
            for tag in most_frequent(&body[1..], 4) {
                let indexes: Vec<usize> = body
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| **value == tag)
                    .map(|(index, _)| index)
                    .take(16)
                    .collect();

                for symbols in (0x28..0x100usize).step_by(8) {
                    for symbol_header in [6, 8, 4] {
                        if self.symbols_are_text(address + symbols as u64, symbol_header, &indexes)
                        {
                            return Some(Pool {
                                address,
                                holder,
                                tags: as_offset(tags),
                                symbols: as_offset(symbols),
                                symbol_header,
                                utf8_tag: tag,
                            });
                        }
                    }
                }
            }
        }
        None
    }

    fn symbols_are_text(&self, entries: u64, header: u32, indexes: &[usize]) -> bool {
        indexes.iter().all(|&index| {
            let text = self
                .memory
                .u64(entries + 8 * index as u64)
                .map(|symbol| symbol & !1)
                .and_then(|symbol| self.symbol_text(symbol, header));
            text.is_some_and(|text| !text.chars().any(|c| u32::from(c) < 0x20))
        })
    }

    /// Text of a `Symbol`: u16 length at the start, UTF-8 bytes after the header.
    pub(super) fn symbol_text(&self, symbol: u64, header: u32) -> Option<String> {
        let length = self.memory.u16(symbol)?;
        let bytes = if length == 0 {
            Vec::new()
        } else {
            self.memory
                .read(symbol + u64::from(header), usize::from(length))?
        };
        String::from_utf8(bytes).ok()
    }

    /// The `Utf8` entry `index` of `pool`, or `None` when it is not one.
    pub(super) fn symbol(&self, pool: &Pool, index: u16) -> Option<String> {
        let tags = self.memory.u64(pool.address + u64::from(pool.tags))?;
        if index == 0 || u32::from(index) >= self.memory.u32(tags)? {
            return None;
        }
        if self.memory.u8(tags + 4 + u64::from(index))? != pool.utf8_tag {
            return None;
        }

        let symbol = self
            .memory
            .u64(pool.address + u64::from(pool.symbols) + 8 * u64::from(index))?
            & !1;
        let length = self.memory.u16(symbol)?;
        let bytes = self
            .memory
            .read(symbol + u64::from(pool.symbol_header), usize::from(length))?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// The first of `slots` whose method reaches the field array of `klass`.
    pub(super) fn field_array(&self, klass: u64, pool: &Pool, slots: &[u32]) -> Result<(u32, u64)> {
        slots
            .iter()
            .find_map(|&slot| {
                self.field_array_at(klass, pool, slot)
                    .map(|array| (slot, array))
            })
            .ok_or_else(|| Error::Layout("no Klass virtual method yields a field array".into()))
    }

    /// A field array: u32 length, then u16 words among which are names and
    /// types from the class's constant pool and offset words (low bits 01).
    fn field_array_at(&self, klass: u64, pool: &Pool, slot: u32) -> Option<u64> {
        let entry = self.virtual_method(klass, slot)?;

        self.emulator.run(entry, klass, |registers| {
            registers.iter().copied().find(|&value| {
                if value == 0 || value & 1 != 0 || value < 0x10000 || self.in_class_space(value) {
                    return false;
                }
                let Some(head) = self.memory.read(value, 4 + 2 * 12) else {
                    return false;
                };
                let length = u32_at(&head, 0);
                if !(6..=0x40000).contains(&length) {
                    return false;
                }

                let window: Vec<u16> = (0..length.min(10) as usize)
                    .map(|index| u16_at(&head, 4 + 2 * index))
                    .collect();
                let symbols: Vec<String> = window
                    .iter()
                    .filter(|&&word| word != 0)
                    .filter_map(|&word| self.symbol(pool, word))
                    .collect();

                let has_name = symbols
                    .iter()
                    .any(|s| names::is_identifier(s) && !names::is_field_type(s));
                let has_type = symbols.iter().any(|s| names::is_field_type(s));
                let has_offset = window.iter().any(|&word| word & 3 == 1 && word >> 2 >= 12);
                has_name && has_type && has_offset
            })
        })
    }

    /// Positions of `FieldInfo` members, found on `java.lang.Class`: the
    /// stride and positions for which `name` and `classLoader` read with their
    /// known flags and every record has a name, a type and an offset.
    pub(super) fn field_record(&self, array: u64, pool: &Pool) -> Result<FieldRecord> {
        let words = self.words(array)?;
        let length = words.len();

        for stride in 6..=12usize {
            for name_at in 0..stride {
                for signature_at in (0..stride).filter(|&at| at != name_at) {
                    // Java fields come first; VM-injected fields and generic signatures follow.
                    let mut records = Vec::new();
                    for start in (0..=length.saturating_sub(stride)).step_by(stride) {
                        let name = self.symbol(pool, words[start + name_at]);
                        let signature = self.symbol(pool, words[start + signature_at]);
                        match (name, signature) {
                            (Some(name), Some(signature))
                                if names::is_identifier(&name)
                                    && names::is_field_type(&signature) =>
                            {
                                records.push((start, name));
                            }
                            _ => break,
                        }
                    }
                    if records.len() < CLASS_FIELDS.len() || records.len() * stride > length {
                        continue;
                    }

                    let start_of: BTreeMap<&str, usize> = records
                        .iter()
                        .map(|(start, name)| (name.as_str(), *start))
                        .collect();
                    if !CLASS_FIELDS
                        .iter()
                        .all(|(name, _)| start_of.contains_key(name))
                    {
                        continue;
                    }

                    let flags: Vec<usize> = (0..stride)
                        .filter(|&at| {
                            CLASS_FIELDS.iter().all(|(name, flags)| {
                                words[start_of[name] + at] & 0xff == flags & 0xff
                            })
                        })
                        .collect();
                    let offsets: Vec<usize> = (0..stride)
                        .filter(|&at| {
                            records.iter().all(|(start, _)| {
                                words[start + at] & 3 == 1 && words[start + at] >> 2 >= 12
                            })
                        })
                        .collect();
                    let ([flags_at], [offset_at]) = (flags.as_slice(), offsets.as_slice()) else {
                        continue;
                    };

                    let rest: Vec<usize> = (0..stride)
                        .filter(|at| ![name_at, signature_at, *flags_at, *offset_at].contains(at))
                        .collect();
                    let initval = initval_position(&words, &records, &rest, *flags_at)?;

                    return Ok(FieldRecord {
                        stride: as_offset(stride),
                        flags: as_offset(*flags_at),
                        name: as_offset(name_at),
                        signature: as_offset(signature_at),
                        offset: as_offset(*offset_at),
                        initval: as_offset(initval),
                        offsets: records
                            .iter()
                            .map(|(start, name)| (name.clone(), words[start + offset_at]))
                            .collect(),
                    });
                }
            }
        }
        Err(Error::Layout(
            "FieldInfo layout of java.lang.Class not recognised".into(),
        ))
    }

    /// The u16 words of a field array.
    fn words(&self, array: u64) -> Result<Vec<u16>> {
        let unreadable = || Error::Layout(format!("field array at {array:#x} cannot be read"));
        let length = self.memory.u32(array).ok_or_else(unreadable)? as usize;
        let bytes = self
            .memory
            .read(array + 4, 2 * length)
            .ok_or_else(unreadable)?;
        Ok((0..length).map(|index| u16_at(&bytes, 2 * index)).collect())
    }

    /// Fields of any class: its pool and field array through the measured slots.
    fn fields_of(&self, klass: u64, fields: &Fields) -> Option<FieldMap> {
        let pool = self.constant_pool_at(klass, fields.slot_constant_pool)?;
        let array = self.field_array_at(klass, &pool, fields.slot_field_array)?;
        let words = self.words(array).ok()?;
        let record = fields.record;
        let stride = record.stride as usize;

        let mut out = FieldMap::new();
        for start in (0..=words.len().saturating_sub(stride)).step_by(stride) {
            let word = |at: u32| words[start + at as usize];
            let name = self.symbol(&pool, word(record.name));
            let signature = self.symbol(&pool, word(record.signature));
            match (name, signature) {
                (Some(name), Some(signature)) if names::is_field_type(&signature) => {
                    out.insert(
                        name,
                        (u32::from(word(record.offset) >> 2), word(record.flags)),
                    );
                }
                _ => break,
            }
        }
        Some(out)
    }

    /// `(descriptor, ConstantValue index)` of the fields of `klass` that have a constant value.
    pub(super) fn field_constants(
        &self,
        klass: u64,
        fields: &Fields,
    ) -> Option<Vec<(String, u16)>> {
        let pool = self.constant_pool_at(klass, fields.slot_constant_pool)?;
        let array = self.field_array_at(klass, &pool, fields.slot_field_array)?;
        let words = self.words(array).ok()?;
        let record = fields.record;
        let stride = record.stride as usize;

        let mut out = Vec::new();
        for start in (0..=words.len().saturating_sub(stride)).step_by(stride) {
            let word = |at: u32| words[start + at as usize];
            match self.symbol(&pool, word(record.signature)) {
                Some(signature) if names::is_field_type(&signature) => {
                    if word(record.initval) != 0 {
                        out.push((signature, word(record.initval)));
                    }
                }
                _ => break,
            }
        }
        Some(out)
    }

    /// The offset in `Klass` of the field count: the u16 equal to the number of
    /// fields on `java.lang.Class` and on a sample of other classes.
    pub(super) fn field_count(
        &self,
        raw: &Klasses,
        klasses: &BTreeSet<u64>,
        class_klass: u64,
        fields: &Fields,
    ) -> Result<u32> {
        let class_fields = fields.record.offsets.len();
        let mut alive: Vec<usize> = (0..super::KLASS_SCAN)
            .step_by(2)
            .filter(|&offset| usize::from(u16_at(&raw[&class_klass], offset)) == class_fields)
            .collect();

        // Instance classes only: a positive layout helper.
        let others = sample(klasses.iter().copied(), klasses.len(), 60)
            .into_iter()
            .filter(|klass| i32_at(&raw[klass], 8) > 0)
            .take(25);

        let mut checked = 0;
        for klass in others {
            if alive.is_empty() || (alive.len() == 1 && checked >= 4) {
                break;
            }
            let Some(found) = self.fields_of(klass, fields) else {
                continue;
            };
            checked += 1;
            alive.retain(|&offset| usize::from(u16_at(&raw[&klass], offset)) == found.len());
        }

        match alive.as_slice() {
            [offset] => Ok(as_offset(*offset)),
            _ => Err(Error::Layout(format!(
                "field count offset is ambiguous: {alive:x?}"
            ))),
        }
    }

    /// `java.lang.String` is the class of the cached names of mirrors; its
    /// `value` and `coder` fields give the offsets.
    pub(super) fn strings(
        &self,
        mirror_of: &BTreeMap<u64, u64>,
        mirror_name: u32,
        narrow_shift: u32,
        fields: &Fields,
    ) -> Result<Strings> {
        let mut votes = BTreeMap::new();
        for mirror in sample(mirror_of.values().copied(), mirror_of.len(), 300) {
            let Some(name) = self.memory.u32(mirror + u64::from(mirror_name)) else {
                continue;
            };
            let name = u64::from(name) << narrow_shift;
            if name == 0 {
                continue;
            }
            if let Some(class_word) = self.memory.u32(name + 8) {
                *votes
                    .entry(u64::from(class_word) << narrow_shift)
                    .or_insert(0) += 1;
            }
        }

        let (string_klass, _) = most_common(&votes)
            .ok_or_else(|| Error::Layout("no class mirror has a cached name".into()))?;
        if !mirror_of.contains_key(&string_klass) {
            return Err(Error::Layout(
                "class names are not java.lang.String objects".into(),
            ));
        }

        let string_fields = self.fields_of(string_klass, fields).unwrap_or_default();
        match (string_fields.get("value"), string_fields.get("coder")) {
            (Some(&(value, _)), Some(&(coder, _))) => Ok(Strings {
                value,
                coder,
                narrow_shift,
            }),
            _ => Err(Error::Layout(
                "java.lang.String value/coder fields not found".into(),
            )),
        }
    }

    /// Offset of the static field `java.lang.ClassLoader.scl` (the system class loader) in its mirror.
    pub(super) fn system_loader_field(
        &self,
        raw: &Klasses,
        mirror_of: &BTreeMap<u64, u64>,
        mirror_name: u32,
        strings: &Strings,
        fields: &Fields,
    ) -> Result<u32> {
        let loader = raw
            .iter()
            .filter(|(_, bytes)| i32_at(bytes, 8) > 0)
            .map(|(&klass, _)| klass)
            .find(|klass| {
                self.mirror_name(mirror_of[klass], mirror_name, strings)
                    .as_deref()
                    == Some("java.lang.ClassLoader")
            })
            .ok_or_else(|| {
                Error::Layout("java.lang.ClassLoader has no cached mirror name".into())
            })?;

        self.fields_of(loader, fields)
            .and_then(|found| found.get("scl").map(|&(offset, _)| offset))
            .ok_or_else(|| Error::Layout("java.lang.ClassLoader.scl was not found".into()))
    }

    /// Offset of `ClassLoader.loader_data`: the field of a loader object that
    /// holds the same `ClassLoaderData` as its classes.
    pub(super) fn loader_data_field(
        &self,
        raw: &Klasses,
        mirror_of: &BTreeMap<u64, u64>,
        mirror_class_loader: u32,
        klass_loader_data: u32,
        narrow_shift: u32,
    ) -> Result<u32> {
        let mut votes = BTreeMap::new();
        for (klass, mirror) in mirror_of.iter().step_by(50) {
            let Some(loader) = self.memory.u32(mirror + u64::from(mirror_class_loader)) else {
                continue;
            };
            let loader = u64::from(loader) << narrow_shift;
            if loader == 0 {
                continue;
            }
            let loader_data = u64_at(&raw[klass], klass_loader_data as usize);
            let Some(object) = self.memory.read(loader, 0x100) else {
                continue;
            };
            for offset in (8..0x100).step_by(8) {
                if u64_at(&object, offset) == loader_data {
                    *votes.entry(offset).or_insert(0) += 1;
                }
            }
        }

        most_common(&votes)
            .map(|(offset, _)| as_offset(offset))
            .ok_or_else(|| Error::Layout("ClassLoader.loader_data field not found".into()))
    }

    /// The cached Java name of a class mirror (`java.lang.Class.name`).
    fn mirror_name(&self, mirror: u64, mirror_name: u32, strings: &Strings) -> Option<String> {
        let string =
            u64::from(self.memory.u32(mirror + u64::from(mirror_name))?) << strings.narrow_shift;
        if string == 0 {
            return None;
        }
        let value =
            u64::from(self.memory.u32(string + u64::from(strings.value))?) << strings.narrow_shift;
        let coder = self.memory.u8(string + u64::from(strings.coder))?;
        let length = self.memory.u32(value + ARRAY_LENGTH)?;
        if coder > 1 || length > 0x1000 {
            return None;
        }
        let bytes = self.memory.read(value + ARRAY_BASE, length as usize)?;
        Some(names::java_string(&bytes, coder))
    }
}

/// The `count` most frequent bytes; ties in order of first appearance.
fn most_frequent(bytes: &[u8], count: usize) -> Vec<u8> {
    let mut seen: Vec<(u8, usize, usize)> = Vec::new();
    for (index, &byte) in bytes.iter().enumerate() {
        match seen.iter_mut().find(|(value, _, _)| *value == byte) {
            Some(entry) => entry.1 += 1,
            None => seen.push((byte, 1, index)),
        }
    }
    seen.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
    seen.into_iter()
        .take(count)
        .map(|(byte, _, _)| byte)
        .collect()
}

/// `ConstantValue` indexes are set only on `static final` fields (flags 0x18).
fn initval_position(
    words: &[u16],
    records: &[(usize, String)],
    positions: &[usize],
    flags_at: usize,
) -> Result<usize> {
    let found: Vec<usize> = positions
        .iter()
        .copied()
        .filter(|&at| {
            let values: Vec<(u16, u16)> = records
                .iter()
                .map(|(start, _)| (words[start + at], words[start + flags_at]))
                .collect();
            values.iter().any(|(value, _)| *value != 0)
                && values
                    .iter()
                    .all(|(value, flags)| *value == 0 || flags & 0x18 == 0x18)
        })
        .collect();

    match found.as_slice() {
        [at] => Ok(*at),
        _ => Err(Error::Layout(format!(
            "FieldInfo initial-value position is ambiguous: {found:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::most_frequent;

    #[test]
    fn most_frequent_keeps_first_appearance_on_ties() {
        assert_eq!(most_frequent(&[7, 3, 3, 7, 5, 9], 3), [7, 3, 5]);
    }
}
