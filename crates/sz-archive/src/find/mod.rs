//! Find the tables of a `jvm.dll` build in its memory, without saved locations.
//!
//! The tables are recognised by what they are (docs/data-discovery.md, 7a):
//!
//! - S-box and inverse: two 256-byte permutations that undo each other;
//! - logarithms and powers of GF(2^8): `exponents[logarithms[x]] = x`;
//! - round constants: the powers of two;
//! - key and stream table: the key that decrypts every sample record into the
//!   E629 header pins the stream table down as it goes;
//! - salt: `md5(name + salt)` names client entries for known class names;
//! - parser substitutions: the remaining permutations, placed by [`parser::assign`].
//!
//! Every combination of candidates is tried; exactly one must fit.

mod cipher_search;
pub mod parser;
mod scan;

use std::collections::{BTreeMap, HashSet};

use crate::cipher::Cipher;
use crate::tables::CipherTables;
use crate::{Error, Result};

pub use scan::Table;

/// Bytes of `jvm.dll` from `rva` on: one section, from the game or a dump.
pub struct Region {
    pub rva: u32,
    pub bytes: Vec<u8>,
}

/// The first encrypted block of a record and its IV.
pub struct Sample {
    pub iv: [u8; 16],
    pub block: [u8; 16],
}

/// What the client tells about its tables.
pub struct Clues<'a> {
    /// Records to try keys on; 64 or more.
    pub samples: &'a [Sample],

    /// Entry names of every container of the client.
    pub entry_names: &'a HashSet<String>,

    /// Class names the client is known to hold (library classes).
    pub known_names: &'a [&'a str],
}

/// The cipher tables, where each lies, and the permutations left for the parser.
pub struct Found {
    pub cipher: CipherTables,
    pub locations: BTreeMap<String, u32>,
    pub permutations: Vec<Table>,
}

/// Find the cipher tables in `regions`.
///
/// # Errors
///
/// No combination of candidates, or more than one, decrypts the samples.
pub fn cipher(regions: &[Region], clues: &Clues) -> Result<Found> {
    let permutations = scan::permutations(regions);
    let inverse_pairs = scan::inverse_pairs(&permutations);
    let field_pairs = scan::field_pairs(regions);
    let round_constants = scan::round_constants(regions);
    let blocks = scan::random_blocks(regions);

    let mut matches = Vec::new();
    for &(forward, backward) in &inverse_pairs {
        for &(logarithms, exponents) in &field_pairs {
            for &(constants_rva, constants) in &round_constants {
                let tables = CipherTables {
                    salt: [0; 16],
                    key: [0; 16],
                    round_constants: constants,
                    substitution: forward.1,
                    inverse_substitution: backward.1,
                    field_logarithms: logarithms.1,
                    field_exponents: exponents.1,
                    stream_table: [0; 16],
                };
                // A field pair whose mixing matrix cannot be inverted is not the cipher's.
                let Ok(cipher) = Cipher::new(&tables) else {
                    continue;
                };

                for found in cipher_search::keys(&cipher, &constants, &blocks, clues.samples) {
                    let locations = BTreeMap::from([
                        ("cipher.substitution".to_owned(), forward.0),
                        ("cipher.inverse_substitution".to_owned(), backward.0),
                        ("cipher.field_logarithms".to_owned(), logarithms.0),
                        ("cipher.field_exponents".to_owned(), exponents.0),
                        ("cipher.round_constants".to_owned(), constants_rva),
                        ("cipher.key".to_owned(), found.rva),
                    ]);
                    matches.push((
                        CipherTables {
                            key: found.key,
                            stream_table: found.stream_table,
                            ..tables
                        },
                        locations,
                    ));
                }
            }
        }
    }

    let (mut cipher, mut locations) = only_one(matches, "cipher key", |found| found.0.clone())?;

    let stream_rva = scan::windows::<16>(regions)
        .find(|(_, block)| **block == cipher.stream_table)
        .map(|(rva, _)| rva)
        .ok_or_else(|| {
            missing(
                "cipher.stream_table",
                "the table the samples give is not in memory",
            )
        })?;
    locations.insert("cipher.stream_table".to_owned(), stream_rva);

    let salts = cipher_search::salts(&blocks, clues.known_names, clues.entry_names);
    let (salt_rva, salt) = only_one(salts, "salt", |found| found.1)?;
    cipher.salt = salt;
    locations.insert("cipher.salt".to_owned(), salt_rva);

    let cipher_tables = [cipher.substitution, cipher.inverse_substitution];
    let permutations = permutations
        .into_iter()
        .filter(|(_, table)| !cipher_tables.contains(table))
        .collect();

    Ok(Found {
        cipher,
        locations,
        permutations,
    })
}

/// The single distinct match; the same content found again (a copy elsewhere
/// in memory) counts once, at its first place.
fn only_one<T, K: PartialEq>(matches: Vec<T>, what: &str, content: impl Fn(&T) -> K) -> Result<T> {
    let mut distinct: Vec<T> = Vec::new();
    for found in matches {
        if !distinct.iter().any(|kept| content(kept) == content(&found)) {
            distinct.push(found);
        }
    }

    match distinct.len() {
        1 => Ok(distinct.remove(0)),
        0 => Err(missing(what, "no candidate fits")),
        count => Err(missing(what, &format!("{count} candidates fit"))),
    }
}

fn missing(name: &str, problem: &str) -> Error {
    Error::InvalidTable {
        name: name.to_owned(),
        problem: problem.to_owned(),
    }
}
