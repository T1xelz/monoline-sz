//! `sz deobfuscate`: step 2, from the jars of `sz decode` to clean jars.
//!
//! ```text
//! <in>  = out/<client>/static/decode:       classes.jar, variants/<n>.jar, libs.jar, jdk.jar
//!                                         (no variants/ for classes from the running game)
//! <out> = out/<client>/static/deobfuscate:  classes.jar, variants/<n>.jar, report.json,
//!                                         logs/ (narumi), work/ (intermediate jars,
//!                                         deleted after a successful run)
//! ```
//!
//! The work is done by the Java tool `sz-deobfuscator` (`jvm/deobfuscator`);
//! this command runs it and collects its reports. Done so far:
//!
//! 1. `fix`: castore/sastore by array type, nop padding removed, on every jar;
//! 2. `check`: structure checks of the base jar alone and with each variant;
//! 3. `transform`: narumi, strings.dat inlined and flow cleaned, on the base jar
//!    with libs.jar and jdk.jar as libraries, and on each variant with the base
//!    jar (without the family classes) added;
//! 4. final checks: `check` again on the results, no constant-index string table
//!    read left, and `verify`: every class linked in `HotSpot`, the largest
//!    classes decompiled with Vineflower.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sz_process::Client;
use zip::write::{SimpleFileOptions, ZipWriter};
use zip::{CompressionMethod, DateTime, ZipArchive};

use crate::outputs::{self, Outputs};

/// Variants of every class family, as `sz decode` writes them.
const VARIANTS: usize = 10;

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    /// Output folder of sz decode. Default: out/<client>/static/decode.
    #[arg(long)]
    pub input: Option<PathBuf>,

    /// Output folder. Default: out/<client>/static/deobfuscate.
    #[arg(long)]
    pub out: Option<PathBuf>,

    /// Whose results these are: global or ru. Default: the client of SZ_GAME or of the running game.
    #[arg(long, env = "SZ_CLIENT")]
    pub client: Option<Client>,

    /// Launcher of the Java tool, made by `gradlew installDist` in jvm/.
    #[arg(long, env = "SZ_DEOBFUSCATOR", default_value = TOOL)]
    pub tool: PathBuf,
}

/// Where `gradlew installDist` puts the launcher of the Java tool.
pub const TOOL: &str = "jvm/deobfuscator/build/install/sz-deobfuscator/bin/sz-deobfuscator.bat";

/// Largest classes of the base jar decompiled as a smoke test.
const DECOMPILE_SAMPLE: usize = 3;

/// The JSON line `sz-deobfuscator fix` prints.
#[derive(Debug, Deserialize, Serialize)]
struct FixReport {
    classes: usize,
    changed: usize,
    stores: usize,
    nops: usize,
    failures: Vec<Failure>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Failure {
    entry: String,
    error: String,
}

/// The JSON line `sz-deobfuscator check` prints.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct CheckReport {
    classes: usize,
    variant_classes: usize,

    /// `<set>:<kind>` → messages, for example `variant3:inheritance_cycle`.
    problems: BTreeMap<String, Vec<String>>,
}

/// The JSON line `sz-deobfuscator transform` prints.
#[derive(Debug, Deserialize, Serialize)]
struct TransformReport {
    classes: usize,

    /// `<decryptor class>.<field>` that holds the strings.
    string_table: String,
    reads_before: Reads,
    reads_after: Reads,

    /// Classes that still read the string table after the run.
    remaining_reads: Vec<RemainingReads>,

    /// Errors narumi logged; any of them fails the run.
    errors: Vec<String>,
}

/// Reads of the string table: with a constant index, and all of them.
#[derive(Debug, Deserialize, Serialize)]
struct Reads {
    constant: usize,
    all: usize,
}

#[derive(Debug, Deserialize, Serialize)]
struct RemainingReads {
    class: String,
    constant: usize,
    all: usize,
}

/// The JSON line `sz-deobfuscator verify` prints.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct VerifyReport {
    classes: usize,
    linked: usize,

    /// Classes no jar holds (server classes), and how many classes need them.
    absent_classes: usize,
    needing_absent: usize,
    absent_sample: Vec<Absent>,

    decompiled: Vec<Decompiled>,
    problems: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Absent {
    class: String,
    needed_by: usize,
}

