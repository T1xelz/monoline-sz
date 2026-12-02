//! Tables of one `jvm.dll` build.
//!
//! The record cipher and the class parser of the game use tables that live in
//! `jvm.dll`. They are taken once per build (from the running game or a dump of
//! `jvm.dll`) and saved to `data/jvm-tables.json` under the SHA-256 of `jvm.dll`:
//!
//! ```json
//! { "<sha256>": { "format": 1, "jvm_sha256": "<sha256>",
//!                 "cipher": { "salt": "<hex>", ... },
//!                 "substitutions": { "6976": { "offset": 297, "width": 8, "table": "<hex>" }, ... },
//!                 "hierarchy": "<hex>",
//!                 "locations": { "cipher.salt": "0x3d40d00", ... } } }
//! ```
//!
//! `locations` says where each table lies in `jvm.dll` (offset from its start),
//! so that [`Tables::read`] can take them again from the game or a dump.
//!
//! Loading checks every table, so a broken file fails here and not in the middle
//! of decoding.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Version of the file layout this code reads.
pub const FORMAT: u64 = 1;

/// All tables of one `jvm.dll` build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tables {
    /// SHA-256 of the `jvm.dll` these tables were taken from, in lowercase hex.
    pub jvm_sha256: String,

    /// Tables of the record cipher.
    pub cipher: CipherTables,

    /// Byte substitutions of the class parser, by constant pool tag and variant.
    pub substitutions: BTreeMap<ParserKey, Substitution>,

    /// Byte substitution of the class header (super class and interfaces).
    pub hierarchy: [u8; 256],

    /// Offset of each table from the start of `jvm.dll`, by table name
    /// (`cipher.salt`, `substitutions.6976`, `hierarchy`). Empty when unknown.
    pub locations: BTreeMap<String, u32>,
}

/// Tables of the record cipher, an AES-like block cipher with the game's own tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CipherTables {
    /// Appended to the class name before hashing it into the entry name.
    pub salt: [u8; 16],

    /// Cipher key, expanded into round keys.
    pub key: [u8; 16],

    /// Round constants of the key expansion.
    pub round_constants: [u8; 11],

    /// S-box and its inverse.
    pub substitution: [u8; 256],
    pub inverse_substitution: [u8; 256],

    /// Logarithms and powers in GF(2^8), for the column mixing.
    pub field_logarithms: [u8; 256],
    pub field_exponents: [u8; 256],

    /// Table of the scalar layer.
    pub stream_table: [u8; 16],
}

/// Constant pool tag and variant byte that select a parser substitution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ParserKey {
    pub tag: u8,
    pub variant: u8,
}

/// `6976`: tag and variant in hex, as the tables file names them.
impl std::fmt::Display for ParserKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:02x}{:02x}", self.tag, self.variant)
    }
}

/// A byte substitution the class parser applies to `width` bytes at `offset`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Substitution {
    pub offset: u16,
    pub width: u8,
    pub table: [u8; 256],
}

impl Tables {
    /// Load the tables of one `jvm.dll` build.
    ///
    /// # Errors
    ///
    /// The file cannot be read, is not a valid tables file, or has no tables for this build.
    pub fn load(path: &Path, jvm_sha256: &str) -> Result<Self> {
        let mut all = Self::load_all(path)?;

        all.remove(jvm_sha256)
            .ok_or_else(|| Error::UnknownBuild(jvm_sha256.to_owned()))
    }

