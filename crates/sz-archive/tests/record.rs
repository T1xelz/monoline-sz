//! Record translation: the saved format loads, and the installed client restores
//! byte for byte like the old decoder.
//!
//! The client test is ignored by default because the game is not in the
//! repository. It needs the client and a reference file made by the old
//! decoder (`master` branch, see docs/archive-decoder.md):
//!
//! ```powershell
//! $env:SZ_GAME = "C:\Program Files (x86)\Steam\steamapps\common\STALZONE\bin_global"
//! $env:SZ_REFERENCE = "<reference.tsv>"
//! cargo test --release -p sz-archive --test record -- --ignored --nocapture
//! ```
//!
//! Reference lines: archive, entry, IV class name (empty: the entry's own name),
//! class name, SHA-256 of the class file.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use sz_archive::record::restore;
use sz_archive::{Cipher, Container, Format, Tables};

const JVM_SHA256: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

fn data() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../data")
}

fn load() -> (Tables, Format) {
    let tables =
        Tables::load(&data().join("jvm-tables.json"), JVM_SHA256).expect("saved tables load");
    let format = Format::load(&data().join("formats"), JVM_SHA256).expect("saved format loads");

    (tables, format)
}

#[test]
fn saved_format_loads() {
    let (_, format) = load();

    assert_eq!(format.jvm_sha256, JVM_SHA256);
}

#[test]
fn format_of_another_build_is_refused() {
    let error = Format::load(&data().join("formats"), "0000").unwrap_err();

    assert!(error.to_string().contains("0000.toml"), "{error}");
}

/// Restore every record of the reference and compare SHA-256 with the old decoder.
#[test]
#[ignore = "needs the game client and a reference: set SZ_GAME and SZ_REFERENCE"]
fn every_class_matches_the_old_decoder() {
    let game = PathBuf::from(std::env::var("SZ_GAME").expect("SZ_GAME is set"));
    let reference =
        fs::read_to_string(std::env::var("SZ_REFERENCE").expect("SZ_REFERENCE is set")).unwrap();

    let (tables, format) = load();
    let cipher = Cipher::new(&tables.cipher).unwrap();

    let mut by_archive: BTreeMap<&str, Vec<Vec<&str>>> = BTreeMap::new();
    for line in reference.lines() {
        let columns: Vec<&str> = line.split('\t').collect();
        by_archive.entry(columns[0]).or_default().push(columns);
    }

    let mut mismatches = Vec::new();
    for (archive, rows) in &by_archive {
        let container = Container::open(&game.join(archive)).unwrap();
        let matched = compare(&container, &cipher, &tables, &format, rows, &mut mismatches);
        println!("{archive}: {matched} of {} classes match", rows.len());
    }

    for mismatch in mismatches.iter().take(20) {
        println!("  {mismatch}");
    }
    assert!(
        mismatches.is_empty(),
        "{} classes differ from the old decoder",
        mismatches.len()
    );
}

fn compare(
    container: &Container,
    cipher: &Cipher,
    tables: &Tables,
    format: &Format,
    rows: &[Vec<&str>],
    mismatches: &mut Vec<String>,
) -> usize {
    let mut matched = 0;

    for row in rows {
        let [_, entry, iv_class, name, sha256] = [row[0], row[1], row[2], row[3], row[4]];
        let iv_name = if iv_class.is_empty() {
            entry.to_owned()
        } else {
            cipher.entry_name(iv_class)
        };

        let result = Cipher::iv(&iv_name)
            .and_then(|iv| container.read_record(cipher, entry, &iv))
            .and_then(|record| restore(&record, tables, format));

        match result {
            Ok(class)
                if class.name == name && hex::encode(Sha256::digest(&class.bytes)) == sha256 =>
            {
                matched += 1;
            }
            Ok(class) => mismatches.push(format!("{entry}: {} differs from {name}", class.name)),
            Err(error) => mismatches.push(format!("{entry} ({name}): {error}")),
        }
    }

    matched
}
