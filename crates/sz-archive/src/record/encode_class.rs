//! Standard class file → encrypted record: the reverse of [`restore`](super::restore).
//!
//! The record is written as scalars, field by field, with every formula of the
//! format undone. The parser also scrambles the stream ahead of its cursor (xor
//! masks, swaps, substitutions); the writer records each of these and undoes
//! them, last first, on the finished stream. The record is then decrypted and
//! restored again, so a wrong choice is an error, never a wrong record.
//!
//! `invokedynamic` (with its constants and bootstrap methods) and `jsr`/`ret`
//! are not supported: such classes are refused.

use crate::cipher::{Cipher, RECORD_MAGIC};
use crate::tables::Tables;
use crate::{Error, Result};

use super::attributes::NO_CODE_FLAGS;
use super::encode_attributes;
use super::encode_pool::{self, Remap};
use super::format::{Format, Swap};
use super::pool::Pool;
use super::{FIELD_FLAGS, Stream, restore};

/// An encoded class: its internal name, entry name and the encrypted record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    pub name: String,
    pub entry_name: String,
    pub bytes: Vec<u8>,
}

/// Encode a standard class file as an encrypted record, as the game's
/// protected loader reads it from an archive entry named [`Encoded::entry_name`].
///
/// # Errors
///
/// The input is not a class file, uses something the record format cannot
/// hold (`invokedynamic`, `jsr`, an unknown attribute, too large limits), or
/// the record does not restore to the same class.
pub fn encode_class(
    class: &[u8],
    tables: &Tables,
    format: &Format,
    cipher: &Cipher,
) -> Result<Encoded> {
    let source = ClassFile::parse(class)?;
    let (pool, remap) = encode_pool::remap(&source.pool, source.this, source.super_class)?;
    let name = String::from_utf8(pool.utf8(1)?.to_vec())
        .map_err(|_| Error::Record("class name is not UTF-8".to_owned()))?;

    let mut writer = Writer::default();
    writer.bytes(&RECORD_MAGIC);
    writer.word(format.header.major.invert16(source.major));
    writer.word(format.header.minor.invert16(source.minor));
    writer.word(format.header.pool_count.invert16(count(pool.count())));

    encode_pool::write(&pool, &mut writer, tables, format)?;
    class_layout(&source, &remap, &mut writer, tables, format)?;
    fields(&source, &remap, &mut writer, format)?;
    methods(&source, &remap, &pool, &mut writer, format)?;
    class_attributes(&source, &remap, &mut writer, format)?;

    let stream = writer.finish(cipher)?;
    let entry_name = cipher.entry_name(&name);
    let iv = Cipher::iv(&entry_name)?;
    let bytes = cipher.encrypt(&stream, &iv)?;

    let restored = restore(&cipher.decrypt_record(&bytes, &iv)?, tables, format)?;
    ensure!(
        restored.name == name,
        "record restores as {}, not {name}",
        restored.name
    );

    Ok(Encoded {
        name,
        entry_name,
        bytes,
    })
}

fn class_layout(
    source: &ClassFile,
    remap: &Remap,
    writer: &mut Writer,
    tables: &Tables,
    format: &Format,
) -> Result<()> {
    let class = &format.class;

    let interfaces = u32::try_from(source.interfaces.len()).expect("a u16 count");
    let interface_word = u16::try_from(u32::from(class.interface_word) + (interfaces << 8))
        .map_err(|_| Error::Record(format!("{interfaces} interfaces do not fit the record")))?;

    writer.word(class.flags.invert16(source.access));
    writer.word(interface_word);
    writer.word(class.this_word);
    writer.word(class.super_index.invert16(remap.super_index));
    writer.mutate(Mutation::Substitute(
        writer.cursor() + class.hierarchy.offset,
        class.hierarchy.width,
        Box::new(encode_pool::inverse(&tables.hierarchy)?),
    ));

    for &interface in &source.interfaces {
        writer.word(class.interface.invert16(remap.index(interface)?));
    }
    Ok(())
}

