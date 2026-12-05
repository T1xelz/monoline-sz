//! `sz format`: the record format of a `jvm.dll` build (docs/data-discovery.md, 7b).
//!
//! ```text
//! sz format trace <class>     run the game's parser on one record in the emulator,
//!                             show how it changes the stream
//! sz format fit --plain <jar> fit the format from traced records and the same
//!                             classes in plain form (format_fit.rs)
//! ```

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use sz_archive::fit::Access;
use sz_archive::fit::events::{changes, parsed, scalar_read_end};
use sz_archive::fit::walk::walk;
use sz_archive::{Cipher, Container, Tables};
use sz_jvm::{INSTRUCTIONS_PER_BYTE, Parser, ParserTrace};
use sz_process::{LiveModule, Process};

use crate::tables::Client;

const KNOWN_BUILD: &str = "39719e60586819b11dee9dc04ed64077da8f7d09ad1025a0b148d7b9f78a44cb";

#[derive(clap::Subcommand)]
pub enum Command {
    /// Run the game's class parser on one record in the emulator and show how it changes the stream.
    Trace(Trace),

    /// Fit the record format from records traced in the emulator and the same classes in plain form.
    Fit(crate::format_fit::Fit),
}

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Game {
    #[command(flatten)]
    pub client: Client,

    /// Id of the game process, when several are running.
    #[arg(long)]
    pid: Option<u32>,

    /// Executable name of the game.
    #[arg(long, default_value = "stalzonew.exe")]
    process: String,

    /// RVA of the parser wrapper (inside JVM_DefineClassWithSource) in jvm.dll.
    /// Required for builds without a known parser entry.
    #[arg(long, value_parser = parse_rva)]
    entry: Option<u32>,
}

impl Game {
    pub fn parser_entry(&self, jvm_sha256: &str) -> Result<u32> {
        if let Some(entry) = self.entry {
            return Ok(entry);
        }
        if jvm_sha256 == KNOWN_BUILD {
            return Ok(0x1de_3890);
        }
        bail!("no known parser entry for jvm.dll {jvm_sha256}; pass --entry for this build");
    }

    /// The game process, its jvm.dll, the hash of it and the cipher of its saved tables.
    pub fn open(&self) -> Result<(Process, LiveModule, String, Tables)> {
        let process = match self.pid {
            Some(pid) => Process::open(pid)?,
            None => Process::find(&self.process)?,
        };
        let jvm = process.module("jvm.dll")?;
        let jvm_sha256 = crate::sha256_file(&jvm.path)?;
        let tables = Tables::load(&self.client.tables_path(), &jvm_sha256)?;
        Ok((process, jvm, jvm_sha256, tables))
    }
}

#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Trace {
    #[command(flatten)]
    game: Game,

    /// Class name of a classes.jar record (as in preload-classes.txt).
    class: String,

    /// Write the stream as the parser left it to this file.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Write every access of the parser to the stream to this file, one per line.
    #[arg(long)]
    accesses: Option<PathBuf>,

    /// Walk the record along the class from this jar (sz live dump) and show the pool.
    #[arg(long)]
    plain: Option<PathBuf>,
}

pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Trace(trace) => run_trace(trace),
        Command::Fit(fit) => crate::format_fit::run(fit),
    }
}

fn run_trace(arguments: &Trace) -> Result<()> {
    let client = &arguments.game.client;
    let (process, jvm, jvm_sha256, tables) = arguments.game.open()?;
    let parser_entry = arguments.game.parser_entry(&jvm_sha256)?;
    let cipher = Cipher::new(&tables.cipher)?;

    let classes = Container::open(&client.game.join("classes.jar"))?;
    let entry = cipher.entry_name(&arguments.class);
    let encrypted = classes
        .read(&entry)
        .with_context(|| format!("{} is not in classes.jar", arguments.class))?;
    let record = classes.read_record(&cipher, &entry, &Cipher::iv(&entry)?)?;

    let started = Instant::now();
    let parser = Parser::new(&process, &jvm, parser_entry)?;
    let trace = parser.trace(
        &arguments.class,
        &encrypted,
        &record.stream,
        encrypted.len() * INSTRUCTIONS_PER_BYTE,
    )?;
    println!(
        "{} bytes, {} accesses to the stream, returned: {} ({:.1} s)",
        record.stream.len(),
        trace.accesses.len(),
        trace.finish.returned,
        started.elapsed().as_secs_f64()
    );
    println!(
        "scalar reads through {:#x} (exclusive), return value {:#x}",
        scalar_read_end(&trace.accesses),
        trace.finish.rax
    );

    let last = trace.final_stream(&record.stream);
    report_changes(&trace, &record.stream, &last);
    if let Some(plain) = &arguments.plain {
        let class = Container::open(plain)?.read(&format!("{}.class", arguments.class))?;
        let changes = changes(&record.stream, &trace.accesses);
        let read = parsed(&record.stream, &changes);
        match walk(&cipher.scalars(&read), &class) {
            Ok(walked) => {
                println!("walked: {:?}", walked.header);
                for entry in &walked.entries {
                    println!(
                        "  {:#06x} tag {:#04x} ({}) variant {:x?} {:?}",
                        entry.start, entry.tag, entry.standard, entry.variant, entry.payload
                    );
                    for change in changes
                        .iter()
                        .filter(|change| (entry.start..entry.start + 4).contains(&change.cursor))
                    {
                        println!(
                            "    at +{}: {:x?}",
                            change.cursor - entry.start,
                            change.kind
                        );
                    }
                }
            }
            Err(error) => println!("walk failed: {error}"),
        }
    }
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

pub fn parse_rva(text: &str) -> Result<u32, std::num::ParseIntError> {
    let digits = text.trim_start_matches("0x");
    u32::from_str_radix(digits, 16)
}
