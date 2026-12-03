//! `sz live patch`: new bodies for methods of a loaded class, from an edited
//! class file. For now only the plan: what would be written, checked; nothing
//! is written to the game.
//!
//! ```text
//! <out>/<class>.after.jar   the class as it will be after the patch, as checked
//! ```

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use sz_patch::{Plan, Request, Status};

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
    #[arg(long, default_value = "out/decode")]
    decoded: PathBuf,

    /// Where the class after the patch is written.
    #[arg(long, default_value = "out/patch")]
    out: PathBuf,

    /// Launcher of the Java tool, made by `gradlew installDist` in jvm/.
    #[arg(long, env = "SZ_DEOBFUSCATOR", default_value = TOOL)]
    tool: PathBuf,
}

pub fn run(arguments: &Arguments) -> Result<()> {
    let edited = fs::read(&arguments.from)
        .with_context(|| format!("cannot read {}", arguments.from.display()))?;
    let (jvm, format) = arguments.game.jvm_and_format()?;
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

    let jar = arguments
        .out
        .join(format!("{}.after.jar", plan.class.replace('/', ".")));
    crate::jar::write(&jar, [(format!("{}.class", plan.class), after.as_slice())])?;
    deobfuscate::check(
        "check after the patch",
        &arguments.tool,
        std::slice::from_ref(&jar),
    )?;
    let classpath: Vec<PathBuf> = ["classes.jar", "libs.jar"]
        .iter()
        .map(|name| arguments.decoded.join(name))
        .collect();
    deobfuscate::verify(&arguments.tool, "after the patch", &jar, &classpath, 0)?;

    println!("plan checked, the class after it is in {}", jar.display());
    println!("nothing written: writing to the game comes in step 3e-3");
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
