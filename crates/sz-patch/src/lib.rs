//! Patch method bodies of a class loaded in the game, from an edited class
//! file. See `docs/live.md`, "Правка (3e)".
//!
//! - `plan.rs`: what to write, checked against the class in memory.
//! - `compare.rs`: method bodies compared as the JVM runs them.
//! - `backup.rs`: the record saved before writing, to restore from.
//! - `apply.rs`: writing the changes, read back and rolled back on failure.
//! - `game.rs`: the running game as the target of the writes.

mod apply;
mod backup;
mod compare;
mod game;
mod plan;

pub use apply::{Change, Target, write_changes};
pub use backup::{Backup, Identity, Saved};
pub use game::Game;
pub use plan::{MethodPlan, Plan, Request, Status, Write, plan};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The patch cannot be made; the message says why.
    #[error("{0}")]
    Refused(String),

    #[error(transparent)]
    Jvm(#[from] sz_jvm::Error),

    #[error(transparent)]
    Archive(#[from] sz_archive::Error),

    #[error(transparent)]
    Process(#[from] sz_process::Error),

    #[error("{path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
}

pub type Result<T> = std::result::Result<T, Error>;
