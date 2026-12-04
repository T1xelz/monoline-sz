//! `sz`: the command line of the project.
//!
//! Each command is a thin layer over a library crate: it finds the inputs, runs
//! the library and reports. Commands live in their own files.

mod decode;
mod deobfuscate;
mod live;
mod patch;
mod remap;
mod runtime;
mod show;
mod tables;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use sha2::{Digest, Sha256};

/// Tools for the STALZONE client.
#[derive(Parser)]
#[command(name = "sz", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Steps 1 and 2: decode the client, then deobfuscate it; with --runtime,
    /// the game's classes come from the running game.
    Build(Build),

    /// Restore the client's classes into standard jars.
    Decode(decode::Arguments),

    /// Step 2: fix and deobfuscate the jars of sz decode.
    Deobfuscate(deobfuscate::Arguments),

    /// Step 4: find the game's classes and members in the jars of sz deobfuscate, write mappings.
    Remap(remap::Arguments),

    /// The tables of jvm.dll that decoding needs: status, check, snapshot.
    #[command(subcommand)]
    Tables(tables::Command),

    /// Read the running game: JVM layout, classes.
    #[command(subcommand)]
    Live(live::Command),
}

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
struct Build {
    #[command(flatten)]
    decode: decode::Arguments,

    /// Output folder of step 2.
    #[arg(long, default_value = "out/global/static/deobfuscate")]
    deobfuscate_out: PathBuf,

    /// Launcher of the Java tool, made by `gradlew installDist` in jvm/.
    #[arg(long, env = "SZ_DEOBFUSCATOR", default_value = deobfuscate::TOOL)]
    tool: PathBuf,

    /// Take the game's classes from the running game instead of the archive:
    /// the variants it loaded, as it runs them.
    #[arg(long)]
    runtime: bool,

    /// Output folder of --runtime: input/ for step 2, deobfuscate/ from it.
    #[arg(long, default_value = "out/global/runtime")]
    runtime_out: PathBuf,

    /// Id of the game process for --runtime, when several are running.
    #[arg(long)]
    pid: Option<u32>,

    /// Executable name of the game for --runtime.
    #[arg(long, default_value = "stalzonew.exe")]
    process: String,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Build(build) => {
            decode::run(&build.decode)?;
            let (input, out) = if build.runtime {
                let game = live::Game::new(build.pid, build.process, build.decode.data.clone());
                let input = build.runtime_out.join("input");
                runtime::run(&game, &build.decode.out, &input)?;
                (input, build.runtime_out.join("deobfuscate"))
            } else {
                (build.decode.out.clone(), build.deobfuscate_out)
            };
            deobfuscate::run(&deobfuscate::Arguments {
                input,
                out,
                tool: build.tool,
            })
        }
        Command::Decode(arguments) => decode::run(&arguments),
        Command::Deobfuscate(arguments) => deobfuscate::run(&arguments),
        Command::Remap(arguments) => remap::run(&arguments),
        Command::Tables(command) => tables::run(&command),
        Command::Live(command) => live::run(&command),
    }
}

/// SHA-256 of a file in lowercase hex: identifies a `jvm.dll` build.
fn sha256_file(path: &Path) -> Result<String> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(hex::encode(Sha256::digest(&data)))
}
