//! Classes defined by the system class loader: the game's own classes.
//!
//! `java.lang.ClassLoader` is found among the first classes of the boot
//! loader; its static field `scl` is the system loader, whose
//! `ClassLoaderData` starts the list of its classes. Every class on the list
//! is checked against its mirror, and names come from the mirrors' cached
//! `java.lang.String`. The game keeps running, so the list is read again when
//! it changed during the read.

use std::collections::{BTreeMap, HashSet};

use sz_process::{LiveModule, Process};

use crate::memory::{Memory, i32_at, u32_at, u64_at};
use crate::{
    ARRAY_BASE, ARRAY_LENGTH, Error, Layout, NARROW_LIMIT, Result, class_space_reservations, names,
};

/// The boot loader defines `java.lang.ClassLoader` early: within the first MiB of the class space.
const BOOT_SCAN: u64 = 1 << 20;

/// Reads of the list before giving up when it keeps changing.
const ATTEMPTS: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedClass {
    /// Address of the `Klass`.
    pub address: u64,
    /// Java name, `[Lsz/A;` for arrays.
    pub name: String,
}

/// Classes of the system class loader, sorted by name.
///
/// # Errors
///
/// The structures do not agree with the layout, or the list kept changing.
pub fn system_loader_classes(
    process: &Process,
    jvm: &LiveModule,
    layout: &Layout,
) -> Result<Vec<LoadedClass>> {
    let mut last = String::new();
    for _ in 0..ATTEMPTS {
        let reader = Reader {
            memory: Memory::new(process),
            jvm: jvm.base()..jvm.base() + u64::from(jvm.size()),
            layout,
        };
        match reader.classes() {
            Ok(classes) => return Ok(classes),
            Err(error) => last = error.to_string(),
        }
    }
    Err(Error::Classes(format!(
        "could not read a consistent system class list: {last}"
    )))
}

struct Reader<'p, 'l> {
    memory: Memory<'p>,
    jvm: std::ops::Range<u64>,
    layout: &'l Layout,
}

/// `java.lang.ClassLoader` and the class words that identify mirrors and strings.
struct ClassLoader {
    klass: u64,
    mirror_class: u32,
    string_classes: (u32, u32),
}

