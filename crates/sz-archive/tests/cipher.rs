//! Cipher checks with the real tables from `data/jvm-tables.json`.
//!
//! The expected bytes were produced by the old Python decoder
//! (`class-repairing/szdeob/decoder/class_archive.py` in the `master` branch) with
//! the same tables, so these tests pin the Rust code to the reference.

use std::path::PathBuf;

use proptest::prelude::*;
use sz_archive::{Cipher, Error, Record, Tables};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

fn cipher() -> Cipher {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/jvm-tables.json");
    let tables = Tables::load(&path, JVM_SHA256).expect("saved tables load");

    Cipher::new(&tables.cipher).expect("cipher builds")
}

fn hex(text: &str) -> Vec<u8> {
    hex::decode(text).expect("valid hex in the test")
}

#[test]
fn entry_name_matches_python() {
    let cipher = cipher();

    assert_eq!(
        cipher.entry_name("java/lang/Object"),
        "c14f5b29590d12e945cb0f3a42112a91"
    );
    assert_eq!(
        cipher.entry_name("java.lang.Object"),
        "c14f5b29590d12e945cb0f3a42112a91"
    );
}

#[test]
fn decrypt_and_scalars_match_python() {
    let cipher = cipher();
    let encrypted: Vec<u8> = (0..64u8)
        .map(|i| i.wrapping_mul(37).wrapping_add(11))
        .collect();
    let iv = *b"0123456789abcdef";

    let stream = cipher.decrypt(&encrypted, &iv).unwrap();

    assert_eq!(
        stream,
        hex(
            "d62f7c4619e3647cea7b5673d6c81611581d5cddcb621729d4e0d3c8a4e41eb1\
             06bb56b05918089fb5c70e925b08d177788cf485f88c18cabce629ad3e63c25f"
        )
    );
    assert_eq!(
        cipher.scalars(&stream),
        hex(
            "0bf8c0f1fba85b5978b1470b067b37830c25edaa12bf9bf61f0ee3504d1e6847\
             a57baed4f9c77eee15d64026700588de21deda0fc00078cccd4ca77ea89e"
        )
    );
}

#[test]
fn encode_and_encrypt_match_python() {
    let cipher = cipher();
    let scalars: Vec<u8> = [0xe6, 0x29].into_iter().chain(2..40).collect();
    let iv = Cipher::iv(&cipher.entry_name("java/lang/Object")).unwrap();

    let stream = cipher.encode_scalars(&scalars).unwrap();
    let encrypted = cipher.encrypt(&stream, &iv).unwrap();

    assert_eq!(
        stream,
        hex(
            "1331290b7ccff8a7425b33b851c61b83c0d235371c584d231700acd3d4ccd0df5f97778570e0e0f392f1fa4de3da0000"
        )
    );
    assert_eq!(
        encrypted,
        hex(
            "072213897961ddb014916eb565ec140d81f442df3907be93399831fda1041b6a801d975858aed4a6db9684ff83aac572"
        )
    );

    let record = cipher.decrypt_record(&encrypted, &iv).unwrap();
    assert_eq!(&record.scalars[..scalars.len()], scalars.as_slice());
}

#[test]
fn constant_pool_count_is_read_from_the_header() {
    let record = |count: [u8; 2]| Record {
        stream: Vec::new(),
        scalars: vec![0xe6, 0x29, 0, 0, 0, 0, count[0], count[1]],
    };

    assert_eq!(record([0x41, 0x12]).constant_pool_count().unwrap(), 1);
    assert!(matches!(
        record([0x41, 0x11]).constant_pool_count(),
        Err(Error::PoolCount(0x4111))
    ));
}

#[test]
fn bad_inputs_are_rejected() {
    let cipher = cipher();
    let iv = [0u8; 16];

    assert!(matches!(
        cipher.decrypt(&[0; 15], &iv),
        Err(Error::RecordLength(15))
    ));
    assert!(matches!(
        cipher.decrypt(&[], &iv),
        Err(Error::RecordLength(0))
    ));
    assert!(matches!(
        Cipher::iv("not-an-entry"),
        Err(Error::EntryName(_))
    ));
    assert!(matches!(
        cipher.encode_scalars(&[0, 0, 0, 0, 0, 0, 0, 0]),
        Err(Error::RecordHeader)
    ));
}

proptest! {
    #[test]
    fn encrypt_then_decrypt_gives_the_stream(blocks in 1usize..8, seed in any::<[u8; 16]>(), iv in any::<[u8; 16]>()) {
        let cipher = cipher();
        let stream: Vec<u8> = (0..blocks * 16).zip(0u8..).map(|(index, offset)| seed[index % 16].wrapping_add(offset)).collect();

        let encrypted = cipher.encrypt(&stream, &iv).unwrap();

        prop_assert_eq!(cipher.decrypt(&encrypted, &iv).unwrap(), stream);
    }

    #[test]
    fn encode_then_scalars_gives_the_scalars(body in proptest::collection::vec(any::<u8>(), 6..200)) {
        let cipher = cipher();
        let scalars: Vec<u8> = [0xe6, 0x29].into_iter().chain(body).collect();

        let stream = cipher.encode_scalars(&scalars).unwrap();
        let decoded = cipher.scalars(&stream);

        prop_assert_eq!(&decoded[..scalars.len()], scalars.as_slice());
        prop_assert!(decoded[scalars.len()..].iter().all(|&byte| byte == 0));
    }
}
