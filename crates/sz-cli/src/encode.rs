//! `sz encode`: standard class files → records the game's protected loader reads.
//!
//! ```text
//! <out>/<binary name>.e629   the encrypted record of each input (a/b/C → a.b.C.e629),
//!                            to store as the archive entry md5(name + salt)
//! ```
//!
//! The tables and format come from the installed client's `jvm.dll`, as for
//! `sz decode`. Classes with `invokedynamic` or `jsr`/`ret` are refused.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use sz_archive::record::encode_class;

use crate::decode;

// The doc comments are the --help text, so they are plain words, not Markdown.
#[allow(clippy::doc_markdown)]
#[derive(clap::Args)]
pub struct Arguments {
    /// Class files to encode.
    #[arg(required = true)]
    inputs: Vec<PathBuf>,

    /// Output folder. Default: next to each input.
    #[arg(long)]
    out: Option<PathBuf>,

    /// Client folder that holds classes.jar (bin_global or bin_ru).
    #[arg(long, env = "SZ_GAME")]
    game: PathBuf,

    /// Project data folder with jvm-tables.json and formats/.
    #[arg(long, env = "SZ_DATA", default_value = "data")]
    data: PathBuf,
}

pub fn run(arguments: &Arguments) -> Result<()> {
    let (_, tables, format, cipher) = decode::load(&arguments.game, &arguments.data)?;

    for input in &arguments.inputs {
        let class = fs::read(input).with_context(|| format!("cannot read {}", input.display()))?;
        let encoded = encode_class(&class, &tables, &format, &cipher)
            .with_context(|| format!("cannot encode {}", input.display()))?;

        let folder = match &arguments.out {
            Some(out) => out.clone(),
            None => input.parent().map(PathBuf::from).unwrap_or_default(),
        };
        fs::create_dir_all(&folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;

        let path = folder.join(format!("{}.e629", encoded.name.replace('/', ".")));
        fs::write(&path, &encoded.bytes)
            .with_context(|| format!("cannot write {}", path.display()))?;
        println!("{} (entry {})", path.display(), encoded.entry_name);
    }
    Ok(())
}
