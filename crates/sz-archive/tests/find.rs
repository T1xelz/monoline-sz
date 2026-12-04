//! `find::cipher` on a made-up module: the saved cipher tables of the known
//! build placed among random bytes, records encrypted with them. Every table
//! must be found, at its place, from the bytes and the records alone.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use sz_archive::find::{self, Clues, Region, Sample};
use sz_archive::{Cipher, Tables};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";
const MODULE_RVA: u32 = 0x10_0000;
const KNOWN_NAMES: [&str; 2] = ["org/lwjgl/Version", "kotlin/Unit"];

fn tables() -> Tables {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/jvm-tables.json");
    Tables::load(&path, JVM_SHA256).expect("saved tables load")
}

/// xorshift: the same "random" filler every run.
fn filler(length: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    (0..length)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
        })
        .collect()
}

#[test]
fn every_cipher_table_is_found_in_place() {
    let saved = tables().cipher;
    let mut bytes = filler(0x4000);
    let mut place = |offset: usize, table: &[u8]| {
        bytes[offset..offset + table.len()].copy_from_slice(table);
        MODULE_RVA + u32::try_from(offset).unwrap()
    };
    let expected = BTreeMap::from([
        (
            "cipher.substitution".to_owned(),
            place(0x1000, &saved.substitution),
        ),
        (
            "cipher.inverse_substitution".to_owned(),
            place(0x1100, &saved.inverse_substitution),
        ),
        (
            "cipher.field_logarithms".to_owned(),
            place(0x1200, &saved.field_logarithms),
        ),
        (
            "cipher.field_exponents".to_owned(),
            place(0x1300, &saved.field_exponents),
        ),
        (
            "cipher.round_constants".to_owned(),
            place(0x1408, &saved.round_constants),
        ),
        ("cipher.key".to_owned(), place(0x1500, &saved.key)),
        (
            "cipher.stream_table".to_owned(),
            place(0x1600, &saved.stream_table),
        ),
        ("cipher.salt".to_owned(), place(0x1700, &saved.salt)),
    ]);

    // Records as the client holds them: an E629 header, encrypted under their own IV.
    let cipher = Cipher::new(&saved).unwrap();
    let samples: Vec<Sample> = (0u8..128)
        .map(|index| {
            let iv = std::array::from_fn(|at| {
                index
                    .wrapping_mul(31)
                    .wrapping_add(u8::try_from(at).unwrap())
            });
            let scalars = [0xe6, 0x29, index, 1, 2, 3, 4, 5, index ^ 0x5a];
            let stream = cipher.encode_scalars(&scalars).unwrap();
            let encrypted = cipher.encrypt(&stream, &iv).unwrap();
            Sample {
                iv,
                block: *encrypted.first_chunk().unwrap(),
            }
        })
        .collect();
    let entry_names: HashSet<String> = KNOWN_NAMES
        .iter()
        .map(|name| cipher.entry_name(name))
        .collect();

    let regions = [Region {
        rva: MODULE_RVA,
        bytes,
    }];
    let clues = Clues {
        samples: &samples,
        entry_names: &entry_names,
        known_names: &KNOWN_NAMES,
    };
    let found = find::cipher(&regions, &clues).unwrap();

    assert_eq!(found.cipher, saved);
    assert_eq!(found.locations, expected);
}
