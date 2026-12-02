//! Archives that hold records: `classes.jar`, `libs.jar` (zip) and `lib/modules` (jimage).
//!
//! Both kinds are read the same way: list the entry names, read an entry's bytes.
//! A record entry is named by 32 lowercase hex digits (`md5(class name + salt)`);
//! everything else (`strings.dat`, plain resources) is a normal entry.
//!
//! The whole file is read into memory once. Reads take `&self`, so one
//! container can be shared between threads.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::Arc;

use zip::ZipArchive;

use crate::cipher::{Cipher, Record};
use crate::{Error, Result};

/// First four bytes of a jimage, little-endian.
const JIMAGE_MAGIC: u32 = 0xcafe_dada;

/// An opened archive.
#[derive(Debug, Clone)]
pub struct Container {
    kind: Kind,
}

#[derive(Debug, Clone)]
enum Kind {
    Zip(ZipArchive<Cursor<Bytes>>),
    JImage(JImage),
}

impl Container {
    /// Open a jar or a jimage, recognised by its first bytes.
    ///
    /// # Errors
    ///
    /// The file cannot be read or is neither a valid zip nor a valid jimage.
    pub fn open(path: &Path) -> Result<Self> {
        let data = fs::read(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;

        Self::from_bytes(data)
    }

    /// Open a jar or a jimage already in memory.
    ///
    /// # Errors
    ///
    /// The bytes are neither a valid zip nor a valid jimage.
    pub fn from_bytes(data: Vec<u8>) -> Result<Self> {
        let data = Bytes(Arc::from(data));

        let kind = if data.0.get(..4) == Some(&JIMAGE_MAGIC.to_le_bytes()) {
            Kind::JImage(JImage::parse(data)?)
        } else {
            Kind::Zip(ZipArchive::new(Cursor::new(data)).map_err(|error| zip_error(&error))?)
        };

        Ok(Self { kind })
    }

    /// Every entry name, sorted.
    ///
    /// # Errors
    ///
    /// A zip entry name cannot be decoded.
    pub fn names(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = match &self.kind {
            Kind::Zip(archive) => archive
                .file_names()
                .map(|name| name.map(Cow::into_owned).map_err(|error| zip_error(&error)))
                .collect::<Result<_>>()?,

            Kind::JImage(image) => image.entries.keys().cloned().collect(),
        };

        names.sort();
        Ok(names)
    }

    /// Names of the record entries (32 lowercase hex digits), sorted.
    ///
    /// # Errors
    ///
    /// A zip entry name cannot be decoded.
    pub fn record_names(&self) -> Result<Vec<String>> {
        let mut names = self.names()?;
        names.retain(|name| is_record_name(name));

        Ok(names)
    }

    /// Bytes of an entry.
    ///
    /// # Errors
    ///
    /// The entry does not exist or cannot be decompressed.
    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        match &self.kind {
            Kind::Zip(archive) => {
                // A clone shares the parsed directory and the bytes; it only has its own cursor.
                let mut archive = archive.clone();
                let mut file = archive.by_name(name).map_err(|error| match error {
                    zip::result::ZipError::FileNotFound => Error::MissingEntry(name.to_owned()),
                    other => zip_error(&other),
                })?;

                let mut data = Vec::with_capacity(usize::try_from(file.size()).unwrap_or(0));
                file.read_to_end(&mut data)
                    .map_err(|error| Error::Archive(format!("{name}: {error}")))?;
                Ok(data)
            }

            Kind::JImage(image) => image.read(name),
        }
    }

    /// Read and decrypt a record.
    ///
    /// `iv` is usually [`Cipher::iv`] of the entry name itself. Variants of a class
    /// family are the exception: their IV comes from the family's class name.
    ///
    /// # Errors
    ///
    /// The entry cannot be read or does not decrypt to a class record.
    pub fn read_record(&self, cipher: &Cipher, name: &str, iv: &[u8; 16]) -> Result<Record> {
        let encrypted = self.read(name)?;

        cipher.decrypt_record(&encrypted, iv)
    }
}

