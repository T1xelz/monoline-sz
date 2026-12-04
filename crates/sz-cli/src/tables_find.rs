//! `sz tables find`: the tables of a `jvm.dll` build, found in its memory
//! without saved locations (docs/data-discovery.md, 7a).
//!
//! The cipher tables are found from the client alone. The parser
//! substitutions are placed by restoring records, which needs the record
//! format of the build; their places (tag, variant, offset, width) come from
//! the saved tables of any build.

use std::collections::HashSet;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use sz_archive::find::{self, Clues, Region, Sample};
use sz_archive::record::restore;
use sz_archive::{Cipher, Container, Format, Record, Tables};
use sz_process::{Memory, Section};

use crate::tables::{Snapshot, open_memory, verify};

/// Records the key search tries; plenty to fill all 16 stream table entries.
const SAMPLES: usize = 256;

/// Records that score a placement of the parser substitutions.
const SCORED_RECORDS: usize = 600;

/// Library classes every client ships; their entry names check the salt.
const KNOWN_NAMES: [&str; 5] = [
    "org/lwjgl/Version",
    "org/lwjgl/system/Library",
    "kotlin/Unit",
    "com/google/gson/Gson",
    "io/netty/util/Version",
];

pub fn run(snapshot: &Snapshot) -> Result<()> {
    let client = &snapshot.client;
    let started = Instant::now();

    let (jvm_sha256, memory, sections) = open_memory(snapshot)?;
    let regions = read_regions(memory.as_ref(), &sections);
    let size: usize = regions.iter().map(|region| region.bytes.len()).sum();
    println!(
        "read {} sections of jvm.dll {jvm_sha256}, {} MiB",
        regions.len(),
        size >> 20
    );

    let classes = Container::open(&client.game.join("classes.jar"))?;
    let libraries = Container::open(&client.game.join("libs.jar"))?;
    let record_names = classes.record_names()?;
    let entry_names: HashSet<String> = record_names
        .iter()
        .cloned()
        .chain(libraries.record_names()?)
        .collect();
    let samples = samples(&classes, &record_names)?;

    let clues = Clues {
        samples: &samples,
        entry_names: &entry_names,
        known_names: &KNOWN_NAMES,
    };
    let found = find::cipher(&regions, &clues).context("finding the cipher tables")?;
    println!(
        "cipher: 8 tables found, {} other permutations ({:.1} s)",
        found.permutations.len(),
        started.elapsed().as_secs_f64()
    );

    let saved = Tables::load_all(&client.tables_path())?;
    let template = saved
        .get(&jvm_sha256)
        .or_else(|| saved.values().next())
        .context("no saved tables of any build to take the parser places from")?
        .clone();
    let format = Format::load(&client.data.join("formats"), &jvm_sha256).with_context(|| {
        format!("no record format for jvm.dll {jvm_sha256}: placing the parser tables needs it (step 7b)")
    })?;

    let cipher = Cipher::new(&found.cipher)?;
    let records = decrypt(&classes, &record_names, &cipher);
    let restored = |records: &[Record], tables: &Tables| {
        records
            .par_iter()
            .filter(|record| restore(record, tables, &format).is_ok())
            .count()
    };

    // First on records spread over the jar, then on the records that still fail.
    let step = (records.len() / SCORED_RECORDS).max(1);
    let spread: Vec<Record> = records.iter().step_by(step).cloned().collect();
    let candidates = &found.permutations;
    let template = Tables {
        jvm_sha256: jvm_sha256.clone(),
        cipher: found.cipher,
        ..template
    };
    let (tables, chosen) = find::parser::start(template, candidates);
    let (tables, chosen) = find::parser::assign(tables, chosen, candidates, |tables| {
        restored(&spread, tables)
    });

    let failing: Vec<Record> = records
        .into_par_iter()
        .filter(|record| restore(record, &tables, &format).is_err())
        .collect();
    let (mut tables, chosen) = find::parser::assign(tables, chosen, candidates, |tables| {
        restored(&failing, tables)
    });
    tables.locations = found.locations;
    tables.locations.extend(chosen);
    println!(
        "parser: {} substitutions placed ({:.1} s)",
        tables.substitutions.len() + 1,
        started.elapsed().as_secs_f64()
    );

    verify(&client.game, &tables, &format)?;
    report(saved.get(&jvm_sha256), &tables);

    if snapshot.dry_run {
        println!("--dry-run: not saved.");
    } else {
        tables.save(&client.tables_path())?;
        println!("Saved to {}", client.tables_path().display());
    }
    Ok(())
}

/// Every section of the module; unreadable ones are left out.
fn read_regions(memory: &dyn Memory, sections: &[Section]) -> Vec<Region> {
    sections
        .iter()
        .filter_map(|section| {
            // A dump holds only the file part of a section, the game all of it.
            let whole = usize::try_from(section.virtual_size.max(section.file_size)).ok()?;
            let file = usize::try_from(section.file_size).ok()?;
            let bytes = memory
                .read(section.rva, whole)
                .or_else(|_| memory.read(section.rva, file))
                .ok()?;
            Some(Region {
                rva: section.rva,
                bytes,
            })
        })
        .collect()
}

fn samples(classes: &Container, record_names: &[String]) -> Result<Vec<Sample>> {
    let mut samples = Vec::new();
    for name in record_names.iter().take(SAMPLES) {
        let iv = Cipher::iv(name)?;
        let data = classes.read(name)?;
        let Some(block) = data.first_chunk::<16>() else {
            continue;
        };
        samples.push(Sample { iv, block: *block });
    }
    if samples.len() < 64 {
        bail!(
            "classes.jar has only {} records to try keys on",
            samples.len()
        );
    }
    Ok(samples)
}

/// Every record of classes.jar, decrypted once: placing the parser tables
/// changes only the restore step.
fn decrypt(classes: &Container, record_names: &[String], cipher: &Cipher) -> Vec<Record> {
    record_names
        .par_iter()
        .filter_map(|name| {
            let iv = Cipher::iv(name).ok()?;
            classes.read_record(cipher, name, &iv).ok()
        })
        .collect()
}

/// How the found tables compare with the saved ones of this build.
fn report(saved: Option<&Tables>, found: &Tables) {
    let Some(saved) = saved else {
        println!("No saved tables for this build to compare with.");
        return;
    };

    if saved == found {
        println!("Found tables and locations are the same as the saved ones.");
        return;
    }
    for (name, rva) in &found.locations {
        match saved.locations.get(name) {
            Some(old) if old == rva => {}
            Some(old) => println!("  {name}: found at {rva:#x}, saved {old:#x}"),
            None => println!("  {name}: found at {rva:#x}, not saved"),
        }
    }
    if saved.cipher != found.cipher {
        println!("  the cipher tables differ from the saved ones");
    }
    if saved.hierarchy != found.hierarchy || saved.substitutions != found.substitutions {
        println!("  the parser tables differ from the saved ones");
    }
}