fn fields(source: &ClassFile, remap: &Remap, writer: &mut Writer, format: &Format) -> Result<()> {
    let fields = &format.fields;
    writer.word(fields.count.invert16(count(source.fields.len())));

    for field in &source.fields {
        // The parser keeps only the flags a field may have.
        ensure!(
            field.flags & !FIELD_FLAGS == 0,
            "field flags {:#06x} are not field flags",
            field.flags
        );

        writer.word(fields.attributes.invert16(count(field.attributes.len())));
        writer.word(fields.descriptor.invert16(remap.index(field.descriptor)?));
        writer.word(fields.name.invert16(remap.index(field.name)?));
        writer.mutate(Mutation::Swap(
            writer.cursor() + fields.swap.offset,
            fields.swap,
        ));
        writer.word(fields.access.invert16(field.flags));

        // Length first, then the name index.
        for attribute in &field.attributes {
            let payload = source.payload(attribute, remap)?;
            writer.u32(fields.attribute_length.invert32(length(&payload)?));
            writer.word(fields.attribute_name.invert16(remap.index(attribute.name)?));
            writer.bytes(&payload);
        }
    }
    Ok(())
}

fn methods(
    source: &ClassFile,
    remap: &Remap,
    pool: &Pool,
    writer: &mut Writer,
    format: &Format,
) -> Result<()> {
    let methods = &format.methods;
    writer.word(methods.count.invert16(count(source.methods.len())));

    for method in &source.methods {
        writer.word(methods.attributes.invert16(count(method.attributes.len())));
        writer.word(methods.descriptor.invert16(remap.index(method.descriptor)?));
        writer.word(methods.flags.invert16(method.flags));
        writer.word(methods.name.invert16(remap.index(method.name)?));
        writer.mutate(Mutation::Xor(
            writer.cursor() + methods.xor.offset,
            methods.xor.bytes.clone(),
        ));

        // Name index first, then the length.
        for attribute in &method.attributes {
            let is_code = source.pool.utf8(attribute.name)? == b"Code";
            let payload = if is_code && method.flags & NO_CODE_FLAGS == 0 {
                encode_attributes::code(attribute.payload, &source.pool, remap, pool, format)?
            } else {
                source.payload(attribute, remap)?
            };
            writer.word(
                methods
                    .attribute_name
                    .invert16(remap.index(attribute.name)?),
            );
            writer.u32(methods.attribute_length.invert32(length(&payload)?));
            writer.bytes(&payload);
        }
    }
    Ok(())
}

fn class_attributes(
    source: &ClassFile,
    remap: &Remap,
    writer: &mut Writer,
    format: &Format,
) -> Result<()> {
    let class = &format.class;
    writer.word(
        class
            .attribute_count
            .invert16(count(source.attributes.len())),
    );

    // Length first, then the name index.
    for attribute in &source.attributes {
        let payload = source.payload(attribute, remap)?;
        writer.u32(class.attribute_length.invert32(length(&payload)?));
        writer.word(class.attribute_name.invert16(remap.index(attribute.name)?));
        writer.bytes(&payload);
    }
    Ok(())
}

/// Counts come from u16 counts of the class file; the pool count is checked by `remap`.
fn count(length: usize) -> u16 {
    u16::try_from(length).expect("a u16 count")
}

fn length(payload: &[u8]) -> Result<u32> {
    u32::try_from(payload.len())
        .map_err(|_| Error::Record(format!("attribute of {} bytes is too long", payload.len())))
}

// ---------------------------------------------------------------- writer

/// Scrambling the parser applies to the stream ahead of its cursor.
pub(crate) enum Mutation {
    /// Xor the mask at the offset.
    Xor(usize, Vec<u8>),

    /// Swap two ranges, from the offset.
    Swap(usize, Swap),

    /// Substitute `width` bytes at the offset through the table, already inverted.
    Substitute(usize, usize, Box<[u8; 256]>),
}

/// Scalars of the record being written, and the scrambling to undo on the stream.
#[derive(Default)]
pub(crate) struct Writer {
    scalars: Vec<u8>,
    mutations: Vec<Mutation>,
}

impl Writer {
    /// Offset of the next scalar: the same as the stream offset the parser reads it at.
    pub fn cursor(&self) -> usize {
        self.scalars.len()
    }

    pub fn byte(&mut self, value: u8) {
        self.scalars.push(value);
    }

    pub fn bytes(&mut self, values: &[u8]) {
        self.scalars.extend_from_slice(values);
    }

