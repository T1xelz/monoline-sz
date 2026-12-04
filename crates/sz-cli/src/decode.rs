//! `sz decode`: restore every class of the client into standard jars.
//!
//! ```text
//! <out>/classes.jar        game classes and resources; each family as one chosen variant
//! <out>/variants/<n>.jar   variant n of every family, with strings.dat
//! <out>/libs.jar           libraries of the game
//! <out>/jdk.jar            the game's JDK classes (lib/modules)
//! <out>/preload-classes.txt  names of every class of the client, from the
//!                          encrypted index in classes.jar (see sz_archive::preload)
//! <out>/report.json        counts, every record that did not restore with the reason,
//!                          and size and time of the client files read
//! ```
//!
//! The game is not needed: everything comes from the installed client and the
//! saved tables and format of its `jvm.dll`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, bail};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use serde::Serialize;
use sz_archive::container::is_record_name;
use sz_archive::families::{self, Family, VARIANTS};
use sz_archive::record::restore;
use sz_archive::{Cipher, Container, Format, Tables, preload};
use sz_process::Client as GameClient;

use crate::outputs::{self, Outputs};

/// Client files that decoding reads, besides `jvm.dll`.
const INPUTS: [&str; 3] = ["classes.jar", "libs.jar", "win64/java/lib/modules"];

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    /// Client folder that holds classes.jar (bin_global or bin_ru).
    #[arg(long, env = "SZ_GAME")]
    pub game: PathBuf,

    /// Output folder. Default: out/<client>/static/decode.
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Whose results these are (global or ru), when the client folder does not tell.
    #[arg(long, env = "SZ_CLIENT")]
    pub client: Option<GameClient>,

    /// Project data folder with jvm-tables.json and formats/.
    #[arg(long, env = "SZ_DATA", default_value = "data")]
    pub data: PathBuf,

    /// Variant of every class family that goes into classes.jar.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(u8).range(0..10))]
    pub variant: u8,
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
    /// The client files read, as found: a later build of the client changes them.
    inputs: BTreeMap<String, Input>,
    archives: BTreeMap<String, ArchiveReport>,
    families: FamilyReport,
    /// The preload class index, when it was found and opened.
    preload: Option<PreloadReport>,
}

#[derive(Serialize)]
struct PreloadReport {
    entry: String,
    classes: usize,
}

/// Size and modification time (Unix seconds) of a client file.
#[derive(Serialize)]
struct Input {
    size: u64,
    modified: u64,
}

impl Input {
    fn of(path: &Path) -> Result<Self> {
        let metadata =
            fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
        let modified = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        Ok(Self {
            size: metadata.len(),
            modified,
        })
    }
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
    let out = match &arguments.out {
        Some(out) => out.clone(),
        None => Outputs::of(outputs::client(arguments.client, Some(&arguments.game))?).decode(),
    };
    let (jvm_sha256, tables, format, cipher) = load(&arguments.game, &arguments.data)?;
    let client = Client {
        tables,
        format,
        cipher,
    };

    fs::create_dir_all(out.join("variants"))
        .with_context(|| format!("cannot create {}", out.display()))?;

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

    let preload = preload(&container, &mut decoded, &out)?;
    write_jar(&out.join("classes.jar"), &decoded)?;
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
        write_jar(&out.join(format!("variants/{number}.jar")), &variant)?;
    }
    archives.insert("classes.jar".to_owned(), decoded.report());

    // Libraries and JDK: plain records only.
    for (input, output) in [("libs.jar", "libs.jar"), (INPUTS[2], "jdk.jar")] {
        let (decoded, _) = client.archive(&arguments.game.join(input))?;
        write_jar(&out.join(output), &decoded)?;
        archives.insert(input.to_owned(), decoded.report());
    }

    let inputs = INPUTS
        .iter()
        .map(|input| Ok(((*input).to_owned(), Input::of(&arguments.game.join(input))?)))
        .collect::<Result<_>>()?;
    let report = Report {
        jvm_sha256,
        inputs,
        archives,
        families: family_report,
        preload,
    };
    print_summary(&report);

    let report_path = out.join("report.json");
    fs::write(&report_path, serde_json::to_string_pretty(&report)? + "\n")
        .with_context(|| format!("cannot write {}", report_path.display()))?;
    println!("Written to {}", out.display());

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

/// SHA-256 of the client's `jvm.dll`, and its saved tables, format and cipher.
pub fn load(game: &Path, data: &Path) -> Result<(String, Tables, Format, Cipher)> {
    let jvm_sha256 = crate::sha256_file(&game.join("win64/java/bin/server/jvm.dll"))?;
    let tables = Tables::load(&data.join("jvm-tables.json"), &jvm_sha256)?;
    let format = Format::load(&data.join("formats"), &jvm_sha256)?;
    let cipher = Cipher::new(&tables.cipher)?;
    Ok((jvm_sha256, tables, format, cipher))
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

/// Open the preload class index: the record among the failed ones that the
/// key of the game's reader class opens. Written as `preload-classes.txt`.
fn preload(
    container: &Container,
    decoded: &mut Decoded,
    out: &Path,
) -> Result<Option<PreloadReport>> {
    let keys = preload::keys(decoded.classes.values().map(Vec::as_slice));
    let mut found = None;
    for entry in decoded.failures.keys() {
        let data = container.read(entry)?;
        if let Some(text) = keys.iter().find_map(|key| preload::decrypt(key, &data)) {
            found = Some((entry.clone(), text));
            break;
        }
    }
    let Some((entry, text)) = found else {
        return Ok(None);
    };

    let path = out.join("preload-classes.txt");
    fs::write(&path, &text).with_context(|| format!("cannot write {}", path.display()))?;
    decoded.failures.remove(&entry);
    let classes = text
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty())
        .count();
    Ok(Some(PreloadReport { entry, classes }))
}

// ---------------------------------------------------------------- output

/// Write classes and resources into a jar.
fn write_jar(path: &Path, decoded: &Decoded) -> Result<()> {
    let classes = decoded
        .classes
        .iter()
        .map(|(name, bytes)| (format!("{name}.class"), bytes.as_slice()));
    let resources = decoded
        .resources
        .iter()
        .map(|(name, bytes)| (name.clone(), bytes.as_slice()));
    Ok(sz_archive::jar::write(path, classes.chain(resources))?)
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

    match &report.preload {
        Some(preload) => println!(
            "preload class index: {}, {} classes",
            preload.entry, preload.classes
        ),
        None => println!("preload class index: not found"),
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
