//! Key, stream table and salt: they look like any random bytes, so each
//! candidate is tried on real records.

use std::collections::HashSet;

use md5::{Digest, Md5};
use rayon::prelude::*;

use crate::cipher::{Cipher, RECORD_MAGIC};

use super::Sample;

/// A key that decrypts every sample into the E629 header, and the stream
/// table those samples pin down.
pub(super) struct KeyMatch {
    pub rva: u32,
    pub key: [u8; 16],
    pub stream_table: [u8; 16],
}

/// Try every candidate key. The scalar layer turns the first stream bytes
/// into the E629 magic with two entries of the stream table; with the right
/// key these entries agree across all samples, with a wrong one they clash
/// within a few records.
pub(super) fn keys(
    cipher: &Cipher,
    round_constants: &[u8; 11],
    candidates: &[(u32, [u8; 16])],
    samples: &[Sample],
) -> Vec<KeyMatch> {
    candidates
        .par_iter()
        .filter_map(|&(rva, key)| {
            let round_keys = cipher.round_keys(&key, round_constants);
            let mut table = [None; 16];

            for sample in samples {
                let plain = cipher.decrypt_block_with(&round_keys, &sample.block);
                let stream: [u8; 4] = std::array::from_fn(|index| plain[index] ^ sample.iv[index]);

                // scalar[i] = rotl(stream[i], 5) ^ stream[i + 2] ^ table[(i + 2 + stream[i + 1]) & 15]
                for index in 0..2 {
                    let slot = (index + 2 + usize::from(stream[index + 1])) & 0x0f;
                    let mask =
                        stream[index].rotate_left(5) ^ stream[index + 2] ^ RECORD_MAGIC[index];
                    if *table[slot].get_or_insert(mask) != mask {
                        return None;
                    }
                }
            }

            let stream_table = table.map(Option::unwrap_or_default);
            table.iter().all(Option::is_some).then_some(KeyMatch {
                rva,
                key,
                stream_table,
            })
        })
        .collect()
}

/// Candidates for which `md5(name + salt)` names an entry of the client for
/// every known class name.
pub(super) fn salts(
    candidates: &[(u32, [u8; 16])],
    known_names: &[&str],
    entry_names: &HashSet<String>,
) -> Vec<(u32, [u8; 16])> {
    candidates
        .par_iter()
        .filter(|(_, salt)| {
            known_names.iter().all(|name| {
                let mut hash = Md5::new();
                hash.update(name.as_bytes());
                hash.update(salt);
                entry_names.contains(&hex::encode(hash.finalize()))
            })
        })
        .copied()
        .collect()
}
