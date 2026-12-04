//! `sz remap`: step 4. The remapper (Kotlin, `jvm/remapper`) finds the game's
//! classes and members by behaviour in the jars of `sz deobfuscate` and writes
//! the mappings that `jvm-native` reads.
//!
//! ```text
//! <out>/mappings.hpp       classes, methods, fields and variant detection for C++
//! <out>/mappings.json      the same, with the evidence and the closest found superclass
//! <out>/codec_tests.json   test vectors of the encoded fields
//! ```

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

use sz_process::Client;

use crate::deobfuscate::java_home;
use crate::outputs::{self, Outputs};

/// Launcher of the remapper, made by `gradlew installDist` in jvm/.
const TOOL: &str = "jvm/remapper/build/install/sz-remapper/bin/sz-remapper.bat";

/// Exit code of `remapper map` when a processor or a variant detection check failed.
const PROBLEMS: i32 = 2;

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    /// Output folder of sz deobfuscate: classes.jar and variants/<n>.jar.
    /// Default: out/<client>/static/deobfuscate.
    #[arg(long)]
    deobfuscated: Option<PathBuf>,

    /// Where the mappings are written. Default: out/<client>/mappings.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Whose classes these are: global or ru. Default: the client of SZ_GAME or of the running game.
    #[arg(long, env = "SZ_CLIENT")]
    client: Option<Client>,

    /// A class file dumped from the game (sz live dump), as <file> or
    /// <file>=<expected variant>: variant detection is checked on it too.
    #[arg(long)]
    live: Vec<String>,

    /// Launcher of the remapper, made by `gradlew installDist` in jvm/.
    #[arg(long, env = "SZ_REMAPPER", default_value = TOOL)]
    tool: PathBuf,
}

pub fn run(arguments: &Arguments) -> Result<()> {
    let outputs = || outputs::client(arguments.client, None).map(Outputs::of);
    let deobfuscated = match &arguments.deobfuscated {
        Some(folder) => folder.clone(),
        None => outputs()?.deobfuscate(),
    };
    let out = match &arguments.out {
        Some(folder) => folder.clone(),
        None => outputs()?.mappings(),
    };
    let mut command = Command::new(&arguments.tool);
    if let Some(java_home) = java_home() {
        // Only for the tool: the user's own JAVA_HOME may point at another JDK.
        command.env("JAVA_HOME", java_home);
    }
    command
        .arg("map")
        .arg("--deobfuscated")
        .arg(&deobfuscated)
        .arg("--out")
        .arg(&out);
    for live in &arguments.live {
        command.arg("--live").arg(live);
    }

    let status = command
        .status()
        .with_context(|| format!("cannot run {}", arguments.tool.display()))?;
    match status.code() {
        Some(0) => {
            println!("mappings in {}", out.display());
            Ok(())
        }
        Some(PROBLEMS) => bail!(
            "some classes were not found or a variant check failed; the mappings in {} are incomplete, see the log above",
            out.display()
        ),
        _ => bail!("the remapper failed: {status}"),
    }
}
