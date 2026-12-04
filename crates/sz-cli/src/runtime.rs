//! `sz build --runtime`: the game's classes from the running game instead of the archive.
//!
//! ```text
//! <out> = out/<client>/runtime/input:  classes.jar        loaded game classes and the client's resources
//!                                    libs.jar, jdk.jar  from sz decode
//!                                    report.json
//! ```
//!
//! The game loads one variant of each class family, so there are no variant
//! jars. Classes of the shipped libraries load through the same class loader;
//! they are left out, so classes.jar holds the game classes as `sz decode`'s does.
//! Step 2 then runs on this folder as on `sz decode`'s.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use zip::ZipArchive;

use crate::live::{self, Game};

/// Jars of `sz decode` that hold the libraries.
const LIBRARIES: [&str; 2] = ["libs.jar", "jdk.jar"];

#[derive(Serialize)]
struct Report {
    classes: usize,
    library_classes_left_out: usize,
    resources: usize,
    /// Classes that could not be rebuilt: `name: error`.
    failed: Vec<String>,
}

/// Write the input folder of step 2 at `out` from the running game and the
/// output of `sz decode` at `decoded`.
pub fn run(game: &Game, decoded: &Path, out: &Path) -> Result<()> {
    fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;

    let mut library = BTreeSet::new();
    for jar in LIBRARIES {
        library.extend(class_names(&decoded.join(jar))?);
        link_or_copy(&decoded.join(jar), &out.join(jar))?;
    }

    let (jvm, format) = game.jvm_and_format()?;
    let loaded = live::chosen_classes(&jvm, &[], true)?;
    let (names, left_out): (Vec<String>, Vec<String>) =
        loaded.into_iter().partition(|name| !library.contains(name));
    println!(
        "dumping {} game classes from the running game ({} library classes left out)",
        names.len(),
        left_out.len()
    );
    let dumped = live::dump_classes(&jvm, &format, &names)?;
    dumped.show_failures();

    let resources = resources(&decoded.join("classes.jar"))?;
    let classes = dumped
        .classes
        .iter()
        .map(|(name, bytes)| (format!("{name}.class"), bytes.as_slice()));
    let files = resources
        .iter()
        .map(|(name, bytes)| (name.clone(), bytes.as_slice()));
    sz_archive::jar::write(&out.join("classes.jar"), classes.chain(files))?;

    let report = Report {
        classes: dumped.classes.len(),
        library_classes_left_out: left_out.len(),
        resources: resources.len(),
        failed: dumped.failed,
    };
    println!(
        "runtime classes.jar: {} classes, {} resources, {} classes failed",
        report.classes,
        report.resources,
        report.failed.len()
    );
    let path = out.join("report.json");
    fs::write(&path, serde_json::to_string_pretty(&report)? + "\n")
        .with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn open(path: &Path) -> Result<ZipArchive<File>> {
    let file = File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(ZipArchive::new(file)?)
}

/// Names (`a/b/C`) of the classes in a jar.
fn class_names(path: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for name in open(path)?.file_names() {
        if let Some(class) = name?.strip_suffix(".class") {
            names.insert(class.to_owned());
        }
    }
    Ok(names)
}

/// Entries of a jar that are not classes.
fn resources(path: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let mut jar = open(path)?;
    let mut found = Vec::new();
    for index in 0..jar.len() {
        let mut entry = jar.by_index(index)?;
        let name = entry.name()?.into_owned();
        if entry.is_dir()
            || Path::new(&name)
                .extension()
                .is_some_and(|extension| extension == "class")
        {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        found.push((name, bytes));
    }
    Ok(found)
}

/// A hard link to `from` at `to` (the jars are large), or a copy where links fail.
fn link_or_copy(from: &Path, to: &Path) -> Result<()> {
    if to.exists() {
        fs::remove_file(to).with_context(|| format!("cannot replace {}", to.display()))?;
    }
    if fs::hard_link(from, to).is_err() {
        fs::copy(from, to)
            .with_context(|| format!("cannot copy {} to {}", from.display(), to.display()))?;
    }
    Ok(())
}
