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
//!                 "hierarchy": "<hex>" } }
//! ```
//!
//! Loading checks every table, so a broken file fails here and not in the middle
//! of decoding.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::{Error, Result};

/// Version of the file layout this code reads.
pub const FORMAT: u64 = 1;

/// All tables of one `jvm.dll` build.
#[derive(Debug, Clone)]
pub struct Tables {
    /// SHA-256 of the `jvm.dll` these tables were taken from, in lowercase hex.
    pub jvm_sha256: String,

    /// Tables of the record cipher.
    pub cipher: CipherTables,

    /// Byte substitutions of the class parser, by constant pool tag and variant.
    pub substitutions: BTreeMap<ParserKey, Substitution>,

    /// Byte substitution of the class header (super class and interfaces).
    pub hierarchy: [u8; 256],
}

/// Tables of the record cipher, an AES-like block cipher with the game's own tables.
#[derive(Debug, Clone)]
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

/// A byte substitution the class parser applies to `width` bytes at `offset`.
#[derive(Debug, Clone)]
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

        let tables = Self {
            jvm_sha256: raw.jvm_sha256,
            cipher,
            substitutions,
            hierarchy: bytes("hierarchy", &raw.hierarchy)?,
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
                let name = format!("substitutions.{:02x}{:02x}", key.tag, key.variant);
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

#[derive(Deserialize)]
struct RawTables {
    format: u64,
    jvm_sha256: String,
    cipher: RawCipher,
    substitutions: BTreeMap<String, RawSubstitution>,
    hierarchy: String,
}

#[derive(Deserialize)]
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

#[derive(Deserialize)]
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
