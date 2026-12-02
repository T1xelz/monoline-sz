//! `sz tables`: the tables of `jvm.dll` that decoding needs.
//!
//! ```text
//! sz tables status                  which jvm.dll the client ships, what the project has for it
//! sz tables check                   decode classes.jar with the saved tables, without the game
//! sz tables snapshot                take the tables again from the running game, check, save
//! sz tables snapshot --dump FILE    the same from a saved dump of jvm.dll
//! ```
//!
//! Snapshot reads every table where the saved locations say. Finding the tables
//! of a new `jvm.dll` build, whose locations are not known yet, is not done yet.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use sz_archive::record::restore;
use sz_archive::{Cipher, Container, Format, Tables};
use sz_process::{Dump, Memory, Process};

/// Share of classes.jar records that must restore for tables to count as right.
/// The rest are class family variants (another IV) and one blob.
const REQUIRED_SHARE: f64 = 0.9;

#[derive(clap::Subcommand)]
pub enum Command {
    /// Which jvm.dll the client ships and whether the project has its tables and format.
    Status(Client),

    /// Decode classes.jar with the saved tables; the game is not needed.
    Check(Client),

    /// Take the tables again from the running game or a dump of jvm.dll, check and save them.
    Snapshot(Snapshot),
}

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Client {
    /// Client folder that holds classes.jar (bin_global or bin_ru).
    #[arg(long, env = "SZ_GAME")]
    game: PathBuf,

    /// Project data folder with jvm-tables.json and formats/.
    #[arg(long, env = "SZ_DATA", default_value = "data")]
    data: PathBuf,
}

#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Snapshot {
    #[command(flatten)]
    client: Client,

    /// Read a saved dump of jvm.dll instead of the running game.
    #[arg(long, conflicts_with_all = ["pid", "process"])]
    dump: Option<PathBuf>,

    /// Id of the game process, when several are running.
    #[arg(long)]
    pid: Option<u32>,

    /// Executable name of the game.
    #[arg(long, default_value = "stalzonew.exe")]
    process: String,

    /// Check the tables but do not save them.
    #[arg(long)]
    dry_run: bool,
}

pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Status(client) => status(client),
        Command::Check(client) => check(client),
        Command::Snapshot(snapshot) => take_snapshot(snapshot),
    }
}

fn status(client: &Client) -> Result<()> {
    let jvm_sha256 = client.jvm_sha256()?;
    println!("jvm.dll {jvm_sha256}");

    match Tables::load(&client.tables_path(), &jvm_sha256) {
        Ok(tables) => println!(
            "tables: saved, {} locations in jvm.dll known",
            tables.locations.len()
        ),
        Err(error) => println!("tables: {error}"),
    }

    match Format::load(&client.data.join("formats"), &jvm_sha256) {
        Ok(_) => println!("format: saved"),
        Err(error) => println!("format: {error}"),
    }

    Ok(())
}

fn check(client: &Client) -> Result<()> {
    let jvm_sha256 = client.jvm_sha256()?;
    let tables = Tables::load(&client.tables_path(), &jvm_sha256)?;
    let format = Format::load(&client.data.join("formats"), &jvm_sha256)?;

    verify(&client.game, &tables, &format)?;
    println!("The saved tables decode this client.");
    Ok(())
}

fn take_snapshot(snapshot: &Snapshot) -> Result<()> {
    let client = &snapshot.client;

    // The build: of the dumped jvm.dll (the installed one), or of the module in the game.
    let (jvm_sha256, memory): (String, Box<dyn Memory>) = if let Some(dump) = &snapshot.dump {
        (client.jvm_sha256()?, Box::new(Dump::open(dump)?))
    } else {
        let process = match snapshot.pid {
            Some(pid) => Process::open(pid)?,
            None => Process::find(&snapshot.process)?,
        };
        let module = process.module("jvm.dll")?;
        println!(
            "process {}, jvm.dll from {}",
            process.pid(),
            module.path.display()
        );
        (crate::sha256_file(&module.path)?, Box::new(module))
    };

    let layout = Tables::load(&client.tables_path(), &jvm_sha256).with_context(|| {
        format!("no saved locations for jvm.dll {jvm_sha256}: finding the tables of a new build is not done yet")
    })?;
    let format = Format::load(&client.data.join("formats"), &jvm_sha256)?;

    let tables = Tables::read(&jvm_sha256, &layout, |rva, length| {
        memory.read(rva, length).map_err(|error| error.to_string())
    })?;
    println!(
        "read {} tables from jvm.dll {jvm_sha256}",
        tables.locations.len()
    );

    verify(&client.game, &tables, &format)?;

    if tables == layout {
        println!("The tables are the same as the saved ones.");
    } else {
        println!("The tables differ from the saved ones.");
    }

    if snapshot.dry_run {
        println!("--dry-run: not saved.");
    } else {
        tables.save(&client.tables_path())?;
        println!("Saved to {}", client.tables_path().display());
    }
    Ok(())
}

/// Restore every record of classes.jar; enough of them must restore.
fn verify(game: &Path, tables: &Tables, format: &Format) -> Result<()> {
    let cipher = Cipher::new(&tables.cipher)?;
    let container = Container::open(&game.join("classes.jar"))?;
    let records = container.record_names()?;

    let restored = records
        .par_iter()
        .filter(|entry| {
            Cipher::iv(entry)
                .and_then(|iv| container.read_record(&cipher, entry, &iv))
                .and_then(|record| restore(&record, tables, format))
                .is_ok()
        })
        .count();

    println!(
        "classes.jar: {restored} of {} records restore",
        records.len()
    );

    #[allow(clippy::cast_precision_loss)] // counts are far below 2^52
    let share = restored as f64 / records.len().max(1) as f64;
    if share < REQUIRED_SHARE {
        bail!(
            "only {:.1} % of the records restore, {:.0} % are needed: these tables do not fit the client",
            share * 100.0,
            REQUIRED_SHARE * 100.0
        );
    }
    Ok(())
}

impl Client {
    fn jvm_sha256(&self) -> Result<String> {
        crate::sha256_file(&self.game.join("win64/java/bin/server/jvm.dll"))
    }

    fn tables_path(&self) -> PathBuf {
        self.data.join("jvm-tables.json")
    }
}
