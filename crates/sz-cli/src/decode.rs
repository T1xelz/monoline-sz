//! `sz decode`: restore every class of the client into standard jars.
//!
//! ```text
//! <out>/classes.jar        game classes and resources; each family as one chosen variant
//! <out>/variants/<n>.jar   variant n of every family, with strings.dat
//! <out>/libs.jar           libraries of the game
//! <out>/jdk.jar            the game's JDK classes (lib/modules)
//! <out>/report.json        counts and every record that did not restore, with the reason
//! ```
//!
//! The game is not needed: everything comes from the installed client and the
//! saved tables and format of its `jvm.dll`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sz_archive::container::is_record_name;
use sz_archive::families::{self, Family, VARIANTS};
use sz_archive::record::restore;
use sz_archive::{Cipher, Container, Format, Tables};
use zip::write::{SimpleFileOptions, ZipWriter};
use zip::{CompressionMethod, DateTime};

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    /// Client folder that holds classes.jar (bin_global or bin_ru).
    #[arg(long, env = "SZ_GAME")]
    game: PathBuf,

    /// Output folder.
    #[arg(long, default_value = "out/decode")]
    out: PathBuf,

    /// Project data folder with jvm-tables.json and formats/.
    #[arg(long, env = "SZ_DATA", default_value = "data")]
    data: PathBuf,

    /// Variant of every class family that goes into classes.jar.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..10))]
    variant: u8,
}

/// Class or resource name → bytes.
type Files = BTreeMap<String, Vec<u8>>;

/// Everything needed to restore records of one client.
struct Client {
    tables: Tables,
    format: Format,
    cipher: Cipher,
}

/// Classes and resources of one archive, and the records that did not restore.
#[derive(Default)]
struct Decoded {
    classes: Files,
    resources: Files,
    failures: BTreeMap<String, String>,
    records: usize,
}

#[derive(Serialize)]
struct Report {
    jvm_sha256: String,
    archives: BTreeMap<String, ArchiveReport>,
    families: FamilyReport,
}

#[derive(Serialize)]
struct ArchiveReport {
    records: usize,
    restored: usize,
    resources: usize,

    /// Entry → reason, for records that are neither restored nor family variants.
    failures: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct FamilyReport {
    families: usize,
    variants: usize,
    restored: usize,
    chosen_variant: u8,
    failures: BTreeMap<String, String>,
}

pub fn run(arguments: &Arguments) -> Result<()> {
    let jvm = arguments.game.join("win64/java/bin/server/jvm.dll");
    let jvm_sha256 = sha256_file(&jvm)?;

    let tables = Tables::load(&arguments.data.join("jvm-tables.json"), &jvm_sha256)?;
    let format = Format::load(&arguments.data.join("formats"), &jvm_sha256)?;
    let cipher = Cipher::new(&tables.cipher)?;
    let client = Client {
        tables,
        format,
        cipher,
    };

    fs::create_dir_all(arguments.out.join("variants"))
        .with_context(|| format!("cannot create {}", arguments.out.display()))?;

    let mut archives = BTreeMap::new();

    // classes.jar with its families.
    let game_classes = arguments.game.join("classes.jar");
    let (mut decoded, container) = client.archive(&game_classes)?;
    let families = find_families(&client, &container, &decoded)?;
    let (variants, family_report) = client.variants(&container, &families, arguments.variant)?;

    for family in &families {
        for entry in &family.entries {
            decoded.failures.remove(entry);
        }
        let chosen = &variants[usize::from(arguments.variant)];
        if let Some(class) = chosen.get(&family.name) {
            decoded.classes.insert(family.name.clone(), class.clone());
        }
    }

    write_jar(&arguments.out.join("classes.jar"), &decoded)?;
    let strings = decoded.resources.get("strings.dat").cloned();
    for (number, classes) in variants.into_iter().enumerate() {
        let variant = Decoded {
            classes,
            resources: strings
                .iter()
                .map(|data| ("strings.dat".to_owned(), data.clone()))
                .collect(),
            ..Decoded::default()
        };
        write_jar(
            &arguments.out.join(format!("variants/{number}.jar")),
            &variant,
        )?;
    }
    archives.insert("classes.jar".to_owned(), decoded.report());

    // Libraries and JDK: plain records only.
    for (input, output) in [
        ("libs.jar", "libs.jar"),
        ("win64/java/lib/modules", "jdk.jar"),
    ] {
        let (decoded, _) = client.archive(&arguments.game.join(input))?;
        write_jar(&arguments.out.join(output), &decoded)?;
        archives.insert(input.to_owned(), decoded.report());
    }

    let report = Report {
        jvm_sha256,
        archives,
        families: family_report,
    };
    print_summary(&report);

    let report_path = arguments.out.join("report.json");
    fs::write(&report_path, serde_json::to_string_pretty(&report)? + "\n")
        .with_context(|| format!("cannot write {}", report_path.display()))?;
    println!("Written to {}", arguments.out.display());

    Ok(())
}

impl Client {
    /// Restore every record of an archive with its own entry name as IV.
    fn archive(&self, path: &Path) -> Result<(Decoded, Container)> {
        let container = Container::open(path)?;
        let names = container.names()?;
        let records: Vec<&String> = names.iter().filter(|name| is_record_name(name)).collect();

        let progress = progress(records.len(), path);
        let results: Vec<(String, Result<sz_archive::Class, String>)> = records
            .par_iter()
            .map(|entry| {
                let result = Cipher::iv(entry)
                    .and_then(|iv| container.read_record(&self.cipher, entry, &iv))
                    .and_then(|record| restore(&record, &self.tables, &self.format))
                    .map_err(|error| error.to_string());
                progress.inc(1);
                ((*entry).clone(), result)
            })
            .collect();
        progress.finish_and_clear();

        let mut decoded = Decoded {
            records: records.len(),
            ..Decoded::default()
        };

        for (entry, result) in results {
            match result {
                Ok(class) if decoded.classes.contains_key(&class.name) => {
                    decoded
                        .failures
                        .insert(entry, format!("second record of class {}", class.name));
                }
                Ok(class) => {
                    decoded.classes.insert(class.name, class.bytes);
                }
                Err(reason) => {
                    decoded.failures.insert(entry, reason);
                }
            }
        }

        for name in names
            .iter()
            .filter(|name| !is_record_name(name) && !name.ends_with('/'))
        {
            let data = container.read(name)?;

            // Archives keep empty `.class` placeholders; loading one fails, so they are dropped.
            if data.is_empty() && name.to_ascii_lowercase().ends_with(".class") {
                continue;
            }
            if let Some(class) = name.strip_suffix(".class")
                && decoded.classes.contains_key(class)
            {
                bail!(
                    "{}: resource {name} has the name of a restored class",
                    path.display()
                );
            }
            decoded.resources.insert(name.clone(), data);
        }

        Ok((decoded, container))
    }

