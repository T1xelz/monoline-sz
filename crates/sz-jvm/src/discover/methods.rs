//! Members of `Method` and `ConstMethod`, and where a `Klass` keeps its methods.
//!
//! - The method array is an `Array<Method*>` that a `Klass` virtual method passes
//!   through a register. Every `Method` shares one C++ vtable in `.rdata` and
//!   reaches the class's constant pool through `Method → ConstMethod → ConstantPool`.
//! - The protector reads the name and descriptor of a method through decoder
//!   functions that take the `Method*` ([`super::decoders`]).
//! - Flags and the parameter size are the one pair that agrees with the descriptors.
//! - Entry points are code addresses, told apart by how many values they take.

use std::collections::{BTreeSet, HashSet};

use super::const_method::{ConstMethod, Known};
use super::decoders::Decoders;
use super::klass::as_offset;
use super::pool::Pool;
use super::{Discovery, KLASS_SCAN, Klasses, VTABLE_SLOTS, sample};
use crate::memory::{i32_at, u16_at, u64_at};
use crate::{Error, Result, names};

/// Bytes at the start of a `Method` searched for its members.
const METHOD_SCAN: usize = 0x80;

/// Bytes of a `Method` read: the native function comes after all other members.
const METHOD_READ: usize = 0x100;

/// Bytes at the start of a `ConstMethod` searched for the constant pool and the parameter size.
const CONST_METHOD_SCAN: usize = 0x80;
const PARAMETER_SCAN: usize = 0x48;

/// The method-array slot on the first analysed build: tried first, never trusted.
const METHOD_SLOT_HINT: u32 = 21;

/// Classes whose methods are sampled for the entry points.
const SAMPLE_CLASSES: usize = 60;

/// Linked methods needed to tell the entry points apart.
const LINKED_METHODS: usize = 50;

/// One interpreter entry per kind of method: i2i takes at most this many values.
const I2I_VALUES: usize = 64;

/// A compiled method's entry is this close past the start of its `nmethod`.
const NMETHOD_SPAN: u64 = 0x10000;

/// Method access flags the class-file format defines (`JVM_RECOGNIZED_METHOD_MODIFIERS`).
const METHOD_MODIFIERS: u16 = 0x1dff;
const STATIC: u16 = 0x0008;
const NATIVE: u16 = 0x0100;

/// Where a `Klass` keeps its methods and the members of `Method` and `ConstMethod`.
pub(super) struct Methods {
    pub slot_method_array: u32,
    pub klass_method_count: u32,
    pub method_const_method: u32,
    pub const_method_constants: u32,
    pub const_method_size_of_parameters: u32,
    pub method_flags: u32,
    /// Decoders of the name and the descriptor index: offsets from the start of `jvm.dll`.
    pub method_name_decoder: u32,
    pub method_signature_decoder: u32,
    pub method_i2i_entry: u32,
    pub method_from_interpreted_entry: u32,
    pub method_from_compiled_entry: u32,
    pub method_code: u32,
    pub method_native_function: u32,
    pub const_method: ConstMethod,
}

/// A method array and the offsets by which its methods reach the constant pool.
#[derive(Clone, Copy)]
struct MethodArray {
    address: u64,
    const_method: u32,
    constants: u32,
}

struct Entries {
    i2i: u32,
    from_interpreted: u32,
    from_compiled: u32,
    code: u32,
    native_function: u32,
}

