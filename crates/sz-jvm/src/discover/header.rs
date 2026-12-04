//! What a class file header needs from a `Klass`: access flags, version, interfaces.
//!
//! - Access flags: `java.lang.Class` is `public final`, `java.lang.Object`
//!   `public`, and every interface is abstract.
//! - Version: a minor of 0 (or 0xffff for preview features) and a known major
//!   on every class, and more than one major among them (the JDK and the game).
//! - Transitive interfaces: an `Array<Klass*>` of interfaces on every class that
//!   starts with those of its superclass (`HotSpot` copies them first). Another
//!   `Array<Klass*>` nearby passes the same checks but is empty everywhere, so
//!   `java.lang.Class` must list some.

use std::collections::{BTreeSet, HashSet};

use super::klass::as_offset;
use super::{Discovery, KLASS_SCAN, Klasses};
use crate::memory::{i32_at, u16_at, u64_at};
use crate::{Error, Result};

/// Class access flags the class-file format defines.
pub(crate) const CLASS_MODIFIERS: u16 = 0xf631;

const PUBLIC_SUPER: u16 = 0x0021;
const PUBLIC_FINAL_SUPER: u16 = 0x0031;
const INTERFACE: u16 = 0x0200;
const ABSTRACT: u16 = 0x0400;

/// Class-file majors from JDK 1.1 (45) up to well past the current JDK.
const MAJORS: std::ops::RangeInclusive<u16> = 45..=80;

/// Most interfaces a class can list.
const INTERFACE_LIMIT: u32 = 0xffff;

pub(super) struct Header {
    pub access_flags: u32,
    pub version: u32,
    pub interfaces: u32,
}

impl Discovery<'_> {
    pub(super) fn header(
        &self,
        raw: &Klasses,
        klasses: &BTreeSet<u64>,
        class_klass: u64,
        klass_super: u32,
    ) -> Result<Header> {
        let instances: Vec<&Vec<u8>> = raw.values().filter(|bytes| i32_at(bytes, 8) > 0).collect();
        // java.lang.Object: the one instance class without a superclass.
        let roots: Vec<&Vec<u8>> = instances
            .iter()
            .copied()
            .filter(|bytes| u64_at(bytes, klass_super as usize) == 0)
            .collect();
        let [object] = roots.as_slice() else {
            return Err(Error::Layout(format!(
                "{} instance classes have no superclass",
                roots.len()
            )));
        };

        let access_flags = only(
            "access flags",
            (0..KLASS_SCAN).step_by(2).filter(|&offset| {
                let flags = |bytes: &Vec<u8>| u16_at(bytes, offset) & CLASS_MODIFIERS;
                flags(&raw[&class_klass]) == PUBLIC_FINAL_SUPER
                    && flags(object) == PUBLIC_SUPER
                    && instances
                        .iter()
                        .all(|bytes| flags(bytes) & INTERFACE == 0 || flags(bytes) & ABSTRACT != 0)
            }),
        )?;

        let version = only(
            "class version",
            (0..KLASS_SCAN - 2).step_by(2).filter(|&offset| {
                let mut majors = HashSet::new();
                instances.iter().all(|bytes| {
                    let (minor, major) = (u16_at(bytes, offset), u16_at(bytes, offset + 2));
                    majors.insert(major);
                    (minor == 0 || minor == 0xffff) && MAJORS.contains(&major)
                }) && majors.len() > 1
            }),
        )?;

        let interfaces_of = |klass: u64, offset: usize| -> Option<Vec<u64>> {
            let array = u64_at(raw.get(&klass)?, offset);
            self.klass_array(array, klasses)
        };
        let is_interface = |klass: &u64| u16_at(&raw[klass], access_flags) & INTERFACE != 0;
        let interfaces = only(
            "transitive interfaces",
            (0x10..KLASS_SCAN).step_by(8).filter(|&offset| {
                // java.lang.Class implements Serializable and more: the list is not always empty.
                interfaces_of(class_klass, offset).is_some_and(|own| !own.is_empty())
                    && raw.iter().filter(|(_, bytes)| i32_at(bytes, 8) > 0).all(
                        |(&klass, bytes)| {
                            let Some(own) = interfaces_of(klass, offset) else {
                                return false;
                            };
                            let superclass = u64_at(bytes, klass_super as usize);
                            let inherited = if superclass == 0 {
                                Some(Vec::new())
                            } else {
                                interfaces_of(superclass, offset)
                            };
                            own.iter().all(is_interface)
                                && inherited.is_some_and(|inherited| own.starts_with(&inherited))
                        },
                    )
            }),
        )?;

        Ok(Header {
            access_flags: as_offset(access_flags),
            version: as_offset(version),
            interfaces: as_offset(interfaces),
        })
    }

    /// An `Array<Klass*>` of known classes: u32 length, padding, then the classes.
    fn klass_array(&self, address: u64, klasses: &BTreeSet<u64>) -> Option<Vec<u64>> {
        if address == 0 || !address.is_multiple_of(8) || self.in_class_space(address) {
            return None;
        }
        let length = self
            .memory
            .u32(address)
            .filter(|&length| length <= INTERFACE_LIMIT)?;
        let bytes = self.memory.read(address + 8, 8 * length as usize)?;
        let entries: Vec<u64> = (0..length as usize)
            .map(|index| u64_at(&bytes, 8 * index))
            .collect();
        entries
            .iter()
            .all(|klass| klasses.contains(klass))
            .then_some(entries)
    }
}

/// The one offset that passes, or an error that names all that did.
fn only(what: &str, offsets: impl Iterator<Item = usize>) -> Result<usize> {
    let found: Vec<usize> = offsets.collect();
    match found.as_slice() {
        [offset] => Ok(*offset),
        _ => Err(Error::Layout(format!(
            "{what} offset is ambiguous: {found:x?}"
        ))),
    }
}