impl Reader<'_, '_> {
    fn classes(&self) -> Result<Vec<LoadedClass>> {
        let layout = self.layout;
        let loader_class = self.find_class_loader()?;

        let class_loader_mirror = self.u64(loader_class.klass + off(layout.klass_mirror))?;
        let loader_ref = self.u32(class_loader_mirror + off(layout.class_loader_scl))?;
        if loader_ref == 0 {
            return Err(Error::Classes(
                "the system class loader is not initialized".into(),
            ));
        }
        let loader = self.narrow(loader_ref);
        let loader_data = self.u64(loader + off(layout.class_loader_data))?;
        if loader_data == 0 || self.u64(loader_data)? != loader {
            return Err(Error::Classes(
                "system class loader and ClassLoaderData do not agree".into(),
            ));
        }

        let head = self.u64(loader_data + off(layout.loader_data_classes))?;
        let klass_span = span(&[
            layout.klass_mirror,
            layout.klass_loader_data,
            layout.klass_next,
        ]);
        let mirror_span = span(&[
            layout.mirror_klass,
            layout.mirror_name,
            layout.mirror_class_loader,
        ]);

        let mut names = BTreeMap::new();
        let mut elements = BTreeMap::new();
        let mut seen = HashSet::new();
        let mut address = head;

        while address != 0 {
            if !seen.insert(address) {
                return Err(Error::Classes(format!(
                    "cycle in the class list at {address:#x}"
                )));
            }
            let klass = self.read(address, klass_span)?;
            let layout_helper = i32_at(&klass, 8);
            if !self.jvm.contains(&u64_at(&klass, 0))
                || at64(&klass, layout.klass_loader_data) != loader_data
            {
                return Err(Error::Classes(format!(
                    "invalid Klass in the class list at {address:#x}"
                )));
            }

            let mirror = at64(&klass, layout.klass_mirror);
            if mirror != 0 {
                let header = self.read(mirror, mirror_span)?;
                let consistent = u32_at(&header, 8) == loader_class.mirror_class
                    && at32(&header, layout.mirror_class_loader) == loader_ref
                    && at64(&header, layout.mirror_klass) == address;
                if !consistent {
                    return Err(Error::Classes(format!(
                        "invalid class mirror at {mirror:#x}"
                    )));
                }

                if layout_helper < 0 {
                    elements.insert(
                        address,
                        self.u64(address + off(layout.klass_array_element))?,
                    );
                } else {
                    let name = at32(&header, layout.mirror_name);
                    // Java caches the name on the first getName(); a class
                    // nobody asked yet has none, and is left out of the list.
                    // shortcut: such classes cannot be found by name, read the
                    // Klass name symbol if one of them is ever needed.
                    if name == 0 {
                        address = at64(&klass, layout.klass_next);
                        continue;
                    }
                    let (name, classes) = self.string(self.narrow(name))?;
                    if classes != loader_class.string_classes {
                        return Err(Error::Classes(format!(
                            "invalid class name for Klass at {address:#x}"
                        )));
                    }
                    names.insert(address, name);
                }
            }
            address = at64(&klass, layout.klass_next);
        }

        let unchanged = self.u32(class_loader_mirror + off(layout.class_loader_scl))? == loader_ref
            && self.u64(loader_data + off(layout.loader_data_classes))? == head;
        if !unchanged {
            return Err(Error::Classes(
                "the class list changed during the read".into(),
            ));
        }

        let mut classes: Vec<LoadedClass> = elements
            .keys()
            .map(|&address| {
                array_name(address, &names, &elements).map(|name| LoadedClass { address, name })
            })
            .collect::<Result<_>>()?;
        classes.extend(
            names
                .into_iter()
                .map(|(address, name)| LoadedClass { address, name }),
        );
        classes.sort_by(|a, b| (&a.name, a.address).cmp(&(&b.name, b.address)));
        Ok(classes)
    }

    /// `java.lang.ClassLoader` among the boot classes at the start of the class space:
    /// an instance class whose mirror's name reads so and whose loader data has no loader.
    fn find_class_loader(&self) -> Result<ClassLoader> {
        let layout = self.layout;
        let process = self.memory.process();
        let mirror_span = span(&[layout.mirror_klass, layout.mirror_name]);

        for region in class_space_reservations(process) {
            let base = region.allocation_base;
            let Some(committed) = process
                .region_at(base)
                .filter(sz_process::Region::is_readable)
            else {
                continue;
            };
            let bytes = process.read(
                base,
                usize::try_from(committed.size.min(BOOT_SCAN)).unwrap_or(0),
            )?;

            let last = bytes.len().saturating_sub(layout.klass_mirror as usize + 8);
            for offset in (0..last).step_by(8) {
                let klass = base + offset as u64;
                if !self.jvm.contains(&u64_at(&bytes, offset)) || i32_at(&bytes, offset + 8) <= 0 {
                    continue;
                }
                let mirror = at64(&bytes[offset..], layout.klass_mirror);
                if mirror == 0 || mirror >= NARROW_LIMIT || !mirror.is_multiple_of(8) {
                    continue;
                }
                let Some(header) = self.memory.read(mirror, mirror_span) else {
                    continue;
                };
                let name = at32(&header, layout.mirror_name);
                if at64(&header, layout.mirror_klass) != klass || name == 0 {
                    continue;
                }
                let Ok((name, string_classes)) = self.string(self.narrow(name)) else {
                    continue;
                };
                if name != "java.lang.ClassLoader" {
                    continue;
                }

                // The boot loader's data holds no loader object.
                let loader_data = at64(&bytes[offset..], layout.klass_loader_data);
                if loader_data != 0 && self.memory.u64(loader_data) == Some(0) {
                    return Ok(ClassLoader {
                        klass,
                        mirror_class: u32_at(&header, 8),
                        string_classes,
                    });
                }
            }
        }
        Err(Error::Classes(
            "java.lang.ClassLoader was not found in the class space".into(),
        ))
    }

