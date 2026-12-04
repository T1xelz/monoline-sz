//! Decrypted record → standard class file, and back ([`encode_class`]).
//!
//! The record is the class file in the game's own format: a custom constant pool,
//! a custom header, scrambled counts and indices, custom opcodes. Everything that
//! depends on the `jvm.dll` build comes from [`Format`] and [`Tables`]; this module
//! holds only the algorithm.
//!
//! The parser reads the stream through the scalar layer ([`Stream`]). Some parts
//! of the stream are first changed in place (xor masks, swaps, substitutions)
//! before they are read, exactly as the game's parser does.
//!
//! - `pool.rs`: the constant pool.
//! - `code.rs`: bytecode of the `Code` attribute.
//! - `attributes.rs`: checking and relocating the other attributes.
//! - `annotations.rs`: annotation attributes.
//! - `runtime.rs`: code the game's interpreter runs, read from the live game.
//! - `encode.rs`: standard code → code the game's interpreter runs.
//! - `encode_class.rs`: standard class file → encrypted record.
//! - `encode_pool.rs`: the constant pool of an encoded record.
//! - `encode_attributes.rs`: attributes and `Code` of an encoded record.
//! - `format.rs`: the format description.
//! - `formula.rs`: formulas of the format description.

/// Return an [`Error::Record`] with the message when the condition is false.
macro_rules! ensure {
    ($condition:expr, $($message:tt)+) => {
        if !($condition) {
            return Err(crate::Error::Record(format!($($message)+)));
        }
    };
}

mod annotations;
mod attributes;
mod code;
pub mod encode;
mod encode_attributes;
mod encode_class;
mod encode_pool;
pub mod format;
pub(crate) mod formula;
pub(crate) mod pool;
pub mod runtime;

use std::collections::HashSet;

use crate::cipher::{RECORD_MAGIC, Record};
use crate::tables::Tables;
use crate::{Error, Result};

pub use encode_class::{Encoded, encode_class};
pub use format::Format;
pub use pool::Pool;

/// A restored class: its internal name and the class file bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Restore a decrypted record into a standard class file.
///
/// # Errors
///
/// The record does not follow the format: the message names the part and the problem.
pub fn restore(record: &Record, tables: &Tables, format: &Format) -> Result<Class> {
    let (count, major, minor) = header(record, format)?;
    let mut stream = Stream::new(&record.stream, tables.cipher.stream_table);

    let (pool, encoded_pool) = pool::read(&mut stream, count, tables, format)?;
    let (name, hierarchy) = class_layout(&mut stream, &pool, tables, format)?;
    let fields = fields(&mut stream, &pool, format)?;
    let methods = methods(&mut stream, &pool, format)?;
    let attributes = attributes::class(&mut stream, &pool, format)?;

    // After the class only zero padding is left, at most one block.
    let tail = stream.take(stream.remaining())?;
    ensure!(
        tail.len() <= 16 && tail.iter().all(|&byte| byte == 0),
        "{} bytes after the class attributes are not zero padding",
        tail.len()
    );

    let mut bytes = Vec::with_capacity(
        16 + encoded_pool.len() + hierarchy.len() + fields.len() + methods.len() + attributes.len(),
    );
    bytes.extend_from_slice(&0xcafe_babe_u32.to_be_bytes());
    bytes.extend_from_slice(&minor.to_be_bytes());
    bytes.extend_from_slice(&major.to_be_bytes());
    bytes.extend_from_slice(&encoded_pool);
    bytes.extend_from_slice(&hierarchy);
    bytes.extend_from_slice(&fields);
    bytes.extend_from_slice(&methods);
    bytes.extend_from_slice(&attributes);

    let name =
        String::from_utf8(name).map_err(|_| Error::Record("class name is not UTF-8".to_owned()))?;
    Ok(Class { name, bytes })
}

