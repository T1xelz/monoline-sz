//! `sz live show`: one loaded class to read, as a `javap` listing and as Java
//! source from Vineflower (`sz-deobfuscator show`).
//!
//! ```text
//! <out>/<a.b.C>.class       the class file, rebuilt from the game
//! <out>/<a.b.C>.javap.txt   javap -c -p -s -constants
//! <out>/<a.b.C>.java        Vineflower; not written for an inner class alone
//! ```

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::deobfuscate::{self, TOOL};
use crate::live::Game;

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    #[command(flatten)]
    game: Game,

    /// The loaded class (a.b.C or a/b/C) or its Klass address (0x…).
    class: String,

    /// Where the files are written. Default: out/<client>/runtime/show.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Output folder of sz decode: the client's classes, as libraries for the
    /// decompiler. Default: out/<client>/static/decode.
    #[arg(long)]
    decoded: Option<PathBuf>,

    /// Launcher of the Java tool, made by `gradlew installDist` in jvm/.
    #[arg(long, env = "SZ_DEOBFUSCATOR", default_value = TOOL)]
    tool: PathBuf,
}

/// The JSON line `sz-deobfuscator show` prints.
#[derive(Deserialize)]
struct Report {
    javap: String,
    java: Option<String>,
    problems: Vec<String>,
}

pub fn run(arguments: &Arguments) -> Result<()> {
    let out = match &arguments.out {
        Some(folder) => folder.clone(),
        None => arguments.game.outputs()?.show(),
    };
    let decoded = match &arguments.decoded {
        Some(folder) => folder.clone(),
        None => arguments.game.outputs()?.decode(),
    };
    let (jvm, format) = arguments.game.jvm_and_format()?;
    let klass = jvm.find_class(&arguments.class)?;
    let bytes = jvm.class_file(klass, &format)?;
    let name = jvm.class_label(klass).replace('/', ".");

    fs::create_dir_all(&out).with_context(|| format!("cannot create {}", out.display()))?;
    let class_file = out.join(format!("{name}.class"));
    fs::write(&class_file, &bytes)
        .with_context(|| format!("cannot write {}", class_file.display()))?;
    println!("class: {}", class_file.display());

    let mut tool_arguments: Vec<OsString> =
        vec!["show".into(), class_file.into(), out.clone().into()];
    for jar in ["classes.jar", "libs.jar"] {
        let library = decoded.join(jar);
        if library.is_file() {
            tool_arguments.push("--lib".into());
            tool_arguments.push(library.into());
        }
    }
    let (_, report): (bool, Report) =
        deobfuscate::run_tool(&arguments.tool, &tool_arguments, None)?;

    println!("javap: {}", report.javap);
    if let Some(java) = &report.java {
        println!("java: {java}");
    }
    for problem in &report.problems {
        eprintln!("  {problem}");
    }
    if report.java.is_none() {
        bail!("no Java source: {}", report.problems.join("; "));
    }
    Ok(())
}