    /// A `java.lang.String`, with the class words of the string and of its byte array.
    fn string(&self, address: u64) -> Result<(String, (u32, u32))> {
        let layout = self.layout;
        let string_class = self.u32(address + 8)?;
        let value = self.u32(address + off(layout.string_value))?;
        let coder = self.read(address + off(layout.string_coder), 1)?[0];
        if value == 0 || coder > 1 {
            return Err(Error::Classes(format!(
                "invalid java.lang.String at {address:#x}"
            )));
        }

        let array = self.narrow(value);
        let array_class = self.u32(array + 8)?;
        let length = self.u32(array + ARRAY_LENGTH)?;
        if !(1..=0x20000).contains(&length) {
            return Err(Error::Classes(format!(
                "invalid string length at {address:#x}"
            )));
        }
        let bytes = self.read(array + ARRAY_BASE, length as usize)?;
        Ok((
            names::java_string(&bytes, coder),
            (string_class, array_class),
        ))
    }

    fn narrow(&self, value: u32) -> u64 {
        u64::from(value) << self.layout.narrow_shift
    }

    fn read(&self, address: u64, length: usize) -> Result<Vec<u8>> {
        self.memory
            .read(address, length)
            .ok_or(Error::Process(sz_process::Error::Unreadable {
                address,
                length,
            }))
    }

    fn u32(&self, address: u64) -> Result<u32> {
        self.read(address, 4).map(|bytes| u32_at(&bytes, 0))
    }

    fn u64(&self, address: u64) -> Result<u64> {
        self.read(address, 8).map(|bytes| u64_at(&bytes, 0))
    }
}

/// `[[Lsz/A;`: follow element classes down to an instance class.
fn array_name(
    address: u64,
    names: &BTreeMap<u64, String>,
    elements: &BTreeMap<u64, u64>,
) -> Result<String> {
    let mut dimensions = 0;
    let mut current = address;
    while let Some(&element) = elements.get(&current) {
        current = element;
        dimensions += 1;
        if dimensions > 255 {
            return Err(Error::Classes(format!(
                "invalid array class at {address:#x}"
            )));
        }
    }

    let name = names.get(&current).ok_or_else(|| {
        Error::Classes(format!(
            "array element of {address:#x} is not a loaded class"
        ))
    })?;
    Ok(format!("{}L{name};", "[".repeat(dimensions)))
}

fn off(offset: u32) -> u64 {
    u64::from(offset)
}

/// Bytes to read so that every member at `offsets` (8 bytes wide at most) is inside.
fn span(offsets: &[u32]) -> usize {
    offsets
        .iter()
        .max()
        .map_or(8, |&offset| offset as usize + 8)
}

fn at32(bytes: &[u8], offset: u32) -> u32 {
    u32_at(bytes, offset as usize)
}

fn at64(bytes: &[u8], offset: u32) -> u64 {
    u64_at(bytes, offset as usize)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::array_name;

    #[test]
    fn array_names_follow_elements() {
        let names = BTreeMap::from([(1, "sz/A".to_owned())]);
        let elements = BTreeMap::from([(2, 1), (3, 2)]);

        assert_eq!(array_name(2, &names, &elements).unwrap(), "[Lsz/A;");
        assert_eq!(array_name(3, &names, &elements).unwrap(), "[[Lsz/A;");
        assert!(array_name(4, &BTreeMap::new(), &BTreeMap::from([(4, 5)])).is_err());
    }
}
