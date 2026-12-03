//! `sz live`: read the running game. Nothing is written to it.

use std::path::PathBuf;

use anyhow::Result;
use clap::Subcommand;
use sz_jvm::{Layout, Origin};
use sz_process::{LiveModule, Process};

#[derive(Subcommand)]
pub enum Command {
    /// Where the JVM of this build keeps the members of its structures.
    Layout {
        #[command(flatten)]
        game: Game,

        /// Measure again even when a saved layout still reads the game.
        #[arg(long)]
        rediscover: bool,
    },

    /// Classes of the system class loader: the game's own classes.
    Classes {
        #[command(flatten)]
        game: Game,

        /// Show only names that contain this text.
        filter: Option<String>,
    },
}

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Game {
    /// Id of the game process, when several are running.
    #[arg(long)]
    pid: Option<u32>,

    /// Executable name of the game.
    #[arg(long, default_value = "stalzonew.exe")]
    process: String,

    /// Project data folder with jvm-layout.json.
    #[arg(long, env = "SZ_DATA", default_value = "data")]
    data: PathBuf,
}

pub fn run(command: &Command) -> Result<()> {
    match command {
        Command::Layout { game, rediscover } => {
            let (_, _, layout, origin) = game.open(*rediscover)?;
            let origin = match origin {
                Origin::Saved => "saved",
                Origin::Measured => "measured now and saved",
            };
            println!("layout: {origin}");
            println!("{}", serde_json::to_string_pretty(&layout)?);
            Ok(())
        }
        Command::Classes { game, filter } => {
            let (process, jvm, layout, _) = game.open(false)?;
            let classes = sz_jvm::system_loader_classes(&process, &jvm, &layout)?;

            let shown = classes.iter().filter(|class| {
                filter
                    .as_ref()
                    .is_none_or(|text| class.name.contains(text.as_str()))
            });
            for class in shown {
                println!("{:#014x} {}", class.address, class.name);
            }
            eprintln!("{} classes", classes.len());
            Ok(())
        }
    }
}

impl Game {
    /// The game process, its `jvm.dll` and the layout of that build.
    fn open(&self, rediscover: bool) -> Result<(Process, LiveModule, Layout, Origin)> {
        let process = match self.pid {
            Some(pid) => Process::open(pid)?,
            None => Process::find(&self.process)?,
        };
        let jvm = process.module("jvm.dll")?;
        let jvm_sha256 = crate::sha256_file(&jvm.path)?;
        eprintln!("process {}, jvm.dll {jvm_sha256}", process.pid());

        let (layout, origin) = sz_jvm::layout(
            &process,
            &jvm,
            &jvm_sha256,
            &self.data.join("jvm-layout.json"),
            rediscover,
        )?;
        Ok((process, jvm, layout, origin))
    }
}