#[derive(Debug, Deserialize, Serialize)]
struct Decompiled {
    class: String,
    characters: usize,
}

#[derive(Default, Serialize)]
struct Report {
    fix: BTreeMap<String, FixReport>,
    check: Option<CheckReport>,
    transform: BTreeMap<String, TransformReport>,
    final_check: Option<CheckReport>,
    verify: BTreeMap<String, VerifyReport>,
}

/// Where everything goes in the output folder.
struct Layout {
    /// The output of `sz decode` read.
    input: PathBuf,
    out: PathBuf,
}

impl Layout {
    /// A jar after `fix`, by its name in `sz decode`'s output.
    fn fixed(&self, jar: &str) -> PathBuf {
        self.out.join("work/fixed").join(jar)
    }

    fn log(&self, name: &str) -> PathBuf {
        self.out.join("logs").join(format!("{name}.log"))
    }
}

pub fn run(arguments: &Arguments) -> Result<()> {
    if !arguments.tool.is_file() {
        bail!(
            "{} is missing: build it with `cd jvm; .\\gradlew installDist`",
            arguments.tool.display()
        );
    }

    let outputs = || outputs::client(arguments.client, None).map(Outputs::of);
    let layout = Layout {
        input: match &arguments.input {
            Some(input) => input.clone(),
            None => outputs()?.decode(),
        },
        out: match &arguments.out {
            Some(out) => out.clone(),
            None => outputs()?.deobfuscate(),
        },
    };
    for folder in ["variants", "logs", "work/fixed/variants"] {
        let path = layout.out.join(folder);
        fs::create_dir_all(&path).with_context(|| format!("cannot create {}", path.display()))?;
    }

    let mut jars = vec!["classes.jar".to_owned()];
    if layout.input.join("variants").is_dir() {
        jars.extend((0..VARIANTS).map(|number| format!("variants/{number}.jar")));
    }

    let mut report = Report::default();
    let result = steps(arguments, &layout, &jars, &mut report);

    // The report is written even when a step fails, so that it can be read.
    let report_path = layout.out.join("report.json");
    fs::write(&report_path, serde_json::to_string_pretty(&report)? + "\n")
        .with_context(|| format!("cannot write {}", report_path.display()))?;

    // On failure work/ stays, to look at the jars of the step that failed.
    result.with_context(|| format!("report: {}", report_path.display()))?;
    let work = layout.out.join("work");
    fs::remove_dir_all(&work).with_context(|| format!("cannot delete {}", work.display()))?;
    println!("Written to {}", layout.out.display());
    Ok(())
}

fn steps(
    arguments: &Arguments,
    layout: &Layout,
    jars: &[String],
    report: &mut Report,
) -> Result<()> {
    let tool = arguments.tool.as_path();

    // 1. fix every jar.
    for jar in jars {
        let fix = fix(tool, &layout.input.join(jar), &layout.fixed(jar))?;
        println!(
            "fix {jar}: {} classes, {} stores retyped, {} nops removed",
            fix.classes, fix.stores, fix.nops
        );
        report.fix.insert(jar.clone(), fix);
    }

    // 2. check the base jar alone and with each variant in place.
    let fixed: Vec<PathBuf> = jars.iter().map(|jar| layout.fixed(jar)).collect();
    report.check = Some(check("check", tool, &fixed)?);

    // 3. transform the base jar, then every variant with the base jar as a library.
    let libraries = [layout.input.join("libs.jar"), layout.input.join("jdk.jar")];
    let base = transform(
        tool,
        layout,
        "classes",
        &layout.fixed("classes.jar"),
        &layout.out.join("classes.jar"),
        &libraries,
    )?;
    report.transform.insert("classes.jar".to_owned(), base);

    // The base jar holds one variant of every family; the library must not hold a second copy.
    let base_library = layout.out.join("work/base-without-families.jar");
    if let Some(first) = jars.get(1) {
        without_classes_of(
            &layout.fixed("classes.jar"),
            &layout.fixed(first),
            &base_library,
        )?;
    }
    let variant_libraries = [base_library, libraries[0].clone(), libraries[1].clone()];

    for (number, jar) in jars[1..].iter().enumerate() {
        let name = format!("variant{number}");
        let variant = transform(
            tool,
            layout,
            &name,
            &layout.fixed(jar),
            &layout.out.join(jar),
            &variant_libraries,
        )?;
        report.transform.insert(jar.clone(), variant);
    }

    // 4. final checks: structure again, no string table read left, HotSpot and Vineflower.
    let results: Vec<PathBuf> = jars.iter().map(|jar| layout.out.join(jar)).collect();
    report.final_check = Some(check("final check", tool, &results)?);

    let left: Vec<String> = report
        .transform
        .iter()
        .filter(|(_, transform)| transform.reads_after.constant > 0)
        .map(|(jar, transform)| format!("{jar}: {}", transform.reads_after.constant))
        .collect();
    if !left.is_empty() {
        bail!(
            "constant-index string table reads are left: {}",
            left.join(", ")
        );
    }

    let base = verify(
        tool,
        "classes.jar",
        &results[0],
        &libraries,
        DECOMPILE_SAMPLE,
    )?;
    report.verify.insert("classes.jar".to_owned(), base);

    // A variant comes first on the class path, so it replaces the base copy of its classes.
    let variant_classpath = [
        results[0].clone(),
        libraries[0].clone(),
        libraries[1].clone(),
    ];
    for (jar, path) in jars[1..].iter().zip(&results[1..]) {
        let variant = verify(tool, jar, path, &variant_classpath, 0)?;
        report.verify.insert(jar.clone(), variant);
    }

    Ok(())
}

