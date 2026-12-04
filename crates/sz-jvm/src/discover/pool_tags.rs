//! Tag values of a live constant pool: the protector renumbered them.
//!
//! Each kind of entry is recognised by what its slot holds, on the pools of a
//! sample of classes:
//!
//! - long and double take two slots (the next tag is 0), the rest one;
//! - resolved class: a `Klass*`; unresolved class and string: a `Symbol*`, and
//!   only classes are the owners of member references;
//! - name-and-type: two indexes of `Utf8` entries, a name and a descriptor;
//! - field, method and interface method references: an owner class and a
//!   name-and-type, with a field or a method descriptor; interface methods
//!   belong to interfaces;
//! - integer, float, long and double: the `ConstantValue` of fields typed `I`,
//!   `F`, `J` and `D`, or the one tag of its width left.
//!
//! A few pools do not fit (entries caught mid-resolution, odd pools), so a tag
//! is of a kind when most of its entries are.

use std::collections::{BTreeMap, BTreeSet};

use super::Discovery;
use super::pool::{Fields, Pool};
use crate::memory::u64_at;
use crate::{Error, Result, names};

/// Classes whose pools are sampled.
const SAMPLE_CLASSES: usize = 600;

/// Percent of the entries of a tag that must be of a kind.
const MOSTLY_PERCENT: usize = 95;

/// `ACC_INTERFACE`.
const INTERFACE: u16 = 0x0200;

/// Live tag values of each kind of constant pool entry.
pub(super) struct Tags {
    pub class: u8,
    pub unresolved_class: u8,
    pub string: u8,
    pub integer: u8,
    pub float: u8,
    pub long: u8,
    pub double: u8,
    pub field: u8,
    pub method: u8,
    pub interface_method: u8,
    pub name_and_type: u8,
}

/// What the measurement needs to know about the rest of the layout.
pub(super) struct Inputs<'i> {
    pub instances: &'i [u64],
    pub pool: &'i Pool,
    pub fields: &'i Fields<'i>,
    pub slot_constant_pool: u32,
    pub klass_access_flags: u32,
    pub klass_field_count: u32,
}

/// One sampled pool: tags and slots by index, and the constants of the class's fields.
pub(super) struct Sampled {
    pub address: u64,
    pub tags: Vec<u8>,
    pub slots: Vec<u64>,
    constants: Vec<(String, u16)>,
}

impl Sampled {
    /// Entries `(index, slot)` with `tag`.
    pub fn entries(&self, tag: u8) -> impl Iterator<Item = (usize, u64)> + '_ {
        (1..self.tags.len())
            .filter(move |&index| self.tags[index] == tag)
            .map(|index| (index, self.slots[index]))
    }

    /// The two u16 indexes a pair entry holds, when both are inside the pool.
    fn pair(&self, slot: u64) -> Option<(usize, usize)> {
        let inside = |index: u64| {
            usize::try_from(index)
                .ok()
                .filter(|&index| (1..self.tags.len()).contains(&index))
        };
        Some((inside(slot & 0xffff)?, inside(slot >> 16)?))
    }
}

/// The sampled pools and what the measurement has found so far.
struct Sample<'s, 'd> {
    discovery: &'s Discovery<'d>,
    inputs: &'s Inputs<'s>,
    pools: &'s [Sampled],
    wide: Vec<u8>,
    narrow: Vec<u8>,
}

type Test<'t> = dyn Fn(&Sampled, usize, u64) -> bool + 't;

