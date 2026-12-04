//! `sz format fit`: the record format fitted from records the game's parser
//! was traced on and the same classes in plain form (docs/data-discovery.md, 7b).
//!
//! The plain classes come from `sz live dump --all`: their header and pool are
//! the ones of the record. Each chosen record is run through the parser in
//! the emulator, walked along its plain class, and the walks together give
//! the formulas, tags and the parser's changes. With a saved format for the
//! build, the result is compared with it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use sz_archive::fit::events::{Change, changes, parsed};
use sz_archive::fit::walk::{Walk, walk};
use sz_archive::fit::{compare, pool};
use sz_archive::{Cipher, Container, Format};
use sz_jvm::{INSTRUCTIONS_PER_BYTE, Parser};

use crate::format::Game;

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Fit {
    #[command(flatten)]
    game: Game,

    /// The same classes in plain form: a jar of sz live dump --all.
    #[arg(long)]
    plain: PathBuf,

    /// Records to trace; more see more variants.
    #[arg(long, default_value_t = 200)]
    records: usize,

    /// Largest record to trace, in bytes: tracing time grows with the size.
    #[arg(long, default_value_t = 6000)]
    largest: usize,
}

/// Runs of the parser on one record before it counts as failed.
const ATTEMPTS: usize = 3;

/// A record with what the parser did to it and its plain class.
struct Traced {
    walk: Walk,
    changes: Vec<Change>,
}

pub fn run(arguments: &Fit) -> Result<()> {
    let started = Instant::now();
    let client = &arguments.game.client;
    let (process, jvm, jvm_sha256, tables) = arguments.game.open()?;
    let cipher = Cipher::new(&tables.cipher)?;
    let classes = Container::open(&client.game.join("classes.jar"))?;
    let plain = Container::open(&arguments.plain)?;

    let chosen = choose(&classes, &plain, &cipher, arguments)?;
    println!(
        "tracing {} records of classes.jar that are in {}",
        chosen.len(),
        arguments.plain.display()
    );

    let entry = arguments.game.entry;
    let done = AtomicUsize::new(0);
    let traced: Vec<Result<Traced, String>> = chosen
        .par_iter()
        .map_init(
            || Parser::new(&process, &jvm, entry).map_err(|error| error.to_string()),
            |parser, (name, entry_name)| {
                let parser = parser.as_ref().map_err(Clone::clone)?;
                let traced = trace(parser, &classes, &plain, &cipher, name, entry_name)
                    .map_err(|error| format!("{name}: {error:#}"));
                let count = done.fetch_add(1, Ordering::Relaxed) + 1;
                if count.is_multiple_of(10) {
                    println!(
                        "  {count} traced ({:.0} s)",
                        started.elapsed().as_secs_f64()
                    );
                }
                traced
            },
        )
        .collect();

    let mut records = Vec::new();
    let mut failed = Vec::new();
    for result in traced {
        match result {
            Ok(traced) => records.push(traced),
            Err(error) => failed.push(error),
        }
    }
    println!(
        "{} records walked, {} failed ({:.0} s)",
        records.len(),
        failed.len(),
        started.elapsed().as_secs_f64()
    );
    for error in failed.iter().take(5) {
        println!("  {error}");
    }
    if records.is_empty() {
        bail!("no record could be traced and walked");
    }

    let walked: Vec<(Walk, Vec<Change>)> = records
        .into_iter()
        .map(|traced| (traced.walk, traced.changes))
        .collect();
    let fitted = pool::fit(&walked);
    for problem in &fitted.problems {
        println!("  problem: {problem}");
    }

    match Format::load(&client.data.join("formats"), &jvm_sha256) {
        Ok(saved) => {
            let report = compare(&fitted, &saved, &tables);
            let same = report.iter().filter(|(_, same, _)| *same).count();
            println!(
                "compared with the saved format: {same} of {} places agree",
                report.len()
            );
            for (place, same, note) in &report {
                let mark = if *same { "  " } else { "! " };
                println!("{mark}{place}: {note}");
            }
        }
        Err(error) => println!("no saved format to compare with: {error}"),
    }
    Ok(())
}

/// Records of classes.jar whose class is in the plain jar, spread over the
/// sizes up to `largest`.
fn choose(
    classes: &Container,
    plain: &Container,
    cipher: &Cipher,
    arguments: &Fit,
) -> Result<Vec<(String, String)>> {
    let records: std::collections::HashSet<String> = classes.record_names()?.into_iter().collect();
    let mut candidates: Vec<(usize, String, String)> = Vec::new();
    for file in plain.names()? {
        let Some(name) = file.strip_suffix(".class") else {
            continue;
        };
        let entry_name = cipher.entry_name(name);
        if !records.contains(&entry_name) {
            continue;
        }
        let size = classes.read(&entry_name)?.len();
        if size <= arguments.largest {
            candidates.push((size, name.to_owned(), entry_name));
        }
    }
    if candidates.is_empty() {
        bail!(
            "no class of {} is a record of classes.jar",
            arguments.plain.display()
        );
    }
    candidates.sort();
    let step = (candidates.len() / arguments.records.max(1)).max(1);
    Ok(candidates
        .into_iter()
        .step_by(step)
        .take(arguments.records)
        .map(|(_, name, entry_name)| (name, entry_name))
        .collect())
}

fn trace(
    parser: &Parser<'_>,
    classes: &Container,
    plain: &Container,
    cipher: &Cipher,
    name: &str,
    entry_name: &str,
) -> Result<Traced> {
    let encrypted = classes.read(entry_name)?;
    let record = classes.read_record(cipher, entry_name, &Cipher::iv(entry_name)?)?;
    let class = plain
        .read(&format!("{name}.class"))
        .context("the plain class")?;

    // The emulator runs on pages of the live game; a lock another thread
    // holds at that moment can send the parser elsewhere, so try again.
    let mut last = None;
    for _ in 0..ATTEMPTS {
        let attempt = parser
            .trace(
                name,
                &encrypted,
                &record.stream,
                encrypted.len() * INSTRUCTIONS_PER_BYTE,
            )
            .map_err(anyhow::Error::from)
            .and_then(|traced| {
                if !traced.finish.returned {
                    bail!("the parser did not return");
                }
                let changes = changes(&record.stream, &traced.accesses);
                let walk = walk(&cipher.scalars(&parsed(&record.stream, &changes)), &class)?;
                Ok(Traced { walk, changes })
            });
        match attempt {
            Ok(traced) => return Ok(traced),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no attempt")))
}
