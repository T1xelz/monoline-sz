//! `sz`: the command line of the project.
//!
//! Each command is a thin layer over a library crate: it finds the inputs, runs
//! the library and reports. Commands live in their own files.

mod decode;

use clap::{Parser, Subcommand};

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
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Decode(arguments) => decode::run(&arguments),
    }
}