impl Discovery<'_> {
    /// Measure everything about methods on `java.lang.Class` and a sample of other classes.
    pub(super) fn methods(
        &self,
        raw: &Klasses,
        klasses: &BTreeSet<u64>,
        class_klass: u64,
        class_pool: &Pool,
        slot_constant_pool: u32,
    ) -> Result<Methods> {
        let order = std::iter::once(METHOD_SLOT_HINT)
            .chain((0..VTABLE_SLOTS).filter(|&slot| slot != METHOD_SLOT_HINT));
        let (slot, array) = order
            .into_iter()
            .find_map(|slot| {
                self.method_array_at(class_klass, slot, class_pool.address, None)
                    .map(|array| (slot, array))
            })
            .ok_or_else(|| Error::Layout("no Klass virtual method yields a method array".into()))?;
        let class_methods = self.methods_of(array.address)?;

        let decoders = self.decoders(class_pool, &class_methods)?;
        let (method_flags, size_of_parameters) =
            self.flags_and_parameters(&class_methods, array.const_method, &decoders)?;

        // Methods of other instance classes for the entry points.
        let others = Self::instance_classes(raw, klasses, class_klass, SAMPLE_CLASSES);
        let mut sampled = class_methods.clone();
        for klass in others {
            if let Some(other) = self.method_array_of(klass, slot, slot_constant_pool, array) {
                sampled.extend(self.methods_of(other.address)?);
            }
        }
        let entries = self.entries(&sampled, array.const_method, method_flags)?;
        let const_method = self.const_method(
            &sampled,
            &Known {
                const_method: array.const_method,
                constants: array.constants,
                method_flags,
                size_of_parameters,
                name_decoder: decoders.name,
            },
        )?;

        let klass_method_count = self.method_count(
            raw,
            klasses,
            class_klass,
            class_methods.len(),
            (slot, slot_constant_pool, array),
        )?;

        let rva = |address: u64| {
            u32::try_from(address - self.code.start).expect("inside jvm.dll, whose size is a u32")
        };
        Ok(Methods {
            slot_method_array: slot,
            klass_method_count,
            method_const_method: array.const_method,
            const_method_constants: array.constants,
            const_method_size_of_parameters: size_of_parameters,
            method_flags,
            method_name_decoder: rva(decoders.name),
            method_signature_decoder: rva(decoders.signature),
            method_i2i_entry: entries.i2i,
            method_from_interpreted_entry: entries.from_interpreted,
            method_from_compiled_entry: entries.from_compiled,
            method_code: entries.code,
            method_native_function: entries.native_function,
            const_method,
        })
    }

    /// The method array vtable `slot` of `klass` passes through a register.
    /// With `known` offsets only they are checked; without, they are searched.
    fn method_array_at(
        &self,
        klass: u64,
        slot: u32,
        pool: u64,
        known: Option<MethodArray>,
    ) -> Option<MethodArray> {
        let entry = self.virtual_method(klass, slot)?;
        self.emulator.run(entry, klass, |registers| {
            registers
                .iter()
                .find_map(|&value| self.method_array(value, pool, known))
        })
    }

    /// [`method_array_at`](Self::method_array_at) of another class, with the measured offsets.
    fn method_array_of(
        &self,
        klass: u64,
        slot: u32,
        slot_constant_pool: u32,
        known: MethodArray,
    ) -> Option<MethodArray> {
        let pool = self.constant_pool_at(klass, slot_constant_pool)?;
        self.method_array_at(klass, slot, pool.address, Some(known))
    }

    /// `address` as an `Array<Method*>` of the class of `pool`: u32 length,
    /// padding, then methods that share one vtable and reach `pool`.
    fn method_array(
        &self,
        address: u64,
        pool: u64,
        known: Option<MethodArray>,
    ) -> Option<MethodArray> {
        if address < 0x10000 || !address.is_multiple_of(8) {
            return None;
        }
        let length = self
            .memory
            .u32(address)
            .filter(|length| (1..=0xffff).contains(length))?;
        let probe = length.min(64) as usize;
        let bytes = self.memory.read(address + 8, 8 * probe)?;
        let methods: Vec<u64> = (0..probe).map(|index| u64_at(&bytes, 8 * index)).collect();

        let mut vtables = HashSet::new();
        for &method in &methods {
            if method == 0
                || !method.is_multiple_of(8)
                || self.memory.read(method, METHOD_SCAN).is_none()
            {
                return None;
            }
            vtables.insert(self.memory.u64(method)?);
        }
        let [vtable] = *vtables.iter().copied().collect::<Vec<_>>() else {
            return None;
        };
        if !self.vtables.contains(&vtable) {
            return None;
        }

        let reaches = |const_method: u32, constants: u32| {
            methods.iter().all(|&method| {
                self.memory
                    .u64(method + u64::from(const_method))
                    .filter(|address| *address != 0 && address.is_multiple_of(8))
                    .and_then(|address| self.memory.u64(address + u64::from(constants)))
                    == Some(pool)
            })
        };
        let array = |const_method, constants| MethodArray {
            address,
            const_method,
            constants,
        };

        if let Some(known) = known {
            return reaches(known.const_method, known.constants)
                .then(|| array(known.const_method, known.constants));
        }
        (8..METHOD_SCAN).step_by(8).find_map(|const_method| {
            (8..CONST_METHOD_SCAN).step_by(8).find_map(|constants| {
                let (const_method, constants) = (as_offset(const_method), as_offset(constants));
                reaches(const_method, constants).then(|| array(const_method, constants))
            })
        })
    }

    fn methods_of(&self, array: u64) -> Result<Vec<u64>> {
        let unreadable = || Error::Layout(format!("method array at {array:#x} cannot be read"));
        let length = self.memory.u32(array).ok_or_else(unreadable)? as usize;
        let bytes = self
            .memory
            .read(array + 8, 8 * length)
            .ok_or_else(unreadable)?;
        Ok((0..length).map(|index| u64_at(&bytes, 8 * index)).collect())
    }

    /// `(Method flags, ConstMethod size of parameters)`: the one pair for which
    /// every method's parameter slots plus its receiver equal the stored size,
    /// `<clinit>` is static, `<init>` is not, and no flag is outside the modifiers.
    fn flags_and_parameters(
        &self,
        methods: &[u64],
        const_method: u32,
        decoders: &Decoders,
    ) -> Result<(u32, u32)> {
        let unreadable = || Error::Layout("methods of java.lang.Class cannot be read".into());
        let mut rows = Vec::new();
        for (index, &method) in methods.iter().enumerate() {
            let bytes = self
                .memory
                .read(method, METHOD_SCAN)
                .ok_or_else(unreadable)?;
            let address = self
                .memory
                .u64(method + u64::from(const_method))
                .ok_or_else(unreadable)?;
            let constants = self
                .memory
                .read(address, PARAMETER_SCAN)
                .ok_or_else(unreadable)?;
            let slots =
                names::parameter_slots(&decoders.signatures[index]).ok_or_else(unreadable)?;
            rows.push((bytes, constants, decoders.names[index].as_str(), slots));
        }

        let mut pairs = Vec::new();
        for flags in (8..METHOD_SCAN).step_by(2) {
            let flags_fit = rows.iter().all(|(bytes, _, name, _)| {
                let value = u16_at(bytes, flags);
                value & !METHOD_MODIFIERS == 0
                    && (*name != "<clinit>" || value & STATIC != 0)
                    && (*name != "<init>" || value & STATIC == 0)
            });
            if !flags_fit {
                continue;
            }
            for size in (0..PARAMETER_SCAN).step_by(2) {
                let fits = rows.iter().all(|(bytes, constants, _, slots)| {
                    let receiver = u32::from(u16_at(bytes, flags) & STATIC == 0);
                    u32::from(u16_at(constants, size)) == slots + receiver
                });
                if fits {
                    pairs.push((as_offset(flags), as_offset(size)));
                }
            }
        }

        match pairs.as_slice() {
            [pair] => Ok(*pair),
            _ => Err(Error::Layout(format!(
                "method flags / parameter size offsets are ambiguous: {pairs:x?}"
            ))),
        }
    }

    /// Entry points, measured on linked methods (methods of classes that are
    /// loaded but not linked have none yet):
    /// - i2i: one interpreter entry per kind of method, so the fewest values;
    /// - from-interpreted: equal to i2i for most methods (all not compiled);
    /// - from-compiled: never equal to i2i (an adapter or compiled code);
    /// - `nmethod`: zero or just before the from-compiled entry of compiled methods;
    /// - native function: code past all other members, on every native method.
    fn entries(&self, sampled: &[u64], const_method: u32, flags: u32) -> Result<Entries> {
        let rows: Vec<Vec<u8>> = sampled
            .iter()
            .filter_map(|&method| self.memory.read(method, METHOD_READ))
            .filter(|bytes| {
                (8..METHOD_SCAN)
                    .step_by(8)
                    .filter(|&offset| self.executable(u64_at(bytes, offset)))
                    .count()
                    >= 3
            })
            .collect();
        if rows.len() < LINKED_METHODS {
            return Err(Error::Layout(format!(
                "too few linked methods to measure entry points: {}",
                rows.len()
            )));
        }

        let flags_word = (flags & !7) as usize;
        let code_words: Vec<(usize, usize)> = (8..METHOD_SCAN)
            .step_by(8)
            .filter(|&offset| offset != const_method as usize && offset != flags_word)
            .filter(|&offset| rows.iter().all(|row| self.executable(u64_at(row, offset))))
            .map(|offset| {
                let values: HashSet<u64> = rows.iter().map(|row| u64_at(row, offset)).collect();
                (offset, values.len())
            })
            .collect();

        let &(i2i, i2i_values) = code_words
            .iter()
            .min_by_key(|(offset, values)| (*values, *offset))
            .filter(|_| code_words.len() >= 3)
            .ok_or_else(|| Error::Layout("Method entry points not found".into()))?;
        if i2i_values > I2I_VALUES {
            return Err(Error::Layout(format!(
                "Method i2i entry is ambiguous: {i2i_values} values"
            )));
        }

        let mut interpreted = Vec::new();
        let mut compiled = Vec::new();
        for &(offset, _) in &code_words {
            if offset == i2i {
                continue;
            }
            let same = rows
                .iter()
                .filter(|row| u64_at(row, offset) == u64_at(row, i2i))
                .count();
            if same * 2 >= rows.len() {
                interpreted.push(offset);
            } else if same == 0 {
                compiled.push(offset);
            }
        }
        let ([from_interpreted], [from_compiled]) = (interpreted.as_slice(), compiled.as_slice())
        else {
            return Err(Error::Layout(format!(
                "Method entries are ambiguous: from_interpreted {interpreted:x?}, from_compiled {compiled:x?}"
            )));
        };
        let (from_interpreted, from_compiled) = (*from_interpreted, *from_compiled);

        let taken = [
            const_method as usize,
            flags_word,
            i2i,
            from_interpreted,
            from_compiled,
        ];
        let code = Self::nmethod(&rows, &taken, (i2i, from_interpreted, from_compiled))?;
        let native_function = self.native_function(
            &rows,
            flags,
            taken.into_iter().chain([code]).max().unwrap_or(0),
        )?;

        Ok(Entries {
            i2i: as_offset(i2i),
            from_interpreted: as_offset(from_interpreted),
            from_compiled: as_offset(from_compiled),
            code: as_offset(code),
            native_function: as_offset(native_function),
        })
    }

    /// The `nmethod` word: zero, or just before the from-compiled entry of compiled methods.
    fn nmethod(
        rows: &[Vec<u8>],
        taken: &[usize],
        (i2i, from_interpreted, from_compiled): (usize, usize, usize),
    ) -> Result<usize> {
        let code: Vec<usize> = (8..METHOD_SCAN)
            .step_by(8)
            .filter(|offset| !taken.contains(offset))
            .filter(|&offset| {
                let compiled: Vec<&Vec<u8>> =
                    rows.iter().filter(|row| u64_at(row, offset) != 0).collect();
                !compiled.is_empty()
                    && compiled.iter().all(|row| {
                        let (start, entry) = (u64_at(row, offset), u64_at(row, from_compiled));
                        start < entry
                            && entry - start < NMETHOD_SPAN
                            && u64_at(row, from_interpreted) != u64_at(row, i2i)
                    })
            })
            .collect();
        match code.as_slice() {
            [code] => Ok(*code),
            _ => Err(Error::Layout(format!(
                "Method nmethod offset is ambiguous (no compiled method sampled?): {code:x?}"
            ))),
        }
    }

    /// The native function: code past all other members (`last`) on every native method.
    fn native_function(&self, rows: &[Vec<u8>], flags: u32, last: usize) -> Result<usize> {
        let natives: Vec<&Vec<u8>> = rows
            .iter()
            .filter(|row| u16_at(row, flags as usize) & NATIVE != 0)
            .collect();
        if natives.is_empty() {
            return Err(Error::Layout("no native method sampled".into()));
        }
        (last + 8..METHOD_READ)
            .step_by(8)
            .find(|&offset| {
                natives
                    .iter()
                    .all(|row| self.executable(u64_at(row, offset)))
            })
            .ok_or_else(|| Error::Layout("Method native function offset not found".into()))
    }

    /// The offset in `Klass` of the method count: the u16 equal to the length of
    /// the method array on `java.lang.Class` and on a sample of other classes.
    fn method_count(
        &self,
        raw: &Klasses,
        klasses: &BTreeSet<u64>,
        class_klass: u64,
        class_methods: usize,
        (slot, slot_constant_pool, known): (u32, u32, MethodArray),
    ) -> Result<u32> {
        let mut alive: Vec<usize> = (0..KLASS_SCAN)
            .step_by(2)
            .filter(|&offset| usize::from(u16_at(&raw[&class_klass], offset)) == class_methods)
            .collect();

        let mut checked = 0;
        for klass in Self::instance_classes(raw, klasses, class_klass, 60) {
            if alive.is_empty() || checked >= 25 || (alive.len() == 1 && checked >= 4) {
                break;
            }
            let Some(array) = self.method_array_of(klass, slot, slot_constant_pool, known) else {
                continue;
            };
            let Some(length) = self.memory.u32(array.address) else {
                continue;
            };
            checked += 1;
            alive.retain(|&offset| u32::from(u16_at(&raw[&klass], offset)) == length);
        }

        match alive.as_slice() {
            [offset] => Ok(as_offset(*offset)),
            _ => Err(Error::Layout(format!(
                "method count offset is ambiguous: {alive:x?}"
            ))),
        }
    }

    /// A sample of about `wanted` classes other than `skip` that have instances (layout helper > 0).
    pub(super) fn instance_classes(
        raw: &Klasses,
        klasses: &BTreeSet<u64>,
        skip: u64,
        wanted: usize,
    ) -> Vec<u64> {
        sample(klasses.iter().copied(), klasses.len(), wanted)
            .into_iter()
            .filter(|&klass| klass != skip && i32_at(&raw[&klass], 8) > 0)
            .collect()
    }

    /// Code that can run: committed executable memory of the game.
    fn executable(&self, address: u64) -> bool {
        (0x10000..1 << 47).contains(&address)
            && self
                .memory
                .process()
                .region_at(address)
                .is_some_and(|region| region.is_executable())
    }
}
