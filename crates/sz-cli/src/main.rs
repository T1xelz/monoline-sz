//! `sz`: the command line of the project.
//!
//! Each command is a thin layer over a library crate: it finds the inputs, runs
//! the library and reports. Commands live in their own files.

mod decode;
mod deobfuscate;
mod tables;

use std::fs;
use std::path::Path;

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
    /// Restore the client's classes into standard jars.
    Decode(decode::Arguments),

    /// Step 2: fix and deobfuscate the jars of sz decode.
    Deobfuscate(deobfuscate::Arguments),

    /// The tables of jvm.dll that decoding needs: status, check, snapshot.
    #[command(subcommand)]
    Tables(tables::Command),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Decode(arguments) => decode::run(&arguments),
        Command::Deobfuscate(arguments) => deobfuscate::run(&arguments),
        Command::Tables(command) => tables::run(&command),
    }
}

/// SHA-256 of a file in lowercase hex: identifies a `jvm.dll` build.
fn sha256_file(path: &Path) -> Result<String> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    Ok(hex::encode(Sha256::digest(&data)))
}
