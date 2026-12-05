//! End-to-end parity of the recovered methods section on untrained records.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sz_archive::fit::solve;
use sz_archive::record::restore;
use sz_archive::{Cipher, Container, Format, Tables};

const INPUTS: [&str; 2] = ["format-fit-methods-observed", "format-fit-library-methods"];

#[test]
#[ignore = "needs SZ_GAME, SZ_METHOD_EVIDENCE, and SZ_REFERENCE_CLASSES"]
fn recovered_method_section_reproduces_heldout_classes() {
    let game = input("SZ_GAME");
    let evidence = input("SZ_METHOD_EVIDENCE");
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
    let [classes, libraries] = INPUTS.map(|name| read_report(&evidence, name));
    let sha = classes["jvm_sha256"].as_str().unwrap();
    assert_eq!(libraries["jvm_sha256"], sha);

    let mut trained = BTreeSet::new();
    let mut flags = BTreeSet::new();
    for report in [&classes, &libraries] {
        trained.extend(
            serde_json::from_value::<Vec<String>>(report["chosen_classes"].clone()).unwrap(),
        );
        flags.extend(
            serde_json::from_value::<Vec<(u64, u64)>>(
                report["fit"]["methods"]["flag_pairs"].clone(),
            )
            .unwrap(),
        );
    }
    let flags = solve(&flags.into_iter().collect::<Vec<_>>(), 16).unwrap();
    let isolated = evidence.join("verified-methods-format");
    let candidate = candidate_toml(&data, sha, &classes["fit"]["methods"], &flags.to_string());
    fs::create_dir_all(&isolated).unwrap();
    let candidate_path = isolated.join(format!("{sha}.toml"));
    fs::write(&candidate_path, candidate).unwrap();

    let recovered = Format::load(&isolated, sha).unwrap();
    let saved = Format::load(&data.join("formats"), sha).unwrap();
    let tables = Tables::load(&data.join("jvm-tables.json"), sha).unwrap();
    let cipher = Cipher::new(&tables.cipher).unwrap();
    let client = Container::open(&game.join("classes.jar")).unwrap();
    let reference = Container::open(&input("SZ_REFERENCE_CLASSES")).unwrap();
    let entries: BTreeSet<_> = client.record_names().unwrap().into_iter().collect();
    let eligible: Vec<_> = reference
        .names()
        .unwrap()
        .into_iter()
        .filter_map(|file| {
            let name = file.strip_suffix(".class")?.to_owned();
            let entry = cipher.entry_name(&name);
            (!trained.contains(&name) && entries.contains(&entry)).then_some((name, entry, file))
        })
        .collect();
    assert!(eligible.len() >= 100);

    let mut checked = Vec::new();
    for slot in 0..100 {
        let (name, entry, file) = &eligible[slot * (eligible.len() - 1) / 99];
        let record = client
            .read_record(&cipher, entry, &Cipher::iv(entry).unwrap())
            .unwrap();
        let actual = restore(&record, &tables, &recovered).unwrap();
        let expected = restore(&record, &tables, &saved).unwrap();
        assert_eq!(actual.name, *name);
        assert!(
            actual.bytes == expected.bytes,
            "saved format mismatch on {name}"
        );
        assert!(
            actual.bytes == reference.read(file).unwrap(),
            "reference mismatch on {name}"
        );
        checked.push(name);
    }
    let summary = json!({"jvm_sha256": sha, "training_reports": INPUTS, "restored": checked.len(), "classes": checked, "candidate": candidate_path});
    fs::write(
        evidence.join("verified-methods-holdout.json"),
        serde_json::to_vec_pretty(&summary).unwrap(),
    )
    .unwrap();
    println!(
        "recovered method section, flags {flags}; {} held-out records restored byte-for-byte",
        checked.len()
    );
}

fn input(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")))
}

fn read_report(directory: &Path, name: &str) -> Value {
    serde_json::from_slice(&fs::read(directory.join(format!("{name}.json"))).unwrap()).unwrap()
}

fn candidate_toml(data: &Path, sha: &str, methods: &Value, flags: &str) -> String {
    let original = fs::read_to_string(data.join("formats").join(format!("{sha}.toml"))).unwrap();
    let (before, tail) = original.split_once("\n[methods]").unwrap();
    let (_, after) = tail.split_once("\n[code]").unwrap();
    let mut candidate = format!("{before}\n[methods]\n");
    for place in [
        "count",
        "attributes",
        "descriptor",
        "flags",
        "name",
        "attribute_name",
        "attribute_length",
    ] {
        let value = if place == "flags" {
            flags
        } else {
            assert_eq!(methods[place]["missed"], 0);
            methods[place]["chain"].as_str().unwrap()
        };
        writeln!(candidate, "{place} = {value:?}").unwrap();
    }
    let bytes = serde_json::from_value::<Vec<u8>>(methods["xor"]["bytes"].clone()).unwrap();
    let offset = methods["xor"]["offset"].as_u64().unwrap();
    write!(
        candidate,
        "xor = {{ offset = {offset}, mask = {:?} }}\n\n[code]{after}",
        hex::encode(bytes)
    )
    .unwrap();
    candidate
}
