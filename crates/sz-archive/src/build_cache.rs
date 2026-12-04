//! Updating JSON caches keyed by the SHA-256 of a JVM build.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::Path;

use serde::Serialize;
use serde_json::Value;

use crate::{Error, Result};

/// Update one entry, keeping other build entries intact.
///
/// # Errors
/// The cache cannot be locked, read, parsed, or atomically replaced.
pub fn save(path: &Path, sha: &str, value: &impl Serialize) -> Result<()> {
    let io = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    let json = |source| Error::Json {
        path: path.to_owned(),
        source,
    };

    // The lock has a separate inode because the cache itself is replaced.
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_added_extension("lock"))
        .map_err(io)?;
    lock.lock().map_err(io)?;

    let mut builds: BTreeMap<String, Value> = match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).map_err(json)?,
        Err(error) if error.kind() == ErrorKind::NotFound => BTreeMap::new(),
        Err(error) => return Err(io(error)),
    };
    builds.insert(sha.to_owned(), serde_json::to_value(value).map_err(json)?);

    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(".sz-cache-")
        .tempfile_in(directory)
        .map_err(io)?;
    serde_json::to_writer_pretty(&mut temporary, &builds).map_err(json)?;
    temporary.write_all(b"\n").map_err(io)?;
    temporary.as_file().sync_all().map_err(io)?;
    temporary.persist(path).map_err(|error| io(error.error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::save;
    use serde_json::{Value, json};
    use std::{fs, thread};

    #[test]
    fn concurrent_updates_keep_each_build_and_corrupt_input_survives() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("cache.json");
        thread::scope(|scope| {
            for value in 0..8 {
                let path = &path;
                scope.spawn(move || save(path, &value.to_string(), &value).unwrap());
            }
        });
        let cache: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for value in 0..8 {
            assert_eq!(cache[value.to_string()], json!(value));
        }
        fs::write(&path, "{").unwrap();
        assert!(save(&path, "other", &0).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{");
    }
}
