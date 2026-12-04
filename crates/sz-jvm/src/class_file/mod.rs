//! A class file of a loaded class, written from what the JVM keeps of it: the
//! header of its `Klass`, its constant pool, fields and methods. Code is in the
//! form the interpreter runs; `sz_archive` translates it back.
//!
//! What the JVM does not keep is not written: class, field and method
//! attributes other than `ConstantValue`, `Code` and `StackMapTable`.
//!
//! - `pool.rs`: the constant pool.
//! - `linked.rs`: the caches field, invoke and `ldc` instructions name once linked.

mod linked;
mod pool;

use std::collections::{BTreeSet, HashMap};

use sz_archive::Format;
use sz_archive::record::Pool;
use sz_archive::record::runtime::{Linked, RuntimeCode, code_attribute};

use crate::memory::{Memory, u16_at, u64_at};
use crate::{Error, Field, Jvm, Method, Result};

use pool::ClassPool;

/// Class access flags a class file holds (`HotSpot` keeps more in the same word).
const CLASS_FLAGS: u16 = 0xf631;

/// Field access flags a class file holds.
const FIELD_FLAGS: u16 = 0x50df;

/// Class-file versions the JVM of the game loads: Java 1.1 to 9.
const MAJOR_VERSIONS: std::ops::RangeInclusive<u16> = 45..=53;

const MAGIC: u32 = 0xcafe_babe;

/// What the code of a loaded class names: its constant pool and caches.
pub struct CodePool {
    /// The pool, then the entries its class file adds (names of classes).
    pub pool: Pool,
    /// Entries of the pool in the game: code can name only these.
    pub live_entries: u16,
    /// `None` before the class is linked.
    pub linked: Option<Linked>,
}

impl Jvm {
    /// The class file of `klass`. `format` is the record format of this
    /// `jvm.dll` build: the interpreter runs its custom opcodes.
    ///
    /// # Errors
    ///
    /// The class cannot be read, or holds something a class file cannot.
    pub fn class_file(&self, klass: u64, format: &Format) -> Result<Vec<u8>> {
        self.class_file_with(klass, format, &HashMap::new())
    }

    /// The class file of `klass` as it would be with the code of some methods
    /// replaced: `bodies` maps a `Method` address to its new code. The other
    /// tables of those methods stay as they are.
    ///
    /// # Errors
    ///
    /// As [`Jvm::class_file`]; a new body that the tables do not fit is one.
    pub fn class_file_with(
        &self,
        klass: u64,
        format: &Format,
        bodies: &HashMap<u64, Vec<u8>>,
    ) -> Result<Vec<u8>> {
        let memory = Memory::new(&self.process);
        let layout = self.layout();
        let unreadable = || Error::ClassFile(format!("Klass at {klass:#x} cannot be read"));
        let name = self.named(klass)?;

        let flags = memory
            .u16(klass + u64::from(layout.klass_access_flags))
            .ok_or_else(unreadable)?
            & CLASS_FLAGS;
        let version = memory
            .read(klass + u64::from(layout.klass_version), 4)
            .ok_or_else(unreadable)?;
        let (minor, major) = (u16_at(&version, 0), u16_at(&version, 2));
        if !MAJOR_VERSIONS.contains(&major) {
            return Err(Error::ClassFile(format!(
                "{name}: class-file version {major}.{minor}"
            )));
        }

        let address = self.constant_pool(klass)?;
        let mut pool = ClassPool::read(self, &memory, address)?;
        // Checks of the code against the pool as the class holds it.
        let checks = Pool::parse(&pool.encode()?)?;
        let linked = self.linked(&memory, address)?;

        let mut out = MAGIC.to_be_bytes().to_vec();
        out.extend_from_slice(&minor.to_be_bytes());
        out.extend_from_slice(&major.to_be_bytes());
        let header = self.header(klass, &name, flags, &mut pool)?;

        let fields = self.declared_fields(klass)?;
        let mut members = count(fields.len(), "fields")?;
        for field in fields.iter() {
            members.extend_from_slice(&field_info(field, &mut pool)?);
        }

        let methods = self.declared_methods(klass)?;
        members.extend_from_slice(&count(methods.len(), "methods")?);
        for method in &methods {
            let code = match &method.code {
                Some(code) => {
                    let handlers: Vec<[u16; 4]> = code
                        .handlers
                        .iter()
                        .map(|handler| {
                            [
                                handler.start,
                                handler.end,
                                handler.handler,
                                handler.catch_type,
                            ]
                        })
                        .collect();
                    let runtime = RuntimeCode {
                        bytes: bodies.get(&method.address).unwrap_or(&code.bytes),
                        max_stack: code.max_stack,
                        max_locals: code.max_locals,
                        stack_map: &code.stack_map,
                        handlers: &handlers,
                    };
                    let stack_map_name = if code.stack_map.is_empty() {
                        None
                    } else {
                        Some(pool.utf8(b"StackMapTable")?)
                    };
                    let body =
                        code_attribute(&runtime, &checks, linked.as_ref(), format, stack_map_name)
                            .map_err(|error| member_error(&name, method, &error))?;
                    Some(attribute(pool.utf8(b"Code")?, &body)?)
                }
                None => None,
            };
            members.extend_from_slice(&method.flags.to_be_bytes());
            members.extend_from_slice(&pool.utf8(method.name.as_bytes())?.to_be_bytes());
            members.extend_from_slice(&pool.utf8(method.descriptor.as_bytes())?.to_be_bytes());
            members.extend_from_slice(&u16::from(code.is_some()).to_be_bytes());
            members.extend_from_slice(&code.unwrap_or_default());
        }

        out.extend_from_slice(&pool.encode()?);
        out.extend_from_slice(&header);
        out.extend_from_slice(&members);
        out.extend_from_slice(&0u16.to_be_bytes()); // no class attributes
        Ok(out)
    }

