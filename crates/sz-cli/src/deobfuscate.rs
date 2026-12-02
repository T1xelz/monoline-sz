//! `sz deobfuscate`: step 2, from the jars of `sz decode` to clean jars.
//!
//! ```text
//! <in>  = out/decode:       classes.jar, variants/<n>.jar, libs.jar, jdk.jar
//! <out> = out/deobfuscate:  classes.jar, variants/<n>.jar, report.json
//! ```
//!
//! The work is done by the Java tool `sz-deobfuscator` (`jvm/deobfuscator`);
//! this command runs it on every jar and collects its reports. Done so far:
//! `fix` (castore/sastore by array type, nop padding removed).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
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

#[derive(Serialize)]
struct Report {
    fix: BTreeMap<String, FixReport>,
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
    };
    for jar in &jars {
        let fix = fix(
            &arguments.tool,
            &arguments.input.join(jar),
            &arguments.out.join(jar),
        )?;
        println!(
            "{jar}: {} classes, {} stores retyped, {} nops removed",
            fix.classes, fix.stores, fix.nops
        );
        report.fix.insert(jar.clone(), fix);
    }

    let report_path = arguments.out.join("report.json");
    fs::write(&report_path, serde_json::to_string_pretty(&report)? + "\n")
        .with_context(|| format!("cannot write {}", report_path.display()))?;
    println!("Written to {}", arguments.out.display());

    Ok(())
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

/// Run `sz-deobfuscator fix` on one jar.
fn fix(tool: &Path, input: &Path, output: &Path) -> Result<FixReport> {
    let mut command = Command::new(tool);
    if let Some(java_home) = java_home() {
        // Only for the tool: the user's own JAVA_HOME may point at another JDK.
        command.env("JAVA_HOME", java_home);
    }

    let result = command
        .arg("fix")
        .arg(input)
        .arg(output)
        .output()
        .with_context(|| format!("cannot run {}", tool.display()))?;

    let stdout = String::from_utf8_lossy(&result.stdout);
    let report: FixReport = serde_json::from_str(stdout.trim()).with_context(|| {
        format!(
            "sz-deobfuscator fix {} printed no report:\n{}",
            input.display(),
            String::from_utf8_lossy(&result.stderr)
        )
    })?;

    if !result.status.success() || !report.failures.is_empty() {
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
