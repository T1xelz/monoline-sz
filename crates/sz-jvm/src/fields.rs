//! Fields a class declares, read from its `FieldInfo` array.
//!
//! The constant pool and the field array are reached the way the layout was
//! measured: by emulating the measured vtable slots of the `Klass`.

use std::collections::HashSet;
use std::rc::Rc;

use crate::memory::{Memory, u16_at};
use crate::{Error, Jvm, Result};

/// `ACC_STATIC`.
const STATIC: u16 = 0x0008;

/// Offsets below this are inside the object header: no field lives there.
const FIRST_FIELD_OFFSET: u32 = 12;

/// Offsets at or past this need the high half of the offset word.
const HIGH_OFFSETS: i32 = 0x4000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// `Klass` of the class that declares the field.
    pub class: u64,
    pub name: String,
    pub descriptor: String,
    pub flags: u16,
    /// Bytes from the start of the object, or of the class mirror for static fields.
    pub offset: u32,
    /// Constant pool index of the `ConstantValue`, 0 when there is none.
    pub initval: u16,
}

impl Field {
    #[must_use]
    pub fn is_static(&self) -> bool {
        self.flags & STATIC != 0
    }
}

impl Jvm {
    /// Fields `klass` declares itself, in declaration order. Arrays have none.
    ///
    /// # Errors
    ///
    /// The constant pool or the field array cannot be reached, or the records
    /// do not hold together.
    pub fn declared_fields(&self, klass: u64) -> Result<Rc<[Field]>> {
        if let Some(fields) = self.fields.borrow().get(&klass) {
            return Ok(Rc::clone(fields));
        }

        let fields: Rc<[Field]> = self.read_fields(klass)?.into();
        self.fields.borrow_mut().insert(klass, Rc::clone(&fields));
        Ok(fields)
    }

    fn read_fields(&self, klass: u64) -> Result<Vec<Field>> {
        let layout = &self.layout;
        let memory = Memory::new(&self.process);
        let unreadable = || Error::Classes(format!("Klass at {klass:#x} cannot be read"));

        let layout_helper = memory.u32(klass + 8).ok_or_else(unreadable)?.cast_signed();
        let count = memory
            .u16(klass + u64::from(layout.klass_field_count))
            .ok_or_else(unreadable)?;
        if layout_helper < 0 || count == 0 {
            return Ok(Vec::new());
        }

        let pool = self.constant_pool(klass)?;
        let array = self.field_array(klass, pool, count)?;

        let stride = layout.field_stride as usize;
        let bytes = memory
            .read(array + 4, 2 * stride * usize::from(count))
            .ok_or_else(unreadable)?;
        let rows: Vec<Vec<u16>> = bytes
            .chunks_exact(2 * stride)
            .map(|row| (0..stride).map(|at| u16_at(row, 2 * at)).collect())
            .collect();

        let high = self.offset_high_word(klass, layout_helper, &rows)?;
        rows.iter()
            .map(|row| {
                let packed = packed_offset(row, layout.field_offset, high);
                if packed & 3 != 1 || packed >> 2 < FIRST_FIELD_OFFSET {
                    return Err(Error::Classes(format!(
                        "unsupported field offset {packed:#x} in Klass at {klass:#x}"
                    )));
                }
                Ok(Field {
                    class: klass,
                    name: self.pool_symbol(&memory, pool, row[layout.field_name as usize])?,
                    descriptor: self.pool_symbol(
                        &memory,
                        pool,
                        row[layout.field_signature as usize],
                    )?,
                    flags: row[layout.field_flags as usize],
                    offset: packed >> 2,
                    initval: row[layout.field_initval as usize],
                })
            })
            .collect()
    }

    /// The constant pool of `klass`: what the measured slot yields that points back at it.
    pub(crate) fn constant_pool(&self, klass: u64) -> Result<u64> {
        if let Some(&pool) = self.pools.borrow().get(&klass) {
            return Ok(pool);
        }
        let holder = u64::from(self.layout.cp_holder);
        let pool = self
            .emulate(
                klass,
                self.layout.slot_constant_pool,
                |memory, registers| {
                    registers.iter().copied().find(|&value| {
                        value >= 1 << 35
                            && value.is_multiple_of(8)
                            && value != klass
                            && memory.u64(value + holder) == Some(klass)
                    })
                },
            )
            .ok_or_else(|| Error::Classes(format!("no constant pool for Klass at {klass:#x}")))?;
        self.pools.borrow_mut().insert(klass, pool);
        Ok(pool)
    }

