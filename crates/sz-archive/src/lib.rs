//! The STALZONE class archive format.
//!
//! Every class of the client is a record named `md5(class name + salt)` and goes
//! through three layers: the record cipher, the scalar layer read by the game's
//! class parser, and the custom class format. This crate works on bytes only:
//! it knows nothing about game paths, the command line or Python.
//!
//! - [`tables`]: the tables of one `jvm.dll` build, loaded from `data/jvm-tables.json`.
//! - [`cipher`]: the record cipher and the scalar layer, in both directions.
//! - [`container`]: jar and jimage archives that hold the records.
//! - [`families`]: classes stored in several variants.
//! - [`find`]: the tables of a new `jvm.dll` build, found in its memory.
//! - [`jar`]: jars written the same way every time.
//! - [`preload`]: the encrypted index of every class name, one record of `classes.jar`.
//! - [`record`]: a decrypted record into a standard class file, with the format of the build.

pub mod build_cache;
pub mod cipher;
pub mod container;
pub mod families;
pub mod find;
pub mod fit;
pub mod jar;
pub mod preload;
pub mod record;
pub mod tables;

pub use cipher::{Cipher, Record};
pub use container::Container;
pub use record::{Class, Format};
pub use tables::Tables;

use std::path::PathBuf;

/// Everything that can go wrong in this crate. The message names the input and the problem.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot access {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("{path} is not a tables file: {source}")]
    Json {
        path: PathBuf,
        source: serde_json::Error,
    },

    #[error("tables format {0} is not supported (expected {expected})", expected = tables::FORMAT)]
    TablesFormat(u64),

    #[error("no tables for jvm.dll {0}: snapshot them for this build")]
    UnknownBuild(String),

    #[error("table {name}: {problem}")]
    InvalidTable { name: String, problem: String },

    #[error("archive: {0}")]
    Archive(String),

    #[error("archive has no entry {0}")]
    MissingEntry(String),

    #[error("record length {0} is not a positive multiple of 16")]
    RecordLength(usize),

    #[error("{0} is not an entry name (32 lowercase hex digits)")]
    EntryName(String),

    #[error("record has no complete E629 class header")]
    RecordHeader,

    #[error("format {name}: {problem}")]
    InvalidFormat { name: String, problem: String },

    #[error("record: {0}")]
    Record(String),
}

pub type Result<T> = std::result::Result<T, Error>;