/// Run `sz-deobfuscator check` on the base jar (first) and the variants; problems fail the run.
pub(crate) fn check(label: &str, tool: &Path, jars: &[PathBuf]) -> Result<CheckReport> {
    let mut arguments: Vec<OsString> = vec!["check".into(), jars[0].clone().into()];
    for jar in &jars[1..] {
        arguments.push("--variant".into());
        arguments.push(jar.clone().into());
    }

    let (_, check): (bool, CheckReport) = run_tool(tool, &arguments, None)?;
    let problem_count: usize = check.problems.values().map(Vec::len).sum();
    println!(
        "{label}: {} classes and {} variant classes, {problem_count} problems",
        check.classes, check.variant_classes
    );

    if problem_count > 0 {
        bail!("{label} found problems:\n{}", summarize(&check.problems));
    }
    Ok(check)
}

/// Run `sz-deobfuscator verify` on one jar; problems fail the run.
pub(crate) fn verify(
    tool: &Path,
    name: &str,
    jar: &Path,
    classpath: &[PathBuf],
    decompile: usize,
) -> Result<VerifyReport> {
    let mut arguments: Vec<OsString> = vec!["verify".into(), jar.into()];
    for path in classpath {
        arguments.push("--classpath".into());
        arguments.push(path.into());
    }
    arguments.push("--decompile".into());
    arguments.push(decompile.to_string().into());

    let (success, report): (bool, VerifyReport) = run_tool(tool, &arguments, None)?;
    println!(
        "verify {name}: {} of {} classes linked, {} need {} classes the client does not ship, {} decompiled",
        report.linked,
        report.classes,
        report.needing_absent,
        report.absent_classes,
        report.decompiled.len()
    );

    if !success || !report.problems.is_empty() {
        bail!(
            "verify found {} problems in {name}; first: {}",
            report.problems.len(),
            report
                .problems
                .first()
                .map(String::as_str)
                .unwrap_or_default()
        );
    }
    Ok(report)
}

/// Run `sz-deobfuscator fix` on one jar; a class it cannot fix fails the run.
fn fix(tool: &Path, input: &Path, output: &Path) -> Result<FixReport> {
    let arguments: Vec<OsString> = vec!["fix".into(), input.into(), output.into()];
    let (success, report): (bool, FixReport) = run_tool(tool, &arguments, None)?;

    if !success || !report.failures.is_empty() {
        let first = report
            .failures
            .first()
            .map(|failure| format!("{}: {}", failure.entry, failure.error))
            .unwrap_or_default();
        bail!(
            "fix failed on {} classes of {}; first: {first}",
            report.failures.len(),
            input.display()
        );
    }

    Ok(report)
}