    /// Restore every variant of every family; returns the classes of each variant number.
    fn variants(
        &self,
        container: &Container,
        families: &[Family],
        chosen: u8,
    ) -> Result<(Vec<Files>, FamilyReport)> {
        let jobs: Vec<(&Family, usize)> = families
            .iter()
            .flat_map(|family| (0..VARIANTS).map(move |number| (family, number)))
            .collect();

        let results: Vec<(&Family, usize, Result<sz_archive::Class, String>)> = jobs
            .par_iter()
            .map(|&(family, number)| {
                let entry = &family.entries[number];
                let result = family
                    .iv(&self.cipher)
                    .and_then(|iv| container.read_record(&self.cipher, entry, &iv))
                    .and_then(|record| restore(&record, &self.tables, &self.format))
                    .map_err(|error| error.to_string());
                (family, number, result)
            })
            .collect();

        let mut variants = vec![BTreeMap::new(); VARIANTS];
        let mut failures = BTreeMap::new();

        for (family, number, result) in results {
            let entry = family.entries[number].clone();
            match result {
                Ok(class) if class.name == family.name => {
                    variants[number].insert(class.name, class.bytes);
                }
                Ok(class) => {
                    failures.insert(
                        entry,
                        format!("variant of {} restores as {}", family.name, class.name),
                    );
                }
                Err(reason) => {
                    failures.insert(entry, reason);
                }
            }
        }

        // The chosen variant must exist for every family, or classes.jar would miss a class.
        for family in families {
            if !variants[usize::from(chosen)].contains_key(&family.name) {
                bail!(
                    "variant {chosen} of family {} does not restore: pick another with --variant",
                    family.name
                );
            }
        }

        let report = FamilyReport {
            families: families.len(),
            variants: jobs.len(),
            restored: jobs.len() - failures.len(),
            chosen_variant: chosen,
            failures,
        };
        Ok((variants, report))
    }
}

/// Families among the names restored classes refer to.
fn find_families(client: &Client, container: &Container, decoded: &Decoded) -> Result<Vec<Family>> {
    let mut candidates: BTreeSet<String> = decoded.classes.keys().cloned().collect();
    for class in decoded.classes.values() {
        candidates.extend(families::referenced_names(class)?);
    }

    let records: BTreeSet<String> = container.record_names()?.into_iter().collect();
    Ok(families::find(&client.cipher, &candidates, &records)?)
}

impl Decoded {
    fn report(&self) -> ArchiveReport {
        ArchiveReport {
            records: self.records,
            restored: self.classes.len(),
            resources: self.resources.len(),
            failures: self.failures.clone(),
        }
    }
}

// ---------------------------------------------------------------- output

/// Write classes and resources into a jar: sorted, stored, with a fixed time, so
/// the same input always gives the same bytes.
fn write_jar(path: &Path, decoded: &Decoded) -> Result<()> {
    let temporary = path.with_extension("jar.tmp");
    let file = File::create(&temporary)
        .with_context(|| format!("cannot create {}", temporary.display()))?;

    let mut jar = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default());

    let classes = decoded
        .classes
        .iter()
        .map(|(name, bytes)| (format!("{name}.class"), bytes));
    let resources = decoded
        .resources
        .iter()
        .map(|(name, bytes)| (name.clone(), bytes));
    let entries: BTreeMap<String, &Vec<u8>> = classes.chain(resources).collect();

    for (name, bytes) in entries {
        jar.start_file(name.as_str(), options)?;
        jar.write_all(bytes)?;
    }
    jar.finish()?.flush()?;

    fs::rename(&temporary, path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}

fn print_summary(report: &Report) {
    for (archive, counts) in &report.archives {
        println!(
            "{archive}: {} of {} records restored, {} resources, {} failed",
            counts.restored,
            counts.records,
            counts.resources,
            counts.failures.len()
        );
    }

    let families = &report.families;
    println!(
        "families: {}, {} of {} variants restored, classes.jar has variant {}",
        families.families, families.restored, families.variants, families.chosen_variant
    );
}

fn progress(length: usize, path: &Path) -> ProgressBar {
    let bar = ProgressBar::new(u64::try_from(length).unwrap_or(u64::MAX));
    bar.set_style(
        ProgressStyle::with_template("{msg} [{bar:40}] {pos}/{len}")
            .expect("valid template")
            .progress_chars("=> "),
    );
    bar.set_message(
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    bar
}

fn sha256_file(path: &Path) -> Result<String> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(hex::encode(Sha256::digest(&data)))
}
