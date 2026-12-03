//! Jars the tools write: entries sorted, stored, with a fixed time, so the
//! same entries always give the same bytes. A temporary file is renamed at the
//! end, so a failure leaves no half-written jar.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;

use zip::write::{SimpleFileOptions, ZipWriter};
use zip::{CompressionMethod, DateTime};

use crate::{Error, Result};

/// Write `entries` (name in the jar, bytes) to the jar at `path`.
///
/// # Errors
///
/// The folder, the temporary file or the jar cannot be written.
pub fn write<'e>(path: &Path, entries: impl IntoIterator<Item = (String, &'e [u8])>) -> Result<()> {
    let io = |at: &Path| {
        let at = at.to_path_buf();
        move |source| Error::Io { path: at, source }
    };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).map_err(io(folder))?;
    }
    let temporary = path.with_extension("jar.tmp");
    let file = File::create(&temporary).map_err(io(&temporary))?;

    let mut jar = ZipWriter::new(BufWriter::new(file));
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .last_modified_time(DateTime::default());

    let sorted: BTreeMap<String, &[u8]> = entries.into_iter().collect();
    let zip = |error: zip::result::ZipError| Error::Io {
        path: temporary.clone(),
        source: error.into(),
    };
    for (name, bytes) in sorted {
        jar.start_file(name.as_str(), options).map_err(zip)?;
        jar.write_all(bytes).map_err(io(&temporary))?;
    }
    jar.finish().map_err(zip)?.flush().map_err(io(&temporary))?;

    fs::rename(&temporary, path).map_err(io(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_entries_give_the_same_bytes() {
        let folder = std::env::temp_dir().join(format!("sz-jar-{}", std::process::id()));
        let (first, second) = (folder.join("a.jar"), folder.join("b.jar"));
        write(
            &first,
            [
                ("b.class".to_owned(), &b"2"[..]),
                ("a.class".to_owned(), &b"1"[..]),
            ],
        )
        .unwrap();
        write(
            &second,
            [
                ("a.class".to_owned(), &b"1"[..]),
                ("b.class".to_owned(), &b"2"[..]),
            ],
        )
        .unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());
        assert!(!first.with_extension("jar.tmp").exists());
        fs::remove_dir_all(folder).unwrap();
    }
}
