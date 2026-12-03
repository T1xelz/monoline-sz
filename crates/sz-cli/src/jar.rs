//! Jars the commands write: entries sorted, stored, with a fixed time, so the
//! same entries always give the same bytes. A temporary file is renamed at the
//! end, so a failure leaves no half-written jar.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result};
use zip::write::{SimpleFileOptions, ZipWriter};
use zip::{CompressionMethod, DateTime};

/// Write `entries` (name in the jar, bytes) to the jar at `path`.
pub fn write<'e>(path: &Path, entries: impl IntoIterator<Item = (String, &'e [u8])>) -> Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)
            .with_context(|| format!("cannot create {}", folder.display()))?;
    }
    let temporary = path.with_extension("jar.tmp");
    let file = File::create(&temporary)
        .with_context(|| format!("cannot create {}", temporary.display()))?;

    let mut jar = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default());

    let sorted: BTreeMap<String, &[u8]> = entries.into_iter().collect();
    for (name, bytes) in sorted {
        jar.start_file(name.as_str(), options)?;
        jar.write_all(bytes)?;
    }
    jar.finish()?.flush()?;

    fs::rename(&temporary, path).with_context(|| format!("cannot write {}", path.display()))?;
    Ok(())
}