    /// The field array of `klass`: long enough for `count` records, and its first
    /// record has a name and a type from the pool and a packed offset.
    fn field_array(&self, klass: u64, pool: u64, count: u16) -> Result<u64> {
        let layout = &self.layout;
        let stride = layout.field_stride as usize;

        self.emulate(klass, layout.slot_field_array, |memory, registers| {
            registers.iter().copied().find(|&value| {
                if value == 0 || value & 1 != 0 || value < 0x10000 {
                    return false;
                }
                let (Some(length), Some(row)) =
                    (memory.u32(value), memory.read(value + 4, 2 * stride))
                else {
                    return false;
                };
                let word = |at: u32| u16_at(&row, 2 * at as usize);
                let packed = word(layout.field_offset);

                (u32::from(count) * layout.field_stride..=0x40000).contains(&length)
                    && packed & 3 == 1
                    && packed >> 2 >= 12
                    && self.is_symbol(memory, pool, word(layout.field_name))
                    && self.is_symbol(memory, pool, word(layout.field_signature))
            })
        })
        .ok_or_else(|| Error::Classes(format!("no field array for Klass at {klass:#x}")))
    }

    /// The record word with the high half of field offsets, or `None` when this class does not need it.
    ///
    /// `HotSpot` packs an offset as `(offset << 2) | 1` into a low and a high u16,
    /// and the protector moved the high one. Only offsets of 16 KiB or more use
    /// it, so it is measured on the first such class: the one spare word that
    /// keeps every offset unique and instance fields inside the object.
    fn offset_high_word(
        &self,
        klass: u64,
        instance_size: i32,
        rows: &[Vec<u16>],
    ) -> Result<Option<u32>> {
        let layout = &self.layout;
        let consistent = |high: Option<u32>| {
            let mut statics = HashSet::new();
            let mut instance = HashSet::new();
            rows.iter().all(|row| {
                let offset = packed_offset(row, layout.field_offset, high) >> 2;
                if row[layout.field_flags as usize] & STATIC != 0 {
                    statics.insert(offset)
                } else {
                    instance.insert(offset)
                        && offset >= FIRST_FIELD_OFFSET
                        && i64::from(offset) < i64::from(instance_size)
                }
            })
        };

        // shortcut: statics alone past 16 KiB are caught only when they collide;
        // measure the high word in the layout once such a class turns up.
        if instance_size <= HIGH_OFFSETS && consistent(None) {
            return Ok(None);
        }

        let high = if let Some(high) = self.field_offset_high.get() {
            high
        } else {
            let taken = [
                layout.field_flags,
                layout.field_name,
                layout.field_signature,
                layout.field_offset,
                layout.field_initval,
            ];
            let fits: Vec<u32> = (0..layout.field_stride)
                .filter(|word| !taken.contains(word) && consistent(Some(*word)))
                .collect();
            let [high] = fits.as_slice() else {
                return Err(Error::Classes(format!(
                    "cannot find the high field-offset word on Klass at {klass:#x}: candidates {fits:?}"
                )));
            };
            self.field_offset_high.set(Some(*high));
            *high
        };

        if !consistent(Some(high)) {
            return Err(Error::Classes(format!(
                "field offsets of Klass at {klass:#x} disagree with the high offset word"
            )));
        }
        Ok(Some(high))
    }

    fn is_symbol(&self, memory: &Memory, pool: u64, index: u16) -> bool {
        let Some(tags) = memory.u64(pool + u64::from(self.layout.cp_tags)) else {
            return false;
        };
        index != 0
            && memory
                .u32(tags)
                .is_some_and(|length| u32::from(index) < length)
            && memory.u8(tags + 4 + u64::from(index)) == Some(self.layout.cp_utf8_tag)
    }

    /// Text of the `Utf8` entry `index` of the constant pool at `pool`.
    pub(crate) fn pool_symbol(&self, memory: &Memory, pool: u64, index: u16) -> Result<String> {
        let invalid = || Error::Classes(format!("invalid constant pool symbol index {index}"));
        if !self.is_symbol(memory, pool, index) {
            return Err(invalid());
        }

        let slot = memory
            .u64(pool + u64::from(self.layout.cp_symbols) + 8 * u64::from(index))
            .ok_or_else(invalid)?;
        let bytes = self.symbol_bytes(memory, slot).ok_or_else(invalid)?;
        String::from_utf8(bytes).map_err(|_| invalid())
    }

    /// Text of the `Symbol` a constant pool slot points at (its low bit may be set).
    pub(crate) fn symbol_bytes(&self, memory: &Memory, slot: u64) -> Option<Vec<u8>> {
        let symbol = slot & !1;
        let length = memory.u16(symbol)?;
        memory.read(
            symbol + u64::from(self.layout.symbol_header),
            usize::from(length),
        )
    }
}

fn packed_offset(row: &[u16], low: u32, high: Option<u32>) -> u32 {
    let high = high.map_or(0, |high| u32::from(row[high as usize]) << 16);
    u32::from(row[low as usize]) | high
}
