//! `sz deobfuscate`: step 2, from the jars of `sz decode` to clean jars.
//!
//! ```text
//! <in>  = out/decode:       classes.jar, variants/<n>.jar, libs.jar, jdk.jar
//! <out> = out/deobfuscate:  classes.jar, variants/<n>.jar, report.json
//! ```
//!
//! The work is done by the Java tool `sz-deobfuscator` (`jvm/deobfuscator`);
//! this command runs it and collects its reports. Done so far:
//!
//! 1. `fix`: castore/sastore by array type, nop padding removed, on every jar;
//! 2. `check`: structure checks of the base jar alone and with each variant.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Variants of every class family, as `sz decode` writes them.
const VARIANTS: usize = 10;

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    /// Output folder of sz decode.
    #[arg(long, default_value = "out/decode")]
    input: PathBuf,

    /// Output folder.
    #[arg(long, default_value = "out/deobfuscate")]
    out: PathBuf,

    /// Launcher of the Java tool, made by `gradlew installDist` in jvm/.
    #[arg(
        long,
        env = "SZ_DEOBFUSCATOR",
        default_value = "jvm/deobfuscator/build/install/sz-deobfuscator/bin/sz-deobfuscator.bat"
    )]
    tool: PathBuf,
}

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
struct CheckReport {
    classes: usize,
    variant_classes: usize,

    /// `<set>:<kind>` → messages, for example `variant3:inheritance_cycle`.
    problems: BTreeMap<String, Vec<String>>,
}

#[derive(Serialize)]
struct Report {
    fix: BTreeMap<String, FixReport>,
    check: Option<CheckReport>,
}

pub fn run(arguments: &Arguments) -> Result<()> {
    if !arguments.tool.is_file() {
        bail!(
            "{} is missing: build it with `cd jvm; .\\gradlew installDist`",
            arguments.tool.display()
        );
    }

    fs::create_dir_all(arguments.out.join("variants"))
        .with_context(|| format!("cannot create {}", arguments.out.display()))?;

    let mut jars = vec!["classes.jar".to_owned()];
    jars.extend((0..VARIANTS).map(|number| format!("variants/{number}.jar")));

    let mut report = Report {
        fix: BTreeMap::new(),
        check: None,
    };

    // 1. fix every jar.
    for jar in &jars {
        let fix = fix(
            &arguments.tool,
            &arguments.input.join(jar),
            &arguments.out.join(jar),
        )?;
        println!(
            "fix {jar}: {} classes, {} stores retyped, {} nops removed",
            fix.classes, fix.stores, fix.nops
        );
        report.fix.insert(jar.clone(), fix);
    }

    // 2. check the base jar alone and with each variant in place.
    let mut check_arguments: Vec<OsString> =
        vec!["check".into(), arguments.out.join("classes.jar").into()];
    for jar in &jars[1..] {
        check_arguments.push("--variant".into());
        check_arguments.push(arguments.out.join(jar).into());
    }
    let (_, check): (bool, CheckReport) = run_tool(&arguments.tool, &check_arguments)?;
    let problem_count: usize = check.problems.values().map(Vec::len).sum();
    println!(
        "check: {} classes and {} variant classes, {problem_count} problems",
        check.classes, check.variant_classes
    );

    let problems = summarize(&check.problems);
    report.check = Some(check);

    // The report is written even when the checks fail, so that it can be read.
    let report_path = arguments.out.join("report.json");
    fs::write(&report_path, serde_json::to_string_pretty(&report)? + "\n")
        .with_context(|| format!("cannot write {}", report_path.display()))?;

    if problem_count > 0 {
        bail!(
            "structure checks failed ({}):\n{problems}",
            report_path.display()
        );
    }

    println!("Written to {}", arguments.out.display());
    Ok(())
}

/// Run `sz-deobfuscator fix` on one jar; a class it cannot fix fails the run.
fn fix(tool: &Path, input: &Path, output: &Path) -> Result<FixReport> {
    let arguments: Vec<OsString> = vec!["fix".into(), input.into(), output.into()];
    let (success, report): (bool, FixReport) = run_tool(tool, &arguments)?;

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

/// Run one command of the tool. It prints one line of JSON, read as `T`;
/// returns whether it exited with 0, and that report.
fn run_tool<T: DeserializeOwned>(tool: &Path, arguments: &[OsString]) -> Result<(bool, T)> {
    let mut command = Command::new(tool);
    if let Some(java_home) = java_home() {
        // Only for the tool: the user's own JAVA_HOME may point at another JDK.
        command.env("JAVA_HOME", java_home);
    }

    let result = command
        .args(arguments)
        .output()
        .with_context(|| format!("cannot run {}", tool.display()))?;

    let stdout = String::from_utf8_lossy(&result.stdout);
    let report = serde_json::from_str(stdout.trim()).with_context(|| {
        format!(
            "sz-deobfuscator {} printed no report:\n{}",
            arguments.first().unwrap_or(&OsString::new()).display(),
            String::from_utf8_lossy(&result.stderr)
        )
    })?;

    Ok((result.status.success(), report))
}

/// JDK 25, which the tool is built for: `SZ_JAVA_HOME`, or the newest Temurin 25
/// that `winget configure` installs. `None` leaves `JAVA_HOME` as it is.
fn java_home() -> Option<PathBuf> {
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
