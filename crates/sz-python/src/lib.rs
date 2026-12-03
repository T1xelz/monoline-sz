//! Python module `sz._native`: the project's Rust libraries for analysis scripts.
//!
//! Python imports it as `sz.archive`, `sz.process` and `sz.jvm` (see
//! `python/sz/`). Each class is a thin wrapper: the work happens in the library
//! crates, errors become the module's exception with the library's message.
//! Only reading: writing to the game is `sz live patch`.

// PyO3 converts Python arguments into owned values, such as paths.
#![allow(clippy::needless_pass_by_value)]

use pyo3::prelude::*;

mod archive;
mod jvm;
mod process;

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    archive::register(module)?;
    process::register(module)?;
    jvm::register(module)?;
    Ok(())
}