    pub fn word(&mut self, value: u16) {
        self.bytes(&value.to_be_bytes());
    }

    pub fn u32(&mut self, value: u32) {
        self.bytes(&value.to_be_bytes());
    }

    pub fn mutate(&mut self, mutation: Mutation) {
        self.mutations.push(mutation);
    }

    /// The stream: scalars through the scalar layer, then every scrambling
    /// undone, last first, with the decoder's own operations.
    fn finish(self, cipher: &Cipher) -> Result<Vec<u8>> {
        let mut stream = Stream::new(&cipher.encode_scalars(&self.scalars)?, [0; 16]);

        for mutation in self.mutations.iter().rev() {
            match mutation {
                Mutation::Xor(at, mask) => stream.xor(*at, mask),
                Mutation::Swap(at, swap) => stream.swap(*at, swap.left, swap.right, swap.width),
                Mutation::Substitute(at, width, table) => stream.substitute(*at, *width, table),
            }
        }
        Ok(stream.raw)
    }
}

// ---------------------------------------------------------------- class file

/// The parts of a standard class file the record needs, payloads unparsed.
struct ClassFile<'c> {
    minor: u16,
    major: u16,
    pool: Pool,
    access: u16,
    this: u16,
    super_class: u16,
    interfaces: Vec<u16>,
    fields: Vec<Member<'c>>,
    methods: Vec<Member<'c>>,
    attributes: Vec<Attribute<'c>>,
}

struct Member<'c> {
    flags: u16,
    name: u16,
    descriptor: u16,
    attributes: Vec<Attribute<'c>>,
}

struct Attribute<'c> {
    name: u16,
    payload: &'c [u8],
}

impl<'c> ClassFile<'c> {
    fn parse(class: &'c [u8]) -> Result<Self> {
        let mut reader = Reader {
            data: class,
            cursor: 0,
        };
        ensure!(reader.u32()? == 0xcafe_babe, "input is not a class file");
        let minor = reader.word()?;
        let major = reader.word()?;

        let (pool, length) = Pool::parse_prefix(&class[8..])?;
        reader.cursor += length;

        let access = reader.word()?;
        let this = reader.word()?;
        let super_class = reader.word()?;
        let interfaces = (0..reader.word()?)
            .map(|_| reader.word())
            .collect::<Result<_>>()?;
        let fields = reader.members()?;
        let methods = reader.members()?;
        let attributes = reader.attributes()?;
        ensure!(
            reader.cursor == class.len(),
            "{} bytes after the class file",
            class.len() - reader.cursor
        );

        Ok(Self {
            minor,
            major,
            pool,
            access,
            this,
            super_class,
            interfaces,
            fields,
            methods,
            attributes,
        })
    }

    /// The payload of an attribute with record pool indexes.
    fn payload(&self, attribute: &Attribute, remap: &Remap) -> Result<Vec<u8>> {
        encode_attributes::payload(self.pool.utf8(attribute.name)?, attribute.payload, remap)
    }
}

struct Reader<'c> {
    data: &'c [u8],
    cursor: usize,
}

impl<'c> Reader<'c> {
    fn take(&mut self, length: usize) -> Result<&'c [u8]> {
        let bytes = self
            .data
            .get(self.cursor..self.cursor + length)
            .ok_or_else(|| Error::Record(format!("class file ends at {}", self.data.len())))?;
        self.cursor += length;
        Ok(bytes)
    }

    fn word(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(
            self.take(2)?.try_into().expect("two bytes"),
        ))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().expect("four bytes"),
        ))
    }

    fn members(&mut self) -> Result<Vec<Member<'c>>> {
        (0..self.word()?)
            .map(|_| {
                Ok(Member {
                    flags: self.word()?,
                    name: self.word()?,
                    descriptor: self.word()?,
                    attributes: self.attributes()?,
                })
            })
            .collect()
    }

    fn attributes(&mut self) -> Result<Vec<Attribute<'c>>> {
        (0..self.word()?)
            .map(|_| {
                let name = self.word()?;
                let length = usize::try_from(self.u32()?).expect("u32 fits in usize");
                Ok(Attribute {
                    name,
                    payload: self.take(length)?,
                })
            })
            .collect()
    }
}
