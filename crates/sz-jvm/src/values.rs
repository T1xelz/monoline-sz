//! Values of fields, objects, strings and arrays.

use std::fmt;

use crate::memory::Memory;
use crate::{ARRAY_BASE, ARRAY_LENGTH, Error, Field, Jvm, Layout, Result, names};

/// Longest `java.lang.String` read, in bytes.
const STRING_LIMIT: u32 = 16 * 1024 * 1024;

/// One value read from the game.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Boolean(bool),
    Byte(i8),
    Char(char),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    Null,
    /// A `java.lang.String`, already read.
    String(String),
    Object(Object),
}

/// A reference: where the object is and its class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Object {
    pub address: u64,
    pub klass: u64,
}

impl Jvm {
    /// The object at `address`, or `None` for null.
    ///
    /// # Errors
    ///
    /// Its class word cannot be read.
    pub fn object(&self, address: u64) -> Result<Option<Object>> {
        if address == 0 {
            return Ok(None);
        }
        let memory = Memory::new(&self.process);
        let klass = memory.u32(address + 8).ok_or_else(|| unreadable(address))?;
        Ok(Some(Object {
            address,
            klass: self.narrow(klass),
        }))
    }

    /// A field by name in `klass` or its superclasses.
    ///
    /// # Errors
    ///
    /// No such field, or it is static when an instance field is wanted or the other way round.
    pub fn field(&self, klass: u64, name: &str, want_static: bool) -> Result<Field> {
        for class in self.superclasses(klass) {
            let fields = self.declared_fields(class)?;
            let matches: Vec<&Field> = fields.iter().filter(|field| field.name == name).collect();

            match matches.as_slice() {
                [] => {}
                [field] if field.is_static() == want_static => return Ok((*field).clone()),
                [_] => {
                    return Err(Error::Classes(format!(
                        "field {name} is {}static",
                        if want_static { "not " } else { "" }
                    )));
                }
                _ => {
                    return Err(Error::Classes(format!(
                        "several fields named {name} in {}",
                        self.class_label(class)
                    )));
                }
            }
        }
        Err(Error::Classes(format!(
            "{} has no field {name}",
            self.class_label(klass)
        )))
    }

    /// A static field of `klass`; statics live in the class mirror.
    ///
    /// # Errors
    ///
    /// No such static field, or it cannot be read.
    pub fn read_static(&self, klass: u64, name: &str) -> Result<Value> {
        let field = self.field(klass, name, true)?;
        let mirror = self.mirror(field.class)?;
        self.value_at(mirror + u64::from(field.offset), &field.descriptor)
    }

    /// An instance field of `object`.
    ///
    /// # Errors
    ///
    /// No such field, or the object moved since its reference was read.
    pub fn read_field(&self, object: Object, name: &str) -> Result<Value> {
        self.check_alive(object)?;
        let field = self.field(object.klass, name, false)?;
        self.value_at(object.address + u64::from(field.offset), &field.descriptor)
    }

    /// Follow `path` (`a.b.c`) of instance fields from `value`.
    ///
    /// # Errors
    ///
    /// A step is not an object or has no such field.
    pub fn follow(&self, mut value: Value, path: &str) -> Result<Value> {
        for name in path.split('.').filter(|name| !name.is_empty()) {
            let Value::Object(object) = value else {
                return Err(Error::Classes(format!(
                    "cannot read field {name} of {value}"
                )));
            };
            value = self.read_field(object, name)?;
        }
        Ok(value)
    }

    /// The class mirror (`java.lang.Class` instance) of `klass`.
    ///
    /// # Errors
    ///
    /// It cannot be read or the class has none.
    pub fn mirror(&self, klass: u64) -> Result<u64> {
        let memory = Memory::new(&self.process);
        memory
            .u64(klass + u64::from(self.layout.klass_mirror))
            .filter(|&mirror| mirror != 0)
            .ok_or_else(|| Error::Classes(format!("{} has no mirror", self.class_label(klass))))
    }

    /// A value of type `descriptor` stored at `address`; strings are read through.
    ///
    /// # Errors
    ///
    /// The bytes cannot be read, or the descriptor is not a field type.
    pub fn value_at(&self, address: u64, descriptor: &str) -> Result<Value> {
        let memory = Memory::new(&self.process);
        let read = |length| {
            memory
                .read(address, length)
                .ok_or_else(|| unreadable(address))
        };

        Ok(match descriptor {
            "Z" => Value::Boolean(read(1)?[0] != 0),
            "B" => Value::Byte(i8::from_le_bytes(array(&read(1)?))),
            "C" => Value::Char(
                char::from_u32(u32::from(u16::from_le_bytes(array(&read(2)?))))
                    .unwrap_or('\u{fffd}'),
            ),
            "S" => Value::Short(i16::from_le_bytes(array(&read(2)?))),
            "I" => Value::Int(i32::from_le_bytes(array(&read(4)?))),
            "J" => Value::Long(i64::from_le_bytes(array(&read(8)?))),
            "F" => Value::Float(f32::from_le_bytes(array(&read(4)?))),
            "D" => Value::Double(f64::from_le_bytes(array(&read(8)?))),
            _ if descriptor.starts_with(['L', '[']) => {
                let reference = u32::from_le_bytes(array(&read(4)?));
                match self.object(self.narrow(reference))? {
                    None => Value::Null,
                    Some(object) if descriptor == "Ljava/lang/String;" => {
                        Value::String(self.read_string(object)?)
                    }
                    Some(object) => Value::Object(object),
                }
            }
            _ => {
                return Err(Error::Classes(format!("{descriptor} is not a field type")));
            }
        })
    }

