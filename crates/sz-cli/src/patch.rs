//! `sz live patch`: new bodies for methods of a loaded class, from an edited
//! class file. Without `--apply` only the plan, checked; with it the backup is
//! saved, the code written and the class dumped again to see it took.
//! `sz live restore` takes a patch back from its backup.
//!
//! ```text
//! <out>/<class>.after.jar   the class as it will be after the patch, as checked
//! out/<client>/runtime/patches/*.json   backups, one for each applied patch
//! ```

use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use sz_jvm::Jvm;
use sz_patch::{Backup, Plan, Request, Status};

use crate::deobfuscate::{self, TOOL};
use crate::live::Game;

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    #[command(flatten)]
    game: Game,

    /// The loaded class (a.b.C or a/b/C).
    class: String,

    /// The edited class file: usually from sz live dump, its method bodies changed.
    #[arg(long)]
    from: PathBuf,

    /// Only this method.
    #[arg(long)]
    method: Option<String>,

    /// Only this overload of --method, e.g. (I)V.
    #[arg(long, requires = "method")]
    descriptor: Option<String>,

    /// Output folder of sz decode: the client's classes, for the verifier.
    /// Default: out/<client>/static/decode.
    #[arg(long)]
    decoded: Option<PathBuf>,

    /// Where the class after the patch is written. Default: out/<client>/runtime/patch.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Launcher of the Java tool, made by `gradlew installDist` in jvm/.
    #[arg(long, env = "SZ_DEOBFUSCATOR", default_value = TOOL)]
    tool: PathBuf,

    /// Write the patch to the game, after saving a backup.
    #[arg(long)]
    apply: bool,

    /// Where the backup is saved; it must not exist. Default: out/<client>/runtime/patches/<time>-<pid>-<class>.json.
    #[arg(long, requires = "apply")]
    backup: Option<PathBuf>,
}

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Restore {
    #[command(flatten)]
    game: Game,

    /// The backup sz live patch --apply saved.
    backup: PathBuf,
}

pub fn run(arguments: &Arguments) -> Result<()> {
    let edited = fs::read(&arguments.from)
        .with_context(|| format!("cannot read {}", arguments.from.display()))?;
    let (jvm, format, identity) = arguments.game.session()?;
    let request = Request {
        class: &arguments.class,
        edited: &edited,
        method: arguments.method.as_deref(),
        descriptor: arguments.descriptor.as_deref(),
    };
    let plan = sz_patch::plan(&jvm, &format, &request)?;
    show(&plan);

    if !plan.is_ready() {
        bail!("blocked: nothing will be written");
    }
    let Some(after) = &plan.after else {
        println!("nothing to patch");
        return Ok(());
    };

    let out = match &arguments.out {
        Some(folder) => folder.clone(),
        None => arguments.game.outputs()?.patch(),
    };
    let decoded = match &arguments.decoded {
        Some(folder) => folder.clone(),
        None => arguments.game.outputs()?.decode(),
    };
    let jar = out.join(format!("{}.after.jar", plan.class.replace('/', ".")));
    sz_archive::jar::write(&jar, [(format!("{}.class", plan.class), after.as_slice())])?;
    deobfuscate::check(
        "check after the patch",
        &arguments.tool,
        std::slice::from_ref(&jar),
    )?;
    let classpath: Vec<PathBuf> = ["classes.jar", "libs.jar"]
        .iter()
        .map(|name| decoded.join(name))
        .collect();
    deobfuscate::verify(&arguments.tool, "after the patch", &jar, &classpath, 0)?;

    println!("plan checked, the class after it is in {}", jar.display());
    if !arguments.apply {
        println!("nothing written: add --apply to write it to the game");
        return Ok(());
    }

    let backup = Backup::of(&plan, identity)?;
    let path = if let Some(path) = &arguments.backup {
        path.clone()
    } else {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        let class = plan.class.rsplit('/').next().unwrap_or(&plan.class);
        arguments
            .game
            .outputs()?
            .patches()
            .join(format!("{time}-{}-{class}.json", backup.identity.pid))
    };
    backup.save(&path)?;
    println!("backup: {}", path.display());

    write(&jvm, &backup, false)?;
    if let Err(error) = backup.check_dump(&jvm, &format, true) {
        write(&jvm, &backup, true).context("and taking the patch back failed")?;
        bail!("{error}; the patch is taken back");
    }
    println!(
        "patched: {} methods, the class in memory is the one checked",
        backup.methods.len()
    );
    Ok(())
}

pub fn restore(arguments: &Restore) -> Result<()> {
    let backup = Backup::load(&arguments.backup)?;
    let (jvm, format, identity) = arguments.game.session()?;
    backup.check(&jvm, &identity)?;
    write(&jvm, &backup, true)?;
    backup.check_dump(&jvm, &format, false)?;
    println!(
        "restored: {} methods of {}, the class in memory is the one before the patch",
        backup.methods.len(),
        backup.class
    );
    Ok(())
}

/// Apply the backup's patch, or with `restoring` take it back.
fn write(jvm: &Jvm, backup: &Backup, restoring: bool) -> Result<()> {
    let game = sz_patch::Game::open(jvm)?;
    sz_patch::write_changes(&game, &backup.changes(restoring))?;
    Ok(())
}

fn show(plan: &Plan) {
    println!("{} (Klass {:#x})", plan.class, plan.klass);
    for method in &plan.methods {
        let status = match &method.status {
            Status::Unchanged => "unchanged".to_owned(),
            Status::Ready(write) => {
                format!("ready: {} bytes at {:#x}", write.patch.len(), write.address)
            }
            Status::Blocked(reason) => format!("blocked: {reason}"),
        };
        println!("  {}{}  {status}", method.name, method.descriptor);
    }
}