/// `constant_pool_count`, major and minor version from the E629 header.
fn header(record: &Record, format: &Format) -> Result<(usize, u16, u16)> {
    let scalars = &record.scalars;
    if scalars.len() < 8 || !scalars.starts_with(&RECORD_MAGIC) {
        return Err(Error::RecordHeader);
    }

    let word = |at: usize| u16::from_be_bytes([scalars[at], scalars[at + 1]]);
    let major = format.header.major.apply16(word(2));
    let minor = format.header.minor.apply16(word(4));
    let count = format.header.pool_count.apply16(word(6));

    // The game's JDK loads class files 45.0 to 53.0; from 50 on the minor version is 0.
    ensure!(
        (45..=53).contains(&major) && (major < 50 || minor == 0),
        "class version {major}.{minor} is not supported"
    );
    ensure!(count >= 1, "constant pool count is 0");

    Ok((usize::from(count), major, minor))
}

// ---------------------------------------------------------------- class header

/// Read the header after the pool: (class name, standard bytes from access flags to interfaces).
fn class_layout(
    stream: &mut Stream,
    pool: &Pool,
    tables: &Tables,
    format: &Format,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let class = &format.class;

    let header = stream.take(8)?;
    let [flags, interface_word, this_word, super_word] =
        [0, 2, 4, 6].map(|at| u16::from_be_bytes([header[at], header[at + 1]]));

    let at = stream.cursor + class.hierarchy.offset;
    stream.substitute(at, class.hierarchy.width, &tables.hierarchy);

    // this_class is always constant pool entry 2; the word only marks the layout.
    ensure!(
        this_word == class.this_word,
        "class header word {this_word:#06x} is not {:#06x}",
        class.this_word
    );

    let interface_low = class.interface_word & 0xff;
    ensure!(
        interface_word & 0xff == interface_low && interface_word >= class.interface_word,
        "interface word {interface_word:#06x} does not count interfaces from {:#06x}",
        class.interface_word
    );
    let interface_count = (interface_word - class.interface_word) >> 8;

    let name = pool.utf8(pool.class(2)?)?.to_vec();
    let super_index = if name == b"java/lang/Object" {
        0
    } else {
        let index = class.super_index.apply16(super_word);
        pool.check(index, pool::CLASS)?;
        index
    };

    let mut bytes = Vec::new();
    for value in [class.flags.apply16(flags), 2, super_index, interface_count] {
        bytes.extend_from_slice(&value.to_be_bytes());
    }

    for _ in 0..interface_count {
        let index = class.interface.apply16(stream.word()?);
        pool.check(index, pool::CLASS)?;
        bytes.extend_from_slice(&index.to_be_bytes());
    }

    Ok((name, bytes))
}

// ---------------------------------------------------------------- fields and methods

/// Access flags a field may have (JVM spec, table 4.5-A).
pub(crate) const FIELD_FLAGS: u16 = 0x50df;

fn fields(stream: &mut Stream, pool: &Pool, format: &Format) -> Result<Vec<u8>> {
    let fields = &format.fields;
    let count = fields.count.apply16(stream.word()?);

    let mut bytes = count.to_be_bytes().to_vec();
    let mut seen = HashSet::new();

    for _ in 0..count {
        let words = stream.take(6)?;
        let swap = fields.swap;
        stream.swap(
            stream.cursor + swap.offset,
            swap.left,
            swap.right,
            swap.width,
        );
        let access = stream.word()?;

        let [attributes, descriptor, name] =
            [0, 2, 4].map(|at| u16::from_be_bytes([words[at], words[at + 1]]));
        let attributes = fields.attributes.apply16(attributes);
        let descriptor = fields.descriptor.apply16(descriptor);
        let name = fields.name.apply16(name);

        pool.check(descriptor, pool::UTF8)?;
        pool.check(name, pool::UTF8)?;
        ensure!(
            seen.insert((name, descriptor)),
            "field {name} {descriptor} is declared twice"
        );

        let flags = fields.access.apply16(access) & FIELD_FLAGS;
        for value in [flags, name, descriptor, attributes] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }

        attributes::field(stream, pool, format, attributes, descriptor, &mut bytes)?;
    }

    Ok(bytes)
}