    /// Text of a `java.lang.String`.
    ///
    /// # Errors
    ///
    /// The object is not a live string.
    pub fn read_string(&self, object: Object) -> Result<String> {
        self.check_alive(object)?;
        if object.klass != self.string_klass {
            return Err(Error::Classes(format!(
                "{:#x} is not a java.lang.String",
                object.address
            )));
        }

        let memory = Memory::new(&self.process);
        let layout = &self.layout;
        let value = memory
            .u32(object.address + u64::from(layout.string_value))
            .map(|value| self.narrow(value))
            .filter(|&value| value != 0);
        let coder = memory.u8(object.address + u64::from(layout.string_coder));
        let (Some(value), Some(coder @ 0..=1)) = (value, coder) else {
            return Err(Error::Classes(format!(
                "invalid String at {:#x}",
                object.address
            )));
        };

        if memory.u32(value + 8).map(|klass| self.narrow(klass)) != Some(self.byte_array_klass) {
            return Err(Error::Classes(format!(
                "String value at {value:#x} is not a byte[]"
            )));
        }
        let length = memory
            .u32(value + ARRAY_LENGTH)
            .ok_or_else(|| unreadable(value))?;
        if length > STRING_LIMIT || (coder == 1 && length % 2 != 0) {
            return Err(Error::Classes(format!(
                "invalid String length {length} at {value:#x}"
            )));
        }
        let bytes = memory
            .read(value + ARRAY_BASE, length as usize)
            .ok_or_else(|| unreadable(value))?;
        Ok(names::java_string(&bytes, coder))
    }

    /// Length of the array `object`, and the value of element `index`.
    ///
    /// # Errors
    ///
    /// The array cannot be read.
    pub fn array_length(&self, object: Object) -> Result<u32> {
        let memory = Memory::new(&self.process);
        memory
            .u32(object.address + ARRAY_LENGTH)
            .ok_or_else(|| unreadable(object.address))
    }

    /// Element `index` of an array whose elements have type `element` (`I`, `Lsz/A;`, `[B`).
    ///
    /// # Errors
    ///
    /// The element cannot be read.
    pub fn array_element(&self, object: Object, element: &str, index: u32) -> Result<Value> {
        // References are compressed: 4 bytes.
        let size: u64 = match element {
            "Z" | "B" => 1,
            "C" | "S" => 2,
            "J" | "D" => 8,
            _ => 4,
        };
        self.value_at(
            object.address + ARRAY_BASE + size * u64::from(index),
            element,
        )
    }

    /// The object's class word still names the same class: it was not moved and reused.
    fn check_alive(&self, object: Object) -> Result<()> {
        let now = self.object(object.address)?.map(|now| now.klass);
        if now == Some(object.klass) {
            Ok(())
        } else {
            Err(Error::Classes(format!(
                "object at {:#x} changed, read a fresh reference",
                object.address
            )))
        }
    }

    fn narrow(&self, value: u32) -> u64 {
        u64::from(value) << self.layout.narrow_shift
    }
}

/// A `java.lang.String` at `address`, read with the layout alone (no class checks):
/// for cached class names, which are always strings.
pub(crate) fn string_at(memory: &Memory, layout: &Layout, address: u64) -> Option<String> {
    let value =
        u64::from(memory.u32(address + u64::from(layout.string_value))?) << layout.narrow_shift;
    let coder = memory.u8(address + u64::from(layout.string_coder))?;
    let length = memory.u32(value + ARRAY_LENGTH)?;
    if value == 0 || coder > 1 || length == 0 || length > 0x20000 {
        return None;
    }
    let bytes = memory.read(value + ARRAY_BASE, length as usize)?;
    Some(names::java_string(&bytes, coder))
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Boolean(value) => write!(f, "{value}"),
            Self::Byte(value) => write!(f, "{value}"),
            Self::Char(value) => write!(f, "{value:?}"),
            Self::Short(value) => write!(f, "{value}"),
            Self::Int(value) => write!(f, "{value}"),
            Self::Long(value) => write!(f, "{value}"),
            Self::Float(value) => write!(f, "{value:?}"),
            Self::Double(value) => write!(f, "{value:?}"),
            Self::Null => write!(f, "null"),
            Self::String(value) => write!(f, "{value:?}"),
            Self::Object(object) => write!(f, "{:#x}", object.address),
        }
    }
}

fn array<const N: usize>(bytes: &[u8]) -> [u8; N] {
    bytes.try_into().expect("read exactly N bytes")
}

fn unreadable(address: u64) -> Error {
    Error::Classes(format!("memory at {address:#x} cannot be read"))
}
