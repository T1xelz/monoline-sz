//! `sz format fit`: the record format fitted from records the game's parser
//! was traced on and the same classes in plain form (docs/data-discovery.md, 7b).
//!
//! The plain classes come from `sz live dump --all`: their header and pool are
//! the ones of the record. Each chosen record is run through the parser in
//! the emulator, walked along its plain class, and the walks together give
//! the formulas, tags and the parser's changes. With a saved format for the
//! build, the result is compared with it.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde_json::{Value, json};
use sz_archive::fit::events::{Change, changes, parsed, scalar_read_end};
use sz_archive::fit::walk::{Walk, rare_tags, walk};
use sz_archive::fit::{Report, compare, method_flag_values, pool};
use sz_archive::{Cipher, Container, Format, Tables};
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

    /// Archive of encrypted records. Defaults to classes.jar in the client folder.
    #[arg(long)]
    archive: Option<PathBuf>,

    /// Records to trace; more see more variants.
    #[arg(long, default_value = "200")]
    records: std::num::NonZeroUsize,

    /// Largest record to trace, in bytes: tracing time grows with the size.
    #[arg(long, default_value_t = 6000)]
    largest: usize,

    /// Save a JSON report with candidates and evidence counts. Creates a new file.
    #[arg(long)]
    report: Option<PathBuf>,

    /// Omit every class selected in this previous JSON fit report.
    #[arg(long)]
    exclude_sample: Option<PathBuf>,

    /// Include rare method flag combinations in the stratified sample.
    #[arg(long)]
    method_flags: bool,

    /// Train method flags on earlier fit reports and verify on other classes.
    #[arg(long)]
    method_training: Vec<PathBuf>,

    /// Fail unless the requested number of records all trace and walk.
    #[arg(long)]
    require_all: bool,
}

/// Runs of the parser on one record before it counts as failed.
const ATTEMPTS: usize = 3;