fn methods(stream: &mut Stream, pool: &Pool, format: &Format) -> Result<Vec<u8>> {
    let methods = &format.methods;
    let count = methods.count.apply16(stream.word()?);

    let mut bytes = count.to_be_bytes().to_vec();
    let mut seen = HashSet::new();

    for _ in 0..count {
        let header = stream.take(8)?;
        stream.xor(stream.cursor + methods.xor.offset, &methods.xor.bytes);

        let [attributes, descriptor, flags, name] =
            [0, 2, 4, 6].map(|at| u16::from_be_bytes([header[at], header[at + 1]]));
        let attributes = methods.attributes.apply16(attributes);
        let descriptor = methods.descriptor.apply16(descriptor);
        let flags = methods.flags.apply16(flags);
        let name = methods.name.apply16(name);

        pool.check(name, pool::UTF8)?;
        pool.check(descriptor, pool::UTF8)?;
        ensure!(
            seen.insert((name, descriptor)),
            "method {name} {descriptor} is declared twice"
        );

        for value in [flags, name, descriptor, attributes] {
            bytes.extend_from_slice(&value.to_be_bytes());
        }

        let has_code = attributes::method(stream, pool, format, attributes, flags, &mut bytes)?;
        ensure!(
            flags & attributes::NO_CODE_FLAGS != 0 || has_code,
            "method {name} {descriptor} has no Code attribute"
        );
    }

    Ok(bytes)
}

// ---------------------------------------------------------------- stream

/// The decrypted stream, read through the scalar layer.
///
/// Byte `i` of the output depends on stream bytes `i`, `i + 1` and `i + 2`, so the
/// stream itself is kept and changed in place, and scalars are made on reading.
pub(crate) struct Stream {
    raw: Vec<u8>,
    table: [u8; 16],

    /// Position of the next byte to read. Reading starts after the 8-byte header.
    pub cursor: usize,
}

impl Stream {
    fn new(raw: &[u8], table: [u8; 16]) -> Self {
        Self {
            raw: raw.to_vec(),
            table,
            cursor: 8,
        }
    }

    /// Readable bytes left: the last two stream bytes only feed the scalars before them.
    pub fn remaining(&self) -> usize {
        self.raw.len().saturating_sub(2).saturating_sub(self.cursor)
    }

    pub fn take_into(&mut self, size: usize, out: &mut Vec<u8>) -> Result<()> {
        ensure!(
            size <= self.remaining(),
            "record ends: {size} bytes needed at {}, {} left",
            self.cursor,
            self.remaining()
        );

        let (start, end) = (self.cursor, self.cursor + size);
        out.reserve(size);
        for index in start..end {
            let mask = self.table[(index + 2 + usize::from(self.raw[index + 1])) & 0x0f];
            out.push(self.raw[index].rotate_left(5) ^ self.raw[index + 2] ^ mask);
        }

        self.cursor = end;
        Ok(())
    }

    pub fn take(&mut self, size: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(size);
        self.take_into(size, &mut out)?;
        Ok(out)
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn word(&mut self) -> Result<u16> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    pub fn u32(&mut self) -> Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    /// Xor the stream at `start`; nothing happens when the mask does not fit.
    pub fn xor(&mut self, start: usize, mask: &[u8]) {
        if let Some(window) = self.raw.get_mut(start..start + mask.len()) {
            for (byte, mask) in window.iter_mut().zip(mask) {
                *byte ^= mask;
            }
        }
    }

    /// Swap two ranges at `start + left` and `start + right`; nothing happens when they do not fit.
    pub fn swap(&mut self, start: usize, left: usize, right: usize, width: usize) {
        let (left, right) = (start + left, start + right);
        if left + width <= right && right + width <= self.raw.len() {
            let (head, tail) = self.raw.split_at_mut(right);
            head[left..left + width].swap_with_slice(&mut tail[..width]);
        }
    }

    /// Replace `width` bytes at `start` through `table`; nothing happens when they do not fit.
    pub fn substitute(&mut self, start: usize, width: usize, table: &[u8; 256]) {
        if let Some(window) = self.raw.get_mut(start..start + width) {
            for byte in window {
                *byte = table[usize::from(*byte)];
            }
        }
    }
}
