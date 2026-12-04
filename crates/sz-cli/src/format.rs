//! `sz format`: the record format of a `jvm.dll` build (docs/data-discovery.md, 7b).
//!
//! ```text
//! sz format trace <class>     run the game's parser on one record in the emulator,
//!                             show how it changes the stream
//! ```

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use sz_archive::fit::Access;
use sz_archive::{Cipher, Container, Tables};
use sz_jvm::{DEFAULT_LIMIT, Parser, ParserTrace};
use sz_process::Process;

use crate::tables::Client;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run the game's class parser on one record in the emulator and show how it changes the stream.
    Trace(Trace),
}

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Trace {
    #[command(flatten)]
    client: Client,

    /// Class name of a classes.jar record (as in preload-classes.txt).
    class: String,

    /// Id of the game process, when several are running.
    #[arg(long)]
    pid: Option<u32>,

    /// Executable name of the game.
    #[arg(long, default_value = "stalzonew.exe")]
    process: String,

    /// RVA of the parser wrapper (inside JVM_DefineClassWithSource) in jvm.dll.
    /// shortcut: the default is the known build's; find it for a new build (7d).
    #[arg(long, value_parser = parse_rva, default_value = "0x1de3890")]
    entry: u32,

    /// Write the stream as the parser left it to this file.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Write every access of the parser to the stream to this file, one per line.
    #[arg(long)]
    accesses: Option<PathBuf>,
}

pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Trace(trace) => run_trace(trace),
    }
}

fn run_trace(arguments: &Trace) -> Result<()> {
    let client = &arguments.client;
    let process = match arguments.pid {
        Some(pid) => Process::open(pid)?,
        None => Process::find(&arguments.process)?,
    };
    let jvm = process.module("jvm.dll")?;
    let jvm_sha256 = crate::sha256_file(&jvm.path)?;
    let tables = Tables::load(&client.tables_path(), &jvm_sha256)?;
    let cipher = Cipher::new(&tables.cipher)?;

    let classes = Container::open(&client.game.join("classes.jar"))?;
    let entry = cipher.entry_name(&arguments.class);
    let encrypted = classes
        .read(&entry)
        .with_context(|| format!("{} is not in classes.jar", arguments.class))?;
    let record = classes.read_record(&cipher, &entry, &Cipher::iv(&entry)?)?;

    let started = Instant::now();
    let parser = Parser::new(&process, &jvm, arguments.entry)?;
    let trace = parser.trace(&arguments.class, &encrypted, &record.stream, DEFAULT_LIMIT)?;
    println!(
        "{} bytes, {} accesses to the stream, returned: {} ({:.1} s)",
        record.stream.len(),
        trace.accesses.len(),
        trace.finish.returned,
        started.elapsed().as_secs_f64()
    );

    let last = trace.final_stream(&record.stream);
    report_changes(&trace, &record.stream, &last);
    if let Some(path) = &arguments.accesses {
        let lines: String = trace
            .accesses
            .iter()
            .map(|access| match access {
                Access::Read { offset, size } => format!(
                    "r {offset:#x} {size}
"
                ),
                Access::Write { offset, bytes } => {
                    format!(
                        "w {offset:#x} {}
",
                        hex::encode(bytes)
                    )
                }
            })
            .collect();
        std::fs::write(path, lines).with_context(|| format!("cannot write {}", path.display()))?;
    }
    if let Some(out) = &arguments.out {
        std::fs::write(out, &last).with_context(|| format!("cannot write {}", out.display()))?;
        println!("Saved to {}", out.display());
    }
    Ok(())
}

/// The bytes the parser changed, as xor masks over runs of changed bytes.
fn report_changes(trace: &ParserTrace, stream: &[u8], last: &[u8]) {
    let reads = trace
        .accesses
        .iter()
        .filter_map(|access| match access {
            Access::Read { offset, size } => Some(offset + size),
            Access::Write { .. } => None,
        })
        .max()
        .unwrap_or(0);
    println!("read up to offset {reads:#x}");

    let mut runs: Vec<(usize, usize)> = Vec::new();
    for at in (0..stream.len()).filter(|&at| stream[at] != last[at]) {
        match runs.last_mut() {
            Some((_, end)) if at <= *end + 1 => *end = at,
            _ => runs.push((at, at)),
        }
    }
    println!("{} changed runs:", runs.len());
    for (start, end) in runs {
        let mask: Vec<u8> = (start..=end).map(|at| stream[at] ^ last[at]).collect();
        let mask = hex::encode(mask);
        println!("  {start:#06x} +{:<3} {mask}", end - start + 1);
    }
}

fn parse_rva(text: &str) -> Result<u32, std::num::ParseIntError> {
    let digits = text.trim_start_matches("0x");
    u32::from_str_radix(digits, 16)
}
