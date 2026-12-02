//! The STALZONE class archive format.
//!
//! Every class of the client is a record named `md5(class name + salt)` and goes
//! through three layers: the record cipher, the scalar layer read by the game's
//! class parser, and the custom class format. This crate works on bytes only:
//! it knows nothing about game paths, the command line or Python.
//!
//! - [`tables`]: the tables of one `jvm.dll` build, loaded from `data/jvm-tables.json`.
//! - [`cipher`]: the record cipher and the scalar layer, in both directions.

pub mod cipher;
pub mod tables;

pub use cipher::{Cipher, Record};
pub use tables::Tables;

use std::path::PathBuf;

/// Everything that can go wrong in this crate. The message names the input and the problem.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read {path}: {source}")]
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

    #[error("record length {0} is not a positive multiple of 16")]
    RecordLength(usize),

    #[error("{0} is not an entry name (32 lowercase hex digits)")]
    EntryName(String),

    #[error("record has no complete E629 class header")]
    RecordHeader,

    #[error("record header has an invalid constant pool count {0:#x}")]
    PoolCount(u16),
}

pub type Result<T> = std::result::Result<T, Error>;
