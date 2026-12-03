//! `sz.process`: the running game's memory, read only.

use std::path::PathBuf;

use pyo3::create_exception;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use sz_process::{LiveModule, Memory as _};

create_exception!(
    sz,
    ProcessError,
    PyRuntimeError,
    "The process or its memory cannot be read."
);

fn error(error: &sz_process::Error) -> PyErr {
    ProcessError::new_err(error.to_string())
}

/// Top of the user address space on x64 Windows.
const USER_END: u64 = 0x7fff_ffff_0000;

/// A running process, opened for reading.
#[pyclass(module = "sz.process", frozen)]
struct Process(sz_process::Process);

#[pymethods]
impl Process {
    #[new]
    fn new(pid: u32) -> PyResult<Self> {
        Ok(Self(sz_process::Process::open(pid).map_err(|e| error(&e))?))
    }

    /// The one process whose executable is `name`.
    #[staticmethod]
    #[pyo3(signature = (name = "stalzonew.exe"))]
    fn find(name: &str) -> PyResult<Self> {
        Ok(Self(
            sz_process::Process::find(name).map_err(|e| error(&e))?,
        ))
    }

    #[getter]
    fn pid(&self) -> u32 {
        self.0.pid()
    }

    /// Start time (`FILETIME`): with the pid it names one run of the game.
    #[getter]
    fn created(&self) -> PyResult<u64> {
        self.0.created().map_err(|e| error(&e))
    }

    fn read<'py>(
        &self,
        py: Python<'py>,
        address: u64,
        length: usize,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self.0.read(address, length).map_err(|e| error(&e))?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// A loaded module by file name, such as `jvm.dll`.
    fn module(&self, name: &str) -> PyResult<Module> {
        Ok(Module(self.0.module(name).map_err(|e| error(&e))?))
    }

    /// Regions from `start` to `end`, readable or not.
    #[pyo3(signature = (start = 0, end = USER_END))]
    fn regions(&self, start: u64, end: u64) -> Vec<Region> {
        self.0.regions(start, end).into_iter().map(Region).collect()
    }

    fn region_at(&self, address: u64) -> Option<Region> {
        self.0.region_at(address).map(Region)
    }

    /// Thread environment blocks (TEB) of the process's threads.
    fn thread_environments(&self) -> PyResult<Vec<u64>> {
        self.0.thread_environments().map_err(|e| error(&e))
    }

    fn __repr__(&self) -> String {
        format!("<Process {}>", self.0.pid())
    }
}

/// A module of the process: where it is loaded and its file.
#[pyclass(module = "sz.process", frozen)]
struct Module(LiveModule);

#[pymethods]
impl Module {
    #[getter]
    fn base(&self) -> u64 {
        self.0.base()
    }

    #[getter]
    fn size(&self) -> u32 {
        self.0.size()
    }

    #[getter]
    fn path(&self) -> PathBuf {
        self.0.path.clone()
    }

    /// Bytes at `rva`, an offset from the module's start.
    fn read<'py>(&self, py: Python<'py>, rva: u32, length: usize) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self.0.read(rva, length).map_err(|e| error(&e))?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// Sections from the PE header in memory: `(name, rva, virtual_size)`.
    fn sections(&self) -> PyResult<Vec<(String, u32, u32)>> {
        let sections = self.0.sections().map_err(|e| error(&e))?;
        Ok(sections
            .into_iter()
            .map(|section| (section.name, section.rva, section.virtual_size))
            .collect())
    }

    fn __repr__(&self) -> String {
        format!("<Module {} at {:#x}>", self.0.path.display(), self.0.base())
    }
}

/// A range of the address space with one state and protection.
#[pyclass(module = "sz.process", frozen)]
struct Region(sz_process::Region);

#[pymethods]
impl Region {
    #[getter]
    fn base(&self) -> u64 {
        self.0.base
    }

    #[getter]
    fn size(&self) -> u64 {
        self.0.size
    }

    #[getter]
    fn end(&self) -> u64 {
        self.0.end()
    }

    #[getter]
    fn allocation_base(&self) -> u64 {
        self.0.allocation_base
    }

    #[getter]
    fn readable(&self) -> bool {
        self.0.is_readable()
    }

    #[getter]
    fn executable(&self) -> bool {
        self.0.is_executable()
    }

    #[getter]
    fn reserved(&self) -> bool {
        self.0.is_reserved()
    }

    #[getter]
    fn private(&self) -> bool {
        self.0.is_private()
    }

    fn __repr__(&self) -> String {
        format!("<Region {:#x}..{:#x}>", self.0.base, self.0.end())
    }
}

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Process>()?;
    module.add_class::<Module>()?;
    module.add_class::<Region>()?;
    module.add("ProcessError", module.py().get_type::<ProcessError>())?;
    Ok(())
}