pub fn run(arguments: &Fit) -> Result<()> {
    let started = Instant::now();
    let client = &arguments.game.client;
    let (process, jvm, jvm_sha256, tables) = arguments.game.open()?;
    let entry = arguments.game.parser_entry(&jvm_sha256)?;
    let cipher = Cipher::new(&tables.cipher)?;
    let archive = arguments
        .archive
        .clone()
        .unwrap_or_else(|| client.game.join("classes.jar"));
    let classes = Container::open(&archive)?;
    let plain = Container::open(&arguments.plain)?;

    let training = MethodTraining::load(&arguments.method_training, &jvm_sha256)?;
    let chosen = choose(&classes, &plain, &cipher, arguments, training.classes)?;
    print_selection(chosen.len(), &archive, &arguments.plain);

    let done = AtomicUsize::new(0);
    let trace_one = |parser: &Parser<'_>, (name, entry_name): &(String, String)| {
        trace(parser, &classes, &plain, &cipher, name, entry_name)
            .map_err(|error| format!("{name}: {error:#}"))
    };
    let mut traced: Vec<_> = chosen
        .par_iter()
        .map_init(
            || Parser::new(&process, &jvm, entry).map_err(|error| error.to_string()),
            |parser, record| {
                let parser = parser.as_ref().map_err(Clone::clone)?;
                let traced = trace_one(parser, record);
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
    let retried = traced.iter().filter(|result| result.is_err()).count();
    if retried > 0 {
        println!("retrying {retried} failed records serially");
        retry_failures(&mut traced, &chosen, |record| {
            let parser = Parser::new(&process, &jvm, entry).map_err(|error| error.to_string())?;
            trace_one(&parser, record)
        });
    }

    let mut records = Vec::new();
    let mut failed = Vec::new();
    for result in traced {
        match result {
            Ok(traced) => records.push(traced),
            Err(error) => failed.push(error),
        }
    }
    print_progress(records.len(), &failed, started);
    if records.is_empty() {
        bail!("no record could be traced and walked");
    }

    let fitted = fit_with_flags(&records, &training.pairs)?;
    for problem in &fitted.problems {
        println!("  problem: {problem}");
    }

    let comparison = compare_saved(&client.data.join("formats"), &jvm_sha256, &fitted, &tables)?;
    if let Some(path) = &arguments.report {
        write_report(
            path,
            &json!({
                "version": 1,
                "jvm_sha256": jvm_sha256,
                "parser_entry": entry,
                "plain_jar": arguments.plain,
                "classes_jar": arguments.archive.is_none().then_some(&archive),
                "record_archive": archive,
                "record_limit": arguments.records,
                "largest_record": arguments.largest,
                "excluded_sample": arguments.exclude_sample,
                "sample_method_flags": arguments.method_flags,
                "method_training": arguments.method_training,
                "chosen_classes": chosen.iter().map(|(name, _)| name).collect::<Vec<_>>(),
                "retried_records": retried,
                "recovered_records": retried - failed.len(),
                "failures": failed,
                "fit": fitted,
                "comparison": comparison,
            }),
        )?;
        println!("saved fit report to {}", path.display());
    }
    validate_run(arguments, records.len(), chosen.len(), &fitted)
}

fn validate_run(
    arguments: &Fit,
    walked: usize,
    selected: usize,
    fitted: &pool::FittedPool,
) -> Result<()> {
    if arguments.require_all && walked != arguments.records.get() {
        bail!(
            "walked {} of {} requested records ({} selected)",
            walked,
            arguments.records,
            selected
        );
    }
    if !arguments.method_training.is_empty()
        && fitted
            .methods
            .as_ref()
            .is_some_and(|methods| methods.flags.missed > 0)
    {
        bail!("method flag formula disagrees with holdout observations");
    }
    Ok(())
}

fn fit_with_flags(
    records: &[(Walk, Vec<Change>)],
    training: &BTreeSet<(u16, u16)>,
) -> Result<pool::FittedPool> {
    let mut fitted = pool::fit(records);
    if !training.is_empty() {
        fitted
            .methods
            .as_mut()
            .context("no method evidence in the held-out records")?
            .verify_flags(training)?;
    }
    Ok(fitted)
}

fn print_selection(count: usize, archive: &Path, plain: &Path) {
    println!(
        "tracing {count} records of {} that are in {}",
        archive.display(),
        plain.display()
    );
}

fn print_progress(records: usize, failed: &[String], started: Instant) {
    println!(
        "{records} records walked, {} failed ({:.0} s)",
        failed.len(),
        started.elapsed().as_secs_f64()
    );
    for error in failed.iter().take(5) {
        println!("  {error}");
    }
}

fn retry_failures<T, R>(
    results: &mut [Result<R, String>],
    requests: &[T],
    mut retry: impl FnMut(&T) -> Result<R, String>,
) {
    for (result, request) in results.iter_mut().zip(requests) {
        if let Err(first) = result {
            *result = retry(request).map_err(|last| format!("{first}; serial retry: {last}"));
        }
    }
}

fn compare_saved(
    directory: &Path,
    jvm_sha256: &str,
    fitted: &pool::FittedPool,
    tables: &Tables,
) -> Result<Option<Report>> {
    match Format::load(directory, jvm_sha256) {
        Ok(saved) => {
            let report = compare(fitted, &saved, tables);
            let same = report.iter().filter(|(_, same, _)| *same).count();
            println!(
                "compared with the saved format: {same} of {} places agree",
                report.len()
            );
            for (place, same, note) in &report {
                let mark = if *same { "  " } else { "! " };
                println!("{mark}{place}: {note}");
            }
            Ok(Some(report))
        }
        Err(sz_archive::Error::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {
            println!("no saved format to compare with for {jvm_sha256}");
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

fn write_report(path: &Path, report: &Value) -> Result<()> {
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(directory)
        .with_context(|| format!("create temporary report in {}", directory.display()))?;
    serde_json::to_writer_pretty(&mut temporary, report)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary
        .persist_noclobber(path)
        .with_context(|| format!("save report to {}", path.display()))?;
    Ok(())
}

struct Candidate {
    size: usize,
    name: String,
    entry: String,
    features: BTreeSet<Feature>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Feature {
    Pool(u8),
    MethodFlags(u16),
}

#[derive(serde::Deserialize)]
struct PreviousSample {
    chosen_classes: HashSet<String>,
}

#[derive(Default)]
struct MethodTraining {
    classes: HashSet<String>,
    pairs: BTreeSet<(u16, u16)>,
}

#[derive(serde::Deserialize)]
struct TrainingReport {
    version: u8,
    jvm_sha256: String,
    chosen_classes: HashSet<String>,
    fit: TrainingFit,
}

#[derive(serde::Deserialize)]
struct TrainingFit {
    methods: TrainingMethods,
}

#[derive(serde::Deserialize)]
struct TrainingMethods {
    flag_pairs: BTreeSet<(u16, u16)>,
}

impl MethodTraining {
    fn load(paths: &[PathBuf], sha: &str) -> Result<Self> {
        let mut training = Self::default();
        for path in paths {
            let bytes = std::fs::read(path)
                .with_context(|| format!("read method training report {}", path.display()))?;
            let report: TrainingReport = serde_json::from_slice(&bytes)
                .with_context(|| format!("invalid method training report {}", path.display()))?;
            if report.version != 1
                || report.jvm_sha256 != sha
                || report.chosen_classes.is_empty()
                || report.fit.methods.flag_pairs.is_empty()
            {
                bail!(
                    "invalid method observations or wrong JVM build in {}",
                    path.display()
                );
            }
            training.classes.extend(report.chosen_classes);
            training.pairs.extend(report.fit.methods.flag_pairs);
        }
        Ok(training)
    }
}

/// Encrypted archive records whose class is in the plain jar.
fn choose(
    classes: &Container,
    plain: &Container,
    cipher: &Cipher,
    arguments: &Fit,
    mut excluded: HashSet<String>,
) -> Result<Vec<(String, String)>> {
    let records: HashSet<String> = classes.record_names()?.into_iter().collect();
    if let Some(path) = &arguments.exclude_sample {
        let bytes = std::fs::read(path)
            .with_context(|| format!("read sample report {}", path.display()))?;
        excluded.extend(
            serde_json::from_slice::<PreviousSample>(&bytes)
                .with_context(|| format!("invalid sample report {}", path.display()))?
                .chosen_classes,
        );
    }
    let mut candidates = Vec::new();
    let mut unsupported = 0;
    for file in plain.names()? {
        let Some(name) = file.strip_suffix(".class") else {
            continue;
        };
        if excluded.contains(name) {
            continue;
        }
        let entry_name = cipher.entry_name(name);
        if !records.contains(&entry_name) {
            continue;
        }
        let size = classes.read(&entry_name)?.len();
        if size <= arguments.largest {
            let class = plain.read(&file)?;
            let Ok(tags) = rare_tags(&class) else {
                unsupported += 1;
                continue;
            };
            let mut features: BTreeSet<_> = tags.into_iter().map(Feature::Pool).collect();
            if arguments.method_flags {
                features.extend(
                    method_flag_values(&class)
                        .into_iter()
                        .map(Feature::MethodFlags),
                );
            }
            candidates.push(Candidate {
                size,
                name: name.to_owned(),
                entry: entry_name,
                features,
            });
        }
    }
    if candidates.is_empty() {
        bail!(
            "no supported class of {} matches a record of at most {} bytes ({unsupported} invalid or unsupported pools)",
            arguments.plain.display(),
            arguments.largest
        );
    }
    if unsupported > 0 {
        println!("skipped {unsupported} classes with invalid or unsupported pools");
    }
    candidates.sort_unstable_by(|a, b| (a.size, &a.name).cmp(&(b.size, &b.name)));
    let chosen = sample(&candidates, arguments.records.get());
    Ok(chosen
        .into_iter()
        .map(|index| {
            let candidate = &candidates[index];
            (candidate.name.clone(), candidate.entry.clone())
        })
        .collect())
}

/// Reserve up to half the budget for evenly spread examples of rare kinds.
/// Fill the rest across the size range, including its upper end.
fn sample(candidates: &[Candidate], limit: usize) -> BTreeSet<usize> {
    let limit = limit.min(candidates.len());
    let mut by_tag: BTreeMap<Feature, Vec<usize>> = BTreeMap::new();
    for (index, candidate) in candidates.iter().enumerate() {
        for &tag in &candidate.features {
            by_tag.entry(tag).or_default().push(index);
        }
    }
    let mut groups: Vec<_> = by_tag.into_values().collect();
    groups.sort_by_key(Vec::len);
    let mut chosen = BTreeSet::new();
    let rare_budget = limit / 2;
    let per_tag = rare_budget.div_ceil(groups.len().max(1));
    for mut group in groups {
        group.retain(|index| !chosen.contains(index));
        let count = per_tag.min(group.len()).min(rare_budget - chosen.len());
        chosen.extend(spread(&group, count));
    }
    let remaining: Vec<_> = (0..candidates.len())
        .filter(|index| !chosen.contains(index))
        .collect();
    let count = limit - chosen.len();
    chosen.extend(spread(&remaining, count));
    chosen
}

fn spread(indices: &[usize], count: usize) -> impl Iterator<Item = usize> + '_ {
    (0..count).map(move |slot| {
        let index = if count == 1 {
            indices.len() / 2
        } else {
            slot * (indices.len() - 1) / (count - 1)
        };
        indices[index]
    })
}

fn trace(
    parser: &Parser<'_>,
    classes: &Container,
    plain: &Container,
    cipher: &Cipher,
    name: &str,
    entry_name: &str,
) -> Result<(Walk, Vec<Change>)> {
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
                let walk = walk(&cipher.scalars(&parsed(&record.stream, &changes)), &class)?
                    .with_scalar_read_end(scalar_read_end(&traced.accesses));
                Ok((walk, changes))
            });
        match attempt {
            Ok(traced) => return Ok(traced),
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no attempt")))
}

#[cfg(test)]
mod tests {
    use super::{Candidate, Feature, retry_failures, sample, write_report};
    use serde_json::json;

    #[test]
    fn sample_covers_rare_tags_and_fills_budget_without_duplicates() {
        let candidates: Vec<_> = (0..20)
            .map(|size| Candidate {
                size,
                name: String::new(),
                entry: String::new(),
                features: match size {
                    7 => [Feature::MethodFlags(4), Feature::Pool(8)].into(),
                    9 => [Feature::Pool(8)].into(),
                    _ => [].into(),
                },
            })
            .collect();
        assert_eq!(sample(&candidates, 6), [0, 5, 7, 9, 13, 19].into());
        assert_eq!(sample(&candidates, 100).len(), candidates.len());
        assert_eq!(sample(&candidates, 1), [10].into());
        assert!(sample(&[], 3).is_empty());
    }

    #[test]
    fn report_round_trips_and_preserves_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fit.json");
        let report = json!({"fit": {"records": 2}});
        write_report(&path, &report).unwrap();
        assert!(write_report(&path, &json!({"fit": null})).is_err());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved, report);
    }

    #[test]
    fn retries_only_failures_and_preserves_sample_order() {
        let mut results = [Err("first".into()), Ok(20), Err("initial".into())];
        let mut attempted = Vec::new();
        retry_failures(&mut results, &[10, 20, 30], |&request| {
            attempted.push(request);
            if request == 10 {
                Ok(request)
            } else {
                Err("still failed".into())
            }
        });
        assert_eq!(attempted, [10, 30]);
        assert_eq!(
            results,
            [
                Ok(10),
                Ok(20),
                Err("initial; serial retry: still failed".into())
            ]
        );
    }
}
