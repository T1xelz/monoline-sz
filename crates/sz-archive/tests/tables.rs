//! Tables: read from memory at the saved locations, save and load back.

use std::collections::BTreeMap;
use std::path::PathBuf;

use sz_archive::{Error, Tables};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

fn saved() -> Tables {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data/jvm-tables.json");
    Tables::load(&path, JVM_SHA256).expect("saved tables load")
}

#[test]
fn cache_key_must_match_the_build_inside() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tables.json");
    let fixture = include_str!("../../../data/jvm-tables.json");
    std::fs::write(&path, fixture.replacen(JVM_SHA256, &"0".repeat(64), 1)).unwrap();
    assert!(matches!(
        Tables::load_all(&path),
        Err(Error::InvalidTable { .. })
    ));
}

/// A fake `jvm.dll`: every saved table placed at its saved location.
fn memory_of(tables: &Tables) -> BTreeMap<u32, Vec<u8>> {
    let cipher = &tables.cipher;
    let mut memory = BTreeMap::new();

    let mut place = |name: &str, bytes: &[u8]| {
        memory.insert(tables.locations[name], bytes.to_vec());
    };
    place("cipher.salt", &cipher.salt);
    place("cipher.key", &cipher.key);
    place("cipher.round_constants", &cipher.round_constants);
    place("cipher.substitution", &cipher.substitution);
    place("cipher.inverse_substitution", &cipher.inverse_substitution);
    place("cipher.field_logarithms", &cipher.field_logarithms);
    place("cipher.field_exponents", &cipher.field_exponents);
    place("cipher.stream_table", &cipher.stream_table);
    for (key, substitution) in &tables.substitutions {
        place(&format!("substitutions.{key}"), &substitution.table);
    }
    place("hierarchy", &tables.hierarchy);

    memory
}

#[test]
fn every_table_has_a_saved_location() {
    assert_eq!(saved().locations.len(), 8 + saved().substitutions.len() + 1);
}

#[test]
fn reading_at_the_saved_locations_gives_the_saved_tables() {
    let tables = saved();
    let memory = memory_of(&tables);

    let read = Tables::read(JVM_SHA256, &tables, |rva, length| {
        let bytes = memory.get(&rva).ok_or("nothing there")?;
        Ok(bytes[..length].to_vec())
    })
    .unwrap();

    assert_eq!(read, tables);
}

#[test]
fn wrong_memory_is_rejected() {
    let tables = saved();

    let error = Tables::read(JVM_SHA256, &tables, |_, length| Ok(vec![0; length])).unwrap_err();

    assert!(matches!(error, Error::InvalidTable { .. }), "{error}");
}

#[test]
fn saved_tables_load_back_the_same() {
    let tables = saved();
    let folder =
        std::env::temp_dir().join(format!("sz-archive-tables-test-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("jvm-tables.json");

    tables.save(&path).unwrap();
    let loaded = Tables::load(&path, JVM_SHA256);
    std::fs::remove_dir_all(&folder).unwrap();

    assert_eq!(loaded.unwrap(), tables);
}
