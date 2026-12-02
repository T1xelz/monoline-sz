//! Python module `sz._native`: the project's Rust libraries for analysis scripts.
//!
//! Python imports it as `sz.archive` (see `python/sz/archive.py`). Each class is a
//! thin wrapper: the work happens in the library crates, errors become
//! `sz.archive.ArchiveError` with the library's message.

// PyO3 converts Python arguments into owned values, such as paths.
#![allow(clippy::needless_pass_by_value)]

use std::fs;
use std::path::PathBuf;

use pyo3::create_exception;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use sha2::{Digest, Sha256};
use sz_archive::container::is_record_name;
use sz_archive::record::restore;
use sz_archive::{Cipher, Container, Format, Tables};

create_exception!(
    sz,
    ArchiveError,
    PyValueError,
    "A file or record does not match the format."
);

fn error(error: &sz_archive::Error) -> PyErr {
    ArchiveError::new_err(error.to_string())
}

/// The tables, format and cipher of one `jvm.dll` build.
#[pyclass(module = "sz.archive", frozen)]
struct Build {
    tables: Tables,
    format: Format,
    cipher: Cipher,
}

#[pymethods]
impl Build {
    /// Load the build `jvm_sha256` from the project data folder.
    #[staticmethod]
    fn load(data: PathBuf, jvm_sha256: &str) -> PyResult<Self> {
        let tables =
            Tables::load(&data.join("jvm-tables.json"), jvm_sha256).map_err(|e| error(&e))?;
        let format = Format::load(&data.join("formats"), jvm_sha256).map_err(|e| error(&e))?;
        let cipher = Cipher::new(&tables.cipher).map_err(|e| error(&e))?;

        Ok(Self {
            tables,
            format,
            cipher,
        })
    }

    /// Load the build of the `jvm.dll` that the client folder `game` ships.
    #[staticmethod]
    fn for_game(game: PathBuf, data: PathBuf) -> PyResult<Self> {
        let jvm = game.join("win64/java/bin/server/jvm.dll");
        let bytes = fs::read(&jvm)
            .map_err(|e| ArchiveError::new_err(format!("cannot read {}: {e}", jvm.display())))?;

        Self::load(data, &hex::encode(Sha256::digest(&bytes)))
    }

    #[getter]
    fn jvm_sha256(&self) -> &str {
        &self.tables.jvm_sha256
    }

    /// Entry name of a class: `md5(internal name + salt)` in hex.
    fn entry_name(&self, class_name: &str) -> String {
        self.cipher.entry_name(class_name)
    }

    /// CBC IV of a record: the last 16 characters of an entry name.
    #[staticmethod]
    fn iv<'py>(py: Python<'py>, entry_name: &str) -> PyResult<Bound<'py, PyBytes>> {
        let iv = Cipher::iv(entry_name).map_err(|e| error(&e))?;
        Ok(PyBytes::new(py, &iv))
    }

    /// Decrypt a record and check its class header.
    fn decrypt(&self, data: &[u8], iv: &[u8]) -> PyResult<Record> {
        let record = self
            .cipher
            .decrypt_record(data, &iv_array(iv)?)
            .map_err(|e| error(&e))?;
        Ok(Record(record))
    }

    /// Encrypt a stream; the inverse of decryption.
    fn encrypt<'py>(
        &self,
        py: Python<'py>,
        stream: &[u8],
        iv: &[u8],
    ) -> PyResult<Bound<'py, PyBytes>> {
        let encrypted = self
            .cipher
            .encrypt(stream, &iv_array(iv)?)
            .map_err(|e| error(&e))?;
        Ok(PyBytes::new(py, &encrypted))
    }

    /// Scalars of a stream: the bytes the game's class parser reads.
    fn scalars<'py>(&self, py: Python<'py>, stream: &[u8]) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.cipher.scalars(stream))
    }

    /// Stream for the given scalars; the inverse of `scalars`.
    fn encode_scalars<'py>(
        &self,
        py: Python<'py>,
        scalars: &[u8],
    ) -> PyResult<Bound<'py, PyBytes>> {
        let stream = self.cipher.encode_scalars(scalars).map_err(|e| error(&e))?;
        Ok(PyBytes::new(py, &stream))
    }

    /// Read and decrypt a record by class name or entry name.
    ///
    /// Variants of a class family: pass the variant entry as `name` and the
    /// family's class name as `family`, which gives the IV.
    #[pyo3(signature = (archive, name, family = None))]
    fn record(&self, archive: &Archive, name: &str, family: Option<&str>) -> PyResult<Record> {
        let entry = if is_record_name(name) {
            name.to_owned()
        } else {
            self.cipher.entry_name(name)
        };
        let iv_name = family.map_or_else(|| entry.clone(), |family| self.cipher.entry_name(family));

        let iv = Cipher::iv(&iv_name).map_err(|e| error(&e))?;
        let record = archive
            .0
            .read_record(&self.cipher, &entry, &iv)
            .map_err(|e| error(&e))?;
        Ok(Record(record))
    }

    /// Restore a decrypted record into a standard class file.
    fn restore(&self, record: &Record) -> PyResult<Class> {
        let class = restore(&record.0, &self.tables, &self.format).map_err(|e| error(&e))?;
        Ok(Class {
            name: class.name,
            data: class.bytes,
        })
    }
}

/// A jar or jimage of the client.
#[pyclass(module = "sz.archive", frozen)]
struct Archive(Container);

#[pymethods]
impl Archive {
    #[new]
    fn new(path: PathBuf) -> PyResult<Self> {
        Ok(Self(Container::open(&path).map_err(|e| error(&e))?))
    }

    /// Every entry name, sorted.
    fn names(&self) -> PyResult<Vec<String>> {
        self.0.names().map_err(|e| error(&e))
    }

    /// Names of the record entries, sorted.
    fn record_names(&self) -> PyResult<Vec<String>> {
        self.0.record_names().map_err(|e| error(&e))
    }

    /// Bytes of an entry.
    fn read<'py>(&self, py: Python<'py>, name: &str) -> PyResult<Bound<'py, PyBytes>> {
        let data = self.0.read(name).map_err(|e| error(&e))?;
        Ok(PyBytes::new(py, &data))
    }
}

/// A decrypted record.
#[pyclass(module = "sz.archive", frozen)]
struct Record(sz_archive::Record);

#[pymethods]
impl Record {
    /// The decrypted stream.
    #[getter]
    fn stream<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.0.stream)
    }

    /// The scalars: the bytes the game's class parser reads, starting with E6 29.
    #[getter]
    fn scalars<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.0.scalars)
    }
}

/// A restored class file.
#[pyclass(module = "sz.archive", frozen)]
struct Class {
    #[pyo3(get)]
    name: String,
    data: Vec<u8>,
}

#[pymethods]
impl Class {
    /// The class file bytes.
    #[getter]
    fn data<'py>(&self, py: Python<'py>) -> Bound<'py, PyBytes> {
        PyBytes::new(py, &self.data)
    }

    fn __repr__(&self) -> String {
        format!("<Class {} ({} bytes)>", self.name, self.data.len())
    }
}

fn iv_array(iv: &[u8]) -> PyResult<[u8; 16]> {
    iv.try_into()
        .map_err(|_| ArchiveError::new_err(format!("IV must be 16 bytes, not {}", iv.len())))
}

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Build>()?;
    module.add_class::<Archive>()?;
    module.add_class::<Record>()?;
    module.add_class::<Class>()?;
    module.add("ArchiveError", module.py().get_type::<ArchiveError>())?;
    Ok(())
}