    /// Load the tables of every build saved in the file, by `jvm.dll` SHA-256.
    ///
    /// # Errors
    ///
    /// The file cannot be read or any of its tables is invalid.
    pub fn load_all(path: &Path) -> Result<BTreeMap<String, Self>> {
        let text = fs::read_to_string(path).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })?;

        let raw: BTreeMap<String, RawTables> =
            serde_json::from_str(&text).map_err(|source| Error::Json {
                path: path.to_owned(),
                source,
            })?;

        raw.into_values()
            .map(|raw| {
                let tables = Self::from_raw(raw)?;
                Ok((tables.jvm_sha256.clone(), tables))
            })
            .collect()
    }

    /// Read the tables of a build from its `jvm.dll`, at the locations `layout` gives.
    ///
    /// `layout` is usually the saved tables of the same build; the parser offsets
    /// and widths of the substitutions come from it too. `read(rva, length)`
    /// reads `jvm.dll` from the running game or from a dump.
    ///
    /// # Errors
    ///
    /// A location is missing or unreadable, or the tables read do not hold together.
    pub fn read(
        jvm_sha256: &str,
        layout: &Self,
        mut read: impl FnMut(u32, usize) -> std::result::Result<Vec<u8>, String>,
    ) -> Result<Self> {
        let mut take = |name: &str, length: usize| -> Result<String> {
            let rva = *layout
                .locations
                .get(name)
                .ok_or_else(|| invalid(name, "has no saved location"))?;
            let data = read(rva, length)
                .map_err(|problem| invalid(name, format!("at {rva:#x}: {problem}")))?;
            Ok(hex::encode(data))
        };

        let cipher = RawCipher {
            salt: take("cipher.salt", 16)?,
            key: take("cipher.key", 16)?,
            round_constants: take("cipher.round_constants", 11)?,
            substitution: take("cipher.substitution", 256)?,
            inverse_substitution: take("cipher.inverse_substitution", 256)?,
            field_logarithms: take("cipher.field_logarithms", 256)?,
            field_exponents: take("cipher.field_exponents", 256)?,
            stream_table: take("cipher.stream_table", 16)?,
        };

        let mut substitutions = BTreeMap::new();
        for (key, substitution) in &layout.substitutions {
            let key = key.to_string();
            let table = take(&format!("substitutions.{key}"), 256)?;
            substitutions.insert(
                key,
                RawSubstitution {
                    offset: substitution.offset,
                    width: substitution.width,
                    table,
                },
            );
        }

        let hierarchy = take("hierarchy", 256)?;
        let mut raw = layout.to_raw();
        jvm_sha256.clone_into(&mut raw.jvm_sha256);
        raw.cipher = cipher;
        raw.substitutions = substitutions;
        raw.hierarchy = hierarchy;

        Self::from_raw(raw)
    }

    /// Save into the tables file next to the other builds, replacing this build.
    ///
    /// # Errors
    ///
    /// The file cannot be read or written, or is not a tables file.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut all: BTreeMap<String, serde_json::Value> = match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|source| Error::Json {
                path: path.to_owned(),
                source,
            })?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(source) => {
                return Err(Error::Io {
                    path: path.to_owned(),
                    source,
                });
            }
        };

        let json_error = |source| Error::Json {
            path: path.to_owned(),
            source,
        };
        all.insert(
            self.jvm_sha256.clone(),
            serde_json::to_value(self.to_raw()).map_err(json_error)?,
        );

        let text = serde_json::to_string_pretty(&all).map_err(json_error)? + "\n";

        fs::write(path, text).map_err(|source| Error::Io {
            path: path.to_owned(),
            source,
        })
    }

    fn to_raw(&self) -> RawTables {
        let cipher = &self.cipher;

        RawTables {
            format: FORMAT,
            jvm_sha256: self.jvm_sha256.clone(),
            cipher: RawCipher {
                salt: hex::encode(cipher.salt),
                key: hex::encode(cipher.key),
                round_constants: hex::encode(cipher.round_constants),
                substitution: hex::encode(cipher.substitution),
                inverse_substitution: hex::encode(cipher.inverse_substitution),
                field_logarithms: hex::encode(cipher.field_logarithms),
                field_exponents: hex::encode(cipher.field_exponents),
                stream_table: hex::encode(cipher.stream_table),
            },
            substitutions: self
                .substitutions
                .iter()
                .map(|(key, substitution)| {
                    let raw = RawSubstitution {
                        offset: substitution.offset,
                        width: substitution.width,
                        table: hex::encode(substitution.table),
                    };
                    (key.to_string(), raw)
                })
                .collect(),
            hierarchy: hex::encode(self.hierarchy),
            locations: self
                .locations
                .iter()
                .map(|(name, rva)| (name.clone(), format!("{rva:#x}")))
                .collect(),
        }
    }

    fn from_raw(raw: RawTables) -> Result<Self> {
        if raw.format != FORMAT {
            return Err(Error::TablesFormat(raw.format));
        }

        let cipher = CipherTables {
            salt: bytes("cipher.salt", &raw.cipher.salt)?,
            key: bytes("cipher.key", &raw.cipher.key)?,
            round_constants: bytes("cipher.round_constants", &raw.cipher.round_constants)?,
            substitution: bytes("cipher.substitution", &raw.cipher.substitution)?,
            inverse_substitution: bytes(
                "cipher.inverse_substitution",
                &raw.cipher.inverse_substitution,
            )?,
            field_logarithms: bytes("cipher.field_logarithms", &raw.cipher.field_logarithms)?,
            field_exponents: bytes("cipher.field_exponents", &raw.cipher.field_exponents)?,
            stream_table: bytes("cipher.stream_table", &raw.cipher.stream_table)?,
        };

        let mut substitutions = BTreeMap::new();
        for (key, value) in raw.substitutions {
            let name = format!("substitutions.{key}");
            let substitution = Substitution {
                offset: value.offset,
                width: value.width,
                table: bytes(&name, &value.table)?,
            };
            substitutions.insert(parser_key(&name, &key)?, substitution);
        }

        let mut locations = BTreeMap::new();
        for (name, text) in &raw.locations {
            let rva = text
                .strip_prefix("0x")
                .and_then(|digits| u32::from_str_radix(digits, 16).ok())
                .ok_or_else(|| {
                    invalid(
                        &format!("locations.{name}"),
                        format!("{text:?} is not 0x-hex"),
                    )
                })?;
            locations.insert(name.clone(), rva);
        }

        let tables = Self {
            jvm_sha256: raw.jvm_sha256,
            cipher,
            substitutions,
            hierarchy: bytes("hierarchy", &raw.hierarchy)?,
            locations,
        };

        tables.check()?;
        Ok(tables)
    }

    /// Check the tables against each other: permutations, inverses, field tables.
    fn check(&self) -> Result<()> {
        let cipher = &self.cipher;

        if !is_permutation(&cipher.substitution) {
            return Err(invalid("cipher.substitution", "not a permutation"));
        }

        let inverse_matches = (0..=255u8).all(|value| {
            cipher.inverse_substitution[usize::from(cipher.substitution[usize::from(value)])]
                == value
        });
        if !inverse_matches {
            return Err(invalid(
                "cipher.inverse_substitution",
                "not the inverse of the S-box",
            ));
        }

        let field_matches = (1..=255u8).all(|value| {
            cipher.field_exponents[usize::from(cipher.field_logarithms[usize::from(value)])]
                == value
        });
        if !field_matches {
            return Err(invalid(
                "cipher.field_exponents",
                "does not match field_logarithms",
            ));
        }

        for (key, substitution) in &self.substitutions {
            if !is_permutation(&substitution.table) {
                let name = format!("substitutions.{key}");
                return Err(invalid(&name, "not a permutation"));
            }
        }

        if !is_permutation(&self.hierarchy) {
            return Err(invalid("hierarchy", "not a permutation"));
        }

        Ok(())
    }
}