impl Discovery<'_> {
    /// The pools of a sample of classes.
    pub(super) fn sample_pools(&self, inputs: &Inputs) -> Vec<Sampled> {
        super::sample(
            inputs.instances.iter().copied(),
            inputs.instances.len(),
            SAMPLE_CLASSES,
        )
        .into_iter()
        .filter_map(|klass| self.sampled_pool(klass, inputs))
        .collect()
    }

    pub(super) fn pool_tags(&self, pools: &[Sampled], inputs: &Inputs) -> Result<Tags> {
        let mut sample = Sample {
            discovery: self,
            inputs,
            pools,
            wide: Vec::new(),
            narrow: Vec::new(),
        };

        let utf8 = inputs.pool.utf8_tag;
        let seen: BTreeSet<u8> = sample
            .pools
            .iter()
            .flat_map(|pool| pool.tags.iter().copied())
            .filter(|&tag| tag != 0 && tag != utf8)
            .collect();
        (sample.wide, sample.narrow) = seen.into_iter().partition(|&tag| {
            sample.mostly(tag, &|pool, index, _| pool.tags.get(index + 1) == Some(&0))
        });

        let (class, symbols) = sample.classes()?;
        let name_and_type = sample.name_and_type()?;
        let references = sample.references(class, &symbols, name_and_type);
        let (unresolved_class, string) = sample.class_names(&references, &symbols)?;
        let (field, method, interface_method) = sample.members(&references, class)?;
        let named = [
            class,
            unresolved_class,
            string,
            name_and_type,
            field,
            method,
            interface_method,
        ];
        let [integer, float, long, double] = sample.numbers(&named)?;

        Ok(Tags {
            class,
            unresolved_class,
            string,
            integer,
            float,
            long,
            double,
            field,
            method,
            interface_method,
            name_and_type,
        })
    }

    fn sampled_pool(&self, klass: u64, inputs: &Inputs) -> Option<Sampled> {
        let pool = self.constant_pool_at(klass, inputs.slot_constant_pool)?;
        let tag_array = self.memory.u64(pool.address + u64::from(pool.tags))?;
        let length = self.memory.u32(tag_array)? as usize;
        let tags = self.memory.read(tag_array + 4, length)?;
        let bytes = self
            .memory
            .read(pool.address + u64::from(pool.symbols), 8 * length)?;
        Some(Sampled {
            address: pool.address,
            tags,
            slots: (0..length).map(|index| u64_at(&bytes, 8 * index)).collect(),
            constants: self.constants_of(klass, inputs),
        })
    }

    /// Constant values of the fields of `klass`; none when it has no fields
    /// (then the field array cannot be found, and looking for it is slow).
    fn constants_of(&self, klass: u64, inputs: &Inputs) -> Vec<(String, u16)> {
        let count = self.memory.u16(klass + u64::from(inputs.klass_field_count));
        if count.unwrap_or(0) == 0 {
            return Vec::new();
        }
        self.field_constants(klass, inputs.fields)
            .unwrap_or_default()
    }

    /// `slot` points at a `Symbol` (the low bit may be set).
    fn is_symbol(&self, slot: u64, pool: &Pool) -> bool {
        (0x10000..1 << 47).contains(&slot)
            && !self.in_class_space(slot)
            && self.text(slot, pool).is_some()
    }

    fn text(&self, slot: u64, pool: &Pool) -> Option<String> {
        self.symbol_text(slot & !1, pool.symbol_header)
    }
}

impl Sample<'_, '_> {
    /// Most entries with `tag` pass `test`.
    fn mostly(&self, tag: u8, test: &Test) -> bool {
        let (mut passed, mut total) = (0, 0);
        for pool in self.pools {
            for (index, slot) in pool.entries(tag) {
                total += 1;
                passed += usize::from(test(pool, index, slot));
            }
        }
        total > 0 && passed * 100 >= total * MOSTLY_PERCENT
    }

    /// One-slot tags other than `except` whose entries mostly pass `test`.
    fn narrow_where(&self, except: &[u8], test: &Test) -> Vec<u8> {
        self.narrow
            .iter()
            .copied()
            .filter(|tag| !except.contains(tag) && self.mostly(*tag, test))
            .collect()
    }

    fn text(&self, slot: u64) -> Option<String> {
        self.discovery.text(slot, self.inputs.pool)
    }

    /// The resolved class tag, and the tags of `Symbol*` slots.
    fn classes(&self) -> Result<(u8, Vec<u8>)> {
        let class = only(
            "resolved class",
            &self.narrow_where(&[], &|_, _, slot| self.discovery.in_class_space(slot)),
        )?;
        let symbols = self.narrow_where(&[class], &|_, _, slot| {
            self.discovery.is_symbol(slot, self.inputs.pool)
        });
        Ok((class, symbols))
    }

    fn name_and_type(&self) -> Result<u8> {
        let utf8 = self.inputs.pool.utf8_tag;
        only(
            "name-and-type",
            &self.narrow_where(&[], &|pool, _, slot| {
                pool.pair(slot).is_some_and(|(name, descriptor)| {
                    pool.tags[name] == utf8
                        && pool.tags[descriptor] == utf8
                        && self.text(pool.slots[descriptor]).is_some_and(|text| {
                            names::is_field_type(&text) || names::parameter_slots(&text).is_some()
                        })
                })
            }),
        )
    }

    /// Tags of member references: an owner class and a name-and-type.
    fn references(&self, class: u8, symbols: &[u8], name_and_type: u8) -> Vec<u8> {
        self.narrow_where(&[name_and_type], &|pool, _, slot| {
            pool.pair(slot).is_some_and(|(owner, nat)| {
                let owner = pool.tags[owner];
                (owner == class || symbols.contains(&owner)) && pool.tags[nat] == name_and_type
            })
        })
    }

    /// `(unresolved class, string)`: of the symbol tags, the one that owns member
    /// references and the one that does not.
    fn class_names(&self, references: &[u8], symbols: &[u8]) -> Result<(u8, u8)> {
        let owners: BTreeSet<u8> = references
            .iter()
            .flat_map(|&tag| {
                self.pools.iter().flat_map(move |pool| {
                    pool.entries(tag)
                        .filter_map(|(_, slot)| pool.pair(slot).map(|(owner, _)| pool.tags[owner]))
                })
            })
            .collect();
        let (owning, other): (Vec<u8>, Vec<u8>) =
            symbols.iter().partition(|tag| owners.contains(tag));
        Ok((only("unresolved class", &owning)?, only("string", &other)?))
    }

