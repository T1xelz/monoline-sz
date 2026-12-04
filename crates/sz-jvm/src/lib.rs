//! Read the game's JVM from outside the process.
//!
//! - [`Layout`]: where the JVM keeps the members of its structures, measured on
//!   the running game ([`discover`]) and saved per `jvm.dll` build.
//! - [`system_loader_classes`]: the game's own classes.
//! - [`Jvm`]: names of any class, fields, methods, values of statics and objects,
//!   class files of loaded classes.
//!
//! Only reading: nothing here writes to the game.

mod class_file;
mod classes;
mod discover;
mod fields;
mod layout;
mod memory;
mod methods;
mod names;
mod parser;
mod runtime;
mod values;

use std::fs;
use std::path::Path;

use sha2::{Digest, Sha256};
use sz_archive::Format;
use sz_process::{LiveModule, Process};

pub use class_file::CodePool;
pub use classes::{LoadedClass, system_loader_classes};
pub use discover::discover;
pub use fields::Field;
pub use layout::Layout;
pub use methods::{Code, Handler, Method};
pub use parser::{DEFAULT_LIMIT, Parser, ParserTrace, StreamAccess};
pub use runtime::Jvm;
pub use values::{Object, Value};

/// Size of the compressed class space reservation, where every `Klass` lives.
const CLASS_SPACE_SIZE: u64 = 1 << 30;

/// Compressed pointers reach 32 GiB: `Klass` and Java heap addresses are below this.
const NARROW_LIMIT: u64 = 1 << 35;

/// Header of a Java array with compressed class pointers: mark word, class word, length.
/// Standard `HotSpot`, not reordered by the protector.
const ARRAY_LENGTH: u64 = 12;
const ARRAY_BASE: u64 = 16;

/// A saved layout counts as valid when it reads at least this many game classes.
const VALID_CLASS_COUNT: usize = 100;

/// Where a layout came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Saved,
    Measured,
}

/// The layout of this `jvm.dll`: the saved one when it still reads the game,
/// otherwise measured again and saved to `cache`.
///
/// # Errors
///
/// The saved layouts cannot be read or written, or measuring fails.
pub fn layout(
    process: &Process,
    jvm: &LiveModule,
    jvm_sha256: &str,
    cache: &Path,
    rediscover: bool,
) -> Result<(Layout, Origin)> {
    if !rediscover
        && let Some(saved) = Layout::load(cache, jvm_sha256)?
        && system_loader_classes(process, jvm, &saved)
            .is_ok_and(|classes| classes.len() >= VALID_CLASS_COUNT)
    {
        return Ok((saved, Origin::Saved));
    }

    let measured = discover(process, jvm, jvm_sha256)?;
    measured.save(cache)?;
    Ok((measured, Origin::Measured))
}

/// The game's JVM and the record format of its `jvm.dll`, with the layout and
/// formats from the project's `data` folder; a saved layout that no longer
/// reads the game is measured again and saved.
///
/// # Errors
///
/// `jvm.dll` cannot be read, the build has no record format, or the layout fails.
pub fn attach(process: Process, data: &Path) -> Result<(Jvm, Format)> {
    let module = process.module("jvm.dll")?;
    let bytes = fs::read(&module.path).map_err(|source| Error::Io {
        path: module.path.clone(),
        source,
    })?;
    let sha256 = hex::encode(Sha256::digest(&bytes));
    let (layout, _) = layout(
        &process,
        &module,
        &sha256,
        &data.join("jvm-layout.json"),
        false,
    )?;
    let format = Format::load(&data.join("formats"), &sha256)?;
    Ok((Jvm::open(process, &module, layout)?, format))
}

/// Reserved tails of the compressed class space: private regions that end exactly
/// [`CLASS_SPACE_SIZE`] after their allocation starts. The committed part, with the
/// classes, comes first in the same allocation.
fn class_space_reservations(process: &Process) -> Vec<sz_process::Region> {
    process
        .regions(0, NARROW_LIMIT)
        .into_iter()
        .filter(|region| {
            region.is_private()
                && region.is_reserved()
                && region.end() - region.allocation_base == CLASS_SPACE_SIZE
        })
        .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("JVM layout: {0}")]
    Layout(String),

    #[error("system classes: {0}")]
    Classes(String),

    #[error("class file: {0}")]
    ClassFile(String),

    #[error("class parser: {0}")]
    Parser(String),

    #[error(transparent)]
    Archive(#[from] sz_archive::Error),

    #[error(transparent)]
    Process(#[from] sz_process::Error),

    #[error("cannot read or write {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },

    #[error("{path} is not a layout file: {source}")]
    Json {
        path: std::path::PathBuf,
        source: serde_json::Error,
    },
}

pub type Result<T> = std::result::Result<T, Error>;