/// Run `sz-deobfuscator transform` on one jar; narumi's log goes to `logs/transform-<name>.log`.
fn transform(
    tool: &Path,
    layout: &Layout,
    name: &str,
    input: &Path,
    output: &Path,
    libraries: &[PathBuf],
) -> Result<TransformReport> {
    let mut arguments: Vec<OsString> = vec!["transform".into(), input.into(), output.into()];
    for library in libraries {
        arguments.push("--lib".into());
        arguments.push(library.into());
    }

    let log = layout.log(&format!("transform-{name}"));
    let (success, report): (bool, TransformReport) = run_tool(tool, &arguments, Some(&log))?;
    println!(
        "transform {name}: {} classes, string table {}, constant reads {} -> {}, {} classes still read it",
        report.classes,
        report.string_table,
        report.reads_before.constant,
        report.reads_after.constant,
        report.remaining_reads.len()
    );

    if !success || !report.errors.is_empty() {
        bail!(
            "narumi logged {} errors on {} ({}); first: {}",
            report.errors.len(),
            input.display(),
            log.display(),
            report
                .errors
                .first()
                .map(String::as_str)
                .unwrap_or_default()
        );
    }
    Ok(report)
}

/// Copy `base` without the classes `variant` holds: a library for the variant runs.
fn without_classes_of(base: &Path, variant: &Path, output: &Path) -> Result<()> {
    let open = |path: &Path| -> Result<ZipArchive<File>> {
        let file = File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
        Ok(ZipArchive::new(file)?)
    };

    let skipped: BTreeSet<String> = open(variant)?
        .file_names()
        .filter_map(|name| name.ok().map(String::from))
        .collect();
    let mut base = open(base)?;

    let file =
        File::create(output).with_context(|| format!("cannot create {}", output.display()))?;
    let mut jar = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default());

    for index in 0..base.len() {
        let mut entry = base.by_index(index)?;
        let name = entry.name()?.into_owned();
        if skipped.contains(&name) {
            continue;
        }

        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        jar.start_file(name, options)?;
        jar.write_all(&data)?;
    }

    jar.finish()?.flush()?;
    Ok(())
}

/// Run one command of the tool. Its stdout is one line of JSON, read as `T`;
/// its stderr goes to `log` when given. Returns whether it exited with 0, and the report.
pub(crate) fn run_tool<T: DeserializeOwned>(
    tool: &Path,
    arguments: &[OsString],
    log: Option<&Path>,
) -> Result<(bool, T)> {
    let mut command = Command::new(tool);
    if let Some(java_home) = java_home() {
        // Only for the tool: the user's own JAVA_HOME may point at another JDK.
        command.env("JAVA_HOME", java_home);
    }

    let result = command
        .args(arguments)
        .output()
        .with_context(|| format!("cannot run {}", tool.display()))?;

    if let Some(log) = log {
        fs::write(log, &result.stderr)
            .with_context(|| format!("cannot write {}", log.display()))?;
    }

    let stdout = String::from_utf8_lossy(&result.stdout);
    let report = serde_json::from_str(stdout.trim()).with_context(|| {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let tail: Vec<&str> = stderr.lines().rev().take(20).collect();
        format!(
            "sz-deobfuscator {} printed no report; end of its log:\n{}",
            arguments.first().unwrap_or(&OsString::new()).display(),
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        )
    })?;

    Ok((result.status.success(), report))
}

/// JDK 25, which the tool is built for: `SZ_JAVA_HOME`, or the newest Temurin 25
/// that `winget configure` installs. `None` leaves `JAVA_HOME` as it is.
pub(crate) fn java_home() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("SZ_JAVA_HOME") {
        return Some(PathBuf::from(path));
    }

    let adoptium = Path::new(r"C:\Program Files\Eclipse Adoptium");
    let mut jdks: Vec<PathBuf> = fs::read_dir(adoptium)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("jdk-25"))
        })
        .collect();

    jdks.sort();
    jdks.pop()
}

/// `  kind: count, e.g. first message` per kind of problem.
fn summarize(problems: &BTreeMap<String, Vec<String>>) -> String {
    problems
        .iter()
        .map(|(kind, messages)| {
            let first = messages.first().map(String::as_str).unwrap_or_default();
            format!("  {kind}: {}, e.g. {first}", messages.len())
        })
        .collect::<Vec<_>>()
        .join("\n")
}