    /// `(field, method, interface method)` reference tags: fields have field
    /// descriptors; interface methods belong to interfaces.
    fn members(&self, references: &[u8], class: u8) -> Result<(u8, u8, u8)> {
        let is_field = |pool: &Sampled, _: usize, slot: u64| {
            let descriptor = pool
                .pair(slot)
                .and_then(|(_, nat)| pool.pair(pool.slots[nat]))
                .and_then(|(_, descriptor)| self.text(pool.slots[descriptor]));
            descriptor.is_some_and(|text| names::is_field_type(&text))
        };
        let fields: Vec<u8> = references
            .iter()
            .copied()
            .filter(|&tag| self.mostly(tag, &is_field))
            .collect();
        let field = only("field reference", &fields)?;

        // Unresolved owners fit either.
        let owned_by = |interface: bool| {
            move |pool: &Sampled, _: usize, slot: u64| {
                self.owner_is_interface(pool, slot, class) != Some(!interface)
            }
        };
        let methods = |interface: bool| -> Vec<u8> {
            references
                .iter()
                .copied()
                .filter(|&tag| tag != field && self.mostly(tag, &owned_by(interface)))
                .collect()
        };
        Ok((
            field,
            only("method reference", &methods(false))?,
            only("interface method reference", &methods(true))?,
        ))
    }

    /// Whether the owner of the member reference in `slot` is an interface;
    /// `None` when the owner is not resolved.
    fn owner_is_interface(&self, pool: &Sampled, slot: u64, class: u8) -> Option<bool> {
        let (owner, _) = pool.pair(slot)?;
        if pool.tags[owner] != class {
            return None;
        }
        let flags = self
            .discovery
            .memory
            .u16(pool.slots[owner] + u64::from(self.inputs.klass_access_flags))?;
        Some(flags & INTERFACE != 0)
    }

    /// `[integer, float, long, double]` from the constant values of fields; a kind
    /// no field shows is the only tag of its width left.
    fn numbers(&self, named: &[u8]) -> Result<[u8; 4]> {
        let mut votes: BTreeMap<u8, BTreeSet<usize>> = BTreeMap::new();
        for pool in self.pools {
            for (descriptor, index) in &pool.constants {
                let kind = match descriptor.as_str() {
                    "I" | "S" | "B" | "C" | "Z" => 0,
                    "F" => 1,
                    "J" => 2,
                    "D" => 3,
                    _ => continue,
                };
                if let Some(&tag) = pool.tags.get(usize::from(*index)) {
                    votes.entry(tag).or_default().insert(kind);
                }
            }
        }

        let mut found = [None; 4];
        for (tag, kinds) in &votes {
            let [kind] = *kinds.iter().copied().collect::<Vec<_>>() else {
                return Err(Error::Layout(format!(
                    "constant pool tag {tag} holds constants of different types"
                )));
            };
            found[kind] = Some(*tag);
        }

        for (kinds, width) in [([0, 1], &self.narrow), ([2, 3], &self.wide)] {
            let left: Vec<u8> = width
                .iter()
                .copied()
                .filter(|tag| !named.contains(tag) && !found.contains(&Some(*tag)))
                .collect();
            let missing: Vec<usize> = kinds
                .into_iter()
                .filter(|&kind| found[kind].is_none())
                .collect();
            if let ([kind], [tag]) = (missing.as_slice(), left.as_slice()) {
                found[*kind] = Some(*tag);
            }
        }

        let kinds = ["integer", "float", "long", "double"];
        let mut tags = [0; 4];
        for (kind, tag) in found.iter().enumerate() {
            tags[kind] = tag.ok_or_else(|| {
                Error::Layout(format!("no constant pool tag found for {}", kinds[kind]))
            })?;
        }
        Ok(tags)
    }
}

fn only(what: &str, tags: &[u8]) -> Result<u8> {
    match tags {
        [tag] => Ok(*tag),
        _ => Err(Error::Layout(format!(
            "constant pool tag of {what} is ambiguous: {tags:?}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::Sampled;

    #[test]
    fn pairs_stay_inside_the_pool() {
        let pool = Sampled {
            address: 0,
            tags: vec![0; 5],
            slots: vec![0; 5],
            constants: Vec::new(),
        };
        assert_eq!(pool.pair(0x0003_0004), Some((4, 3)));
        assert_eq!(pool.pair(0x0003_0005), None, "index 5 is past the end");
        assert_eq!(pool.pair(0x0000_0001), None, "index 0 is not an entry");
    }
}
