//! Read the memory of `jvm.dll`, from the running game or from a saved dump.
//!
//! Both sources answer the same question: "N bytes at this offset from the start
//! of `jvm.dll`" ([`Memory`]). Code that takes tables from `jvm.dll` does not know
//! where the bytes come from.
//!
//! - [`dump`]: a dump of `jvm.dll` saved as a PE file (for example by `vid`).
//! - [`live`]: the module loaded in a running process; read only.

pub mod dump;
pub mod live;

pub use dump::Dump;
pub use live::{LiveModule, Process};

/// Bytes of `jvm.dll` by offset from its start (relative virtual address).
pub trait Memory {
    /// Read `length` bytes at `rva`.
    ///
    /// # Errors
    ///
    /// Some of the bytes are not in the module or cannot be read.
    fn read(&self, rva: u32, length: usize) -> Result<Vec<u8>>;
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot read {path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },

    #[error("{0} is not a PE file")]
    NotPe(String),

    #[error("{length} bytes at {rva:#x} are outside the module")]
    OutsideModule { rva: u32, length: usize },

    #[error("no process named {0}")]
    NoProcess(String),

    #[error("{0}")]
    Windows(String),
}

pub type Result<T> = std::result::Result<T, Error>;