// ---------------------------------------------------------------- file layout

#[derive(Deserialize, Serialize)]
struct RawTables {
    format: u64,
    jvm_sha256: String,
    cipher: RawCipher,
    substitutions: BTreeMap<String, RawSubstitution>,
    hierarchy: String,
    #[serde(default)]
    locations: BTreeMap<String, String>,
}

#[derive(Deserialize, Serialize)]
struct RawCipher {
    salt: String,
    key: String,
    round_constants: String,
    substitution: String,
    inverse_substitution: String,
    field_logarithms: String,
    field_exponents: String,
    stream_table: String,
}

#[derive(Deserialize, Serialize)]
struct RawSubstitution {
    offset: u16,
    width: u8,
    table: String,
}

// ---------------------------------------------------------------- helpers

/// Hex text of exactly `N` bytes.
fn bytes<const N: usize>(name: &str, text: &str) -> Result<[u8; N]> {
    let data = hex::decode(text).map_err(|error| invalid(name, format!("not hex: {error}")))?;

    data.try_into()
        .map_err(|data: Vec<u8>| invalid(name, format!("{} bytes, expected {N}", data.len())))
}

/// `"6976"` → tag 0x69, variant 0x76.
fn parser_key(name: &str, text: &str) -> Result<ParserKey> {
    let [tag, variant] = bytes::<2>(name, text)?;
    Ok(ParserKey { tag, variant })
}

fn is_permutation(table: &[u8; 256]) -> bool {
    let mut seen = [false; 256];
    table
        .iter()
        .all(|&value| !std::mem::replace(&mut seen[usize::from(value)], true))
}

fn invalid(name: &str, problem: impl Into<String>) -> Error {
    Error::InvalidTable {
        name: name.to_owned(),
        problem: problem.into(),
    }
}