    /// The constant pool of `klass` and its caches.
    ///
    /// # Errors
    ///
    /// The pool cannot be read.
    pub fn code_pool(&self, klass: u64) -> Result<CodePool> {
        let memory = Memory::new(&self.process);
        let address = self.constant_pool(klass)?;
        let pool = ClassPool::read(self, &memory, address)?;
        Ok(CodePool {
            pool: Pool::parse(&pool.encode()?)?,
            live_entries: pool.live_entries(),
            linked: self.linked(&memory, address)?,
        })
    }

    /// Access flags, this class, the superclass and the declared interfaces.
    fn header(&self, klass: u64, name: &str, flags: u16, pool: &mut ClassPool) -> Result<Vec<u8>> {
        let memory = Memory::new(&self.process);
        let superclass = memory
            .u64(klass + u64::from(self.layout().klass_super))
            .unwrap_or(0);

        let mut out = flags.to_be_bytes().to_vec();
        out.extend_from_slice(&pool.class(name)?.to_be_bytes());
        let super_index = if superclass == 0 {
            0
        } else {
            pool.class(&self.named(superclass)?)?
        };
        out.extend_from_slice(&super_index.to_be_bytes());

        let declared = self.declared_interfaces(klass, superclass, pool)?;
        out.extend_from_slice(&count(declared.len(), "interfaces")?);
        for interface in declared {
            out.extend_from_slice(&pool.class(&interface)?.to_be_bytes());
        }
        Ok(out)
    }

    /// The interfaces the class declares itself. The JVM keeps only all of them,
    /// inherited ones included. Declared here: named by a class entry of the
    /// class's own pool (javac adds each) and not inherited from the superclass,
    /// unless the class calls it through an interface method reference
    /// (`I.super.m()` needs `I` direct). Listing inherited ones again makes
    /// frame computation merge types wrongly.
    ///
    /// shortcut: a redundant declaration in the source (an interface also on the
    /// superclass) is dropped; the class implements the same set. Refit if a
    /// list of the declared interfaces turns up in a later build.
    fn declared_interfaces(
        &self,
        klass: u64,
        superclass: u64,
        pool: &ClassPool,
    ) -> Result<Vec<String>> {
        let own: BTreeSet<&[u8]> = pool.class_names();
        let called: BTreeSet<&[u8]> = pool.interface_owners();
        let inherited: BTreeSet<u64> = if superclass == 0 {
            BTreeSet::new()
        } else {
            self.interfaces(superclass)?.into_iter().collect()
        };

        let mut declared = Vec::new();
        for interface in self.interfaces(klass)? {
            let name = self.class_name(interface).unwrap_or_default();
            let named = own.contains(name.as_bytes());
            if named && (!inherited.contains(&interface) || called.contains(name.as_bytes())) {
                declared.push(name);
            }
        }
        Ok(declared)
    }

    /// All interfaces `klass` implements: its `Array<Klass*>`.
    fn interfaces(&self, klass: u64) -> Result<Vec<u64>> {
        let memory = Memory::new(&self.process);
        let unreadable = || Error::ClassFile(format!("interfaces of Klass {klass:#x}"));
        let array = memory
            .u64(klass + u64::from(self.layout().klass_interfaces))
            .ok_or_else(unreadable)?;
        if array == 0 {
            return Ok(Vec::new());
        }
        let length = memory.u32(array).ok_or_else(unreadable)?;
        if length > 0xffff {
            return Err(unreadable());
        }
        let bytes = memory
            .read(array + 8, 8 * length as usize)
            .ok_or_else(unreadable)?;
        Ok((0..length as usize)
            .map(|index| u64_at(&bytes, 8 * index))
            .collect())
    }

    fn named(&self, klass: u64) -> Result<String> {
        self.class_name(klass)
            .ok_or_else(|| Error::ClassFile(format!("Klass at {klass:#x} has no readable name")))
    }
}

/// One `field_info`, with its `ConstantValue`.
fn field_info(field: &Field, pool: &mut ClassPool) -> Result<Vec<u8>> {
    let mut out = (field.flags & FIELD_FLAGS).to_be_bytes().to_vec();
    out.extend_from_slice(&pool.utf8(field.name.as_bytes())?.to_be_bytes());
    out.extend_from_slice(&pool.utf8(field.descriptor.as_bytes())?.to_be_bytes());
    out.extend_from_slice(&u16::from(field.initval != 0).to_be_bytes());
    if field.initval != 0 {
        if !pool.holds_constant(field.initval, &field.descriptor) {
            return Err(Error::ClassFile(format!(
                "constant value of field {} is not a {}",
                field.name, field.descriptor
            )));
        }
        let name = pool.utf8(b"ConstantValue")?;
        out.extend_from_slice(&attribute(name, &field.initval.to_be_bytes())?);
    }
    Ok(out)
}

fn attribute(name: u16, body: &[u8]) -> Result<Vec<u8>> {
    let length = u32::try_from(body.len())
        .map_err(|_| Error::ClassFile("attribute longer than 4 GiB".to_owned()))?;
    let mut out = name.to_be_bytes().to_vec();
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

/// A u16 count of class-file items.
fn count(length: usize, what: &str) -> Result<Vec<u8>> {
    u16::try_from(length)
        .map(|length| length.to_be_bytes().to_vec())
        .map_err(|_| Error::ClassFile(format!("{length} {what}")))
}

fn member_error(class: &str, method: &Method, error: &sz_archive::Error) -> Error {
    Error::ClassFile(format!(
        "{class}.{}{}: {error}",
        method.name, method.descriptor
    ))
}
