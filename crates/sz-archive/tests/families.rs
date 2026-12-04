//! Finding class families among candidate names.

use std::collections::BTreeSet;
use std::path::PathBuf;

use sz_archive::families::{self, VARIANTS};
use sz_archive::{Cipher, Error, Tables};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

fn cipher() -> Cipher {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/jvm-tables.json");
    let tables = Tables::load(&path, JVM_SHA256).expect("saved tables load");

    Cipher::new(&tables.cipher).expect("cipher builds")
}

fn variant_entries(cipher: &Cipher, name: &str, count: usize) -> Vec<String> {
    (0..count)
        .map(|number| cipher.entry_name(&format!("{name}_$$ext${number}")))
        .collect()
}

#[test]
fn a_family_needs_all_its_variants() {
    let cipher = cipher();
    let mut records: BTreeSet<String> = variant_entries(&cipher, "foo/Family", VARIANTS)
        .into_iter()
        .collect();
    records.insert(cipher.entry_name("foo/Plain"));

    let candidates: BTreeSet<String> = ["foo/Family", "foo/Plain", "foo/Absent"]
        .map(str::to_owned)
        .into();
    let found = families::find(&cipher, &candidates, &records).unwrap();

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "foo/Family");
    assert_eq!(
        found[0].iv(&cipher).unwrap(),
        Cipher::iv(&cipher.entry_name("foo/Family")).unwrap()
    );
}

#[test]
fn a_family_with_missing_variants_is_an_error() {
    let cipher = cipher();
    let records: BTreeSet<String> = variant_entries(&cipher, "foo/Broken", 7)
        .into_iter()
        .collect();
    let candidates: BTreeSet<String> = ["foo/Broken".to_owned()].into();

    let error = families::find(&cipher, &candidates, &records).unwrap_err();
    assert!(matches!(error, Error::Archive(message) if message.contains("7 of 10")));
}