/// True for 32 lowercase hex digits, the name of a record entry.
#[must_use]
pub fn is_record_name(name: &str) -> bool {
    name.len() == 32
        && name
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

// ---------------------------------------------------------------- jimage

/// A JDK 9+ jimage (`lib/modules`).
///
/// The game's JDK classes are records named like the ones in `classes.jar`, so
/// `jimage list` does not show them: their location has no package path. The
/// `.class` locations beside them are empty stubs, encrypted copies of records
/// and one plain `module-info` per module; they are skipped.
#[derive(Debug, Clone)]
struct JImage {
    data: Bytes,

    /// Entry name → (start, size) in `data`.
    entries: BTreeMap<String, (usize, usize)>,
}

/// Location attribute kinds, in the order the format numbers them.
#[derive(Default)]
struct Location {
    module: u64,
    parent: u64,
    base: u64,
    extension: u64,
    offset: u64,
    compressed: u64,
    size: u64,
}

impl JImage {
    fn parse(data: Bytes) -> Result<Self> {
        let bytes = &data.0;

        // Header: magic, version, flags, resource count, table length, locations size, strings size.
        let header: [u32; 7] = std::array::from_fn(|index| read_u32(bytes, index * 4).unwrap_or(0));
        let [
            magic,
            version,
            _,
            _,
            table_length,
            locations_size,
            strings_size,
        ] = header;
        if magic != JIMAGE_MAGIC || version >> 16 != 1 || bytes.len() < 28 {
            return Err(Error::Archive("not a version 1 jimage".to_owned()));
        }

        // After the header: redirect table, offsets table, locations, strings, resources.
        let table_length = to_usize(table_length);
        let offsets = 28 + 4 * table_length;
        let locations = offsets + 4 * table_length;
        let strings = locations + to_usize(locations_size);
        let resources = strings + to_usize(strings_size);

        let layout = Layout {
            bytes,
            locations,
            strings,
            resources,
        };
        let mut entries = BTreeMap::new();

        for index in 0..table_length {
            let location_offset = read_u32(bytes, offsets + 4 * index).ok_or_else(truncated)?;
            let location = layout.location(to_usize(location_offset))?;

            if let Some((name, start, size)) = layout.entry(&location)? {
                entries.insert(name, (start, size));
            }
        }

        Ok(Self { data, entries })
    }

    fn read(&self, name: &str) -> Result<Vec<u8>> {
        let &(start, size) = self
            .entries
            .get(name)
            .ok_or_else(|| Error::MissingEntry(name.to_owned()))?;

        self.data
            .0
            .get(start..start + size)
            .map(<[u8]>::to_vec)
            .ok_or_else(truncated)
    }
}

/// Where the parts of a jimage start.
struct Layout<'a> {
    bytes: &'a [u8],
    locations: usize,
    strings: usize,
    resources: usize,
}

impl Layout<'_> {
    /// Read the attributes of one location.
    ///
    /// Each attribute is one byte (kind in the high 5 bits, value width - 1 in the
    /// low 3 bits) followed by a big-endian value; kind 0 ends the list.
    fn location(&self, offset: usize) -> Result<Location> {
        let mut location = Location::default();
        let mut cursor = self.locations + offset;

        loop {
            let byte = *self.bytes.get(cursor).ok_or_else(truncated)?;
            let kind = byte >> 3;
            if kind == 0 {
                return Ok(location);
            }

            let width = usize::from(byte & 7) + 1;
            let value_bytes = self
                .bytes
                .get(cursor + 1..cursor + 1 + width)
                .ok_or_else(truncated)?;
            let value = value_bytes
                .iter()
                .fold(0u64, |value, &byte| value << 8 | u64::from(byte));

            match kind {
                1 => location.module = value,
                2 => location.parent = value,
                3 => location.base = value,
                4 => location.extension = value,
                5 => location.offset = value,
                6 => location.compressed = value,
                7 => location.size = value,
                _ => {}
            }

            cursor += 1 + width;
        }
    }

    /// (entry name, start, size) of a location, or `None` for what is skipped.
    fn entry(&self, location: &Location) -> Result<Option<(String, usize, usize)>> {
        if location.compressed != 0 {
            return Err(Error::Archive(
                "compressed jimage resources are not supported".to_owned(),
            ));
        }

        let module = self.string(location.module)?;
        let parent = self.string(location.parent)?;
        let base = self.string(location.base)?;
        let extension = self.string(location.extension)?;

        // The image's own directory index, not a resource.
        if module == "modules" || module == "packages" {
            return Ok(None);
        }

        // Stubs, encrypted copies and module-info classes: see the type comment.
        if extension == "class" {
            return Ok(None);
        }

        let name = if parent.is_empty() && extension.is_empty() && is_record_name(base) {
            base.to_owned()
        } else {
            let file = if extension.is_empty() {
                base.to_owned()
            } else {
                format!("{base}.{extension}")
            };

            [module, parent, &file]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("/")
        };

        let start = self.resources + to_usize_u64(location.offset)?;
        Ok(Some((name, start, to_usize_u64(location.size)?)))
    }

    /// A zero-terminated UTF-8 string from the strings table.
    fn string(&self, offset: u64) -> Result<&str> {
        let start = self.strings + to_usize_u64(offset)?;
        let tail = self.bytes.get(start..).ok_or_else(truncated)?;
        let end = tail
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(truncated)?;

        std::str::from_utf8(&tail[..end])
            .map_err(|_| Error::Archive("jimage string is not UTF-8".to_owned()))
    }
}

// ---------------------------------------------------------------- helpers

/// The file bytes, shared by every clone of a container.
#[derive(Debug, Clone)]
struct Bytes(Arc<[u8]>);

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let word = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([word[0], word[1], word[2], word[3]]))
}

fn to_usize(value: u32) -> usize {
    usize::try_from(value).expect("u32 fits in usize on 64-bit Windows")
}

fn to_usize_u64(value: u64) -> Result<usize> {
    usize::try_from(value).map_err(|_| truncated())
}

fn truncated() -> Error {
    Error::Archive("truncated jimage".to_owned())
}

fn zip_error(error: &zip::result::ZipError) -> Error {
    Error::Archive(error.to_string())
}
