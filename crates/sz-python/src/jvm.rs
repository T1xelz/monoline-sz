//! `sz.jvm`: the running game's JVM, read through its measured layout.

use std::fs;
use std::path::PathBuf;

use pyo3::IntoPyObjectExt;
use pyo3::create_exception;
use pyo3::exceptions::PyRuntimeError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;
use sha2::{Digest, Sha256};
use sz_archive::Format;
use sz_jvm::Value;
use sz_process::Process;

create_exception!(
    sz,
    JvmError,
    PyRuntimeError,
    "The JVM's structures cannot be read."
);

fn error(error: impl ToString) -> PyErr {
    JvmError::new_err(error.to_string())
}

/// The game's JVM. Not shared between threads: it caches what it read.
#[pyclass(module = "sz.jvm", unsendable)]
struct Jvm {
    jvm: sz_jvm::Jvm,
    format: Format,
}

#[pymethods]
impl Jvm {
    /// Open the game (`pid`, or the one process named `name`) with the layout
    /// and record format of its `jvm.dll` from the project's `data` folder; a
    /// layout that no longer reads the game is measured again and saved.
    #[staticmethod]
    #[pyo3(signature = (data = PathBuf::from("data"), pid = None, name = "stalzonew.exe"))]
    fn open(data: PathBuf, pid: Option<u32>, name: &str) -> PyResult<Self> {
        let process = match pid {
            Some(pid) => Process::open(pid),
            None => Process::find(name),
        }
        .map_err(error)?;
        let module = process.module("jvm.dll").map_err(error)?;
        let bytes = fs::read(&module.path)
            .map_err(|e| error(format!("cannot read {}: {e}", module.path.display())))?;
        let sha256 = hex::encode(Sha256::digest(&bytes));

        let cache = data.join("jvm-layout.json");
        let (layout, _) =
            sz_jvm::layout(&process, &module, &sha256, &cache, false).map_err(error)?;
        let format = Format::load(&data.join("formats"), &sha256).map_err(error)?;
        let jvm = sz_jvm::Jvm::open(process, &module, layout).map_err(error)?;
        Ok(Self { jvm, format })
    }

    #[getter]
    fn pid(&self) -> u32 {
        self.jvm.process().pid()
    }

    /// The layout as JSON text, offsets in hex: `json.loads(jvm.layout)`.
    #[getter]
    fn layout(&self) -> PyResult<String> {
        serde_json::to_string(self.jvm.layout()).map_err(error)
    }

    /// Bytes at any address of the process.
    fn read<'py>(
        &self,
        py: Python<'py>,
        address: u64,
        length: usize,
    ) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self.jvm.process().read(address, length).map_err(error)?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// Classes of the system loader as `(name, Klass)`, sorted by name.
    fn classes(&self) -> Vec<(String, u64)> {
        self.jvm
            .classes()
            .iter()
            .map(|class| (class.name.clone(), class.address))
            .collect()
    }

    /// The `Klass` of a loaded class, `a.b.C` or `a/b/C`.
    fn find_class(&self, name: &str) -> PyResult<u64> {
        self.jvm.find_class(name).map_err(error)
    }

    fn class_name(&self, klass: u64) -> Option<String> {
        self.jvm.class_name(klass)
    }

    /// `klass`, then its superclasses up to `java/lang/Object`.
    fn superclasses(&self, klass: u64) -> Vec<u64> {
        self.jvm.superclasses(klass)
    }

    fn fields(&self, klass: u64) -> PyResult<Vec<Field>> {
        let fields = self.jvm.declared_fields(klass).map_err(error)?;
        Ok(fields.iter().cloned().map(Field).collect())
    }

    fn methods(&self, klass: u64) -> PyResult<Vec<Method>> {
        let methods = self.jvm.declared_methods(klass).map_err(error)?;
        Ok(methods.into_iter().map(Method).collect())
    }

    /// The class as a standard class file, from memory.
    fn class_file<'py>(&self, py: Python<'py>, klass: u64) -> PyResult<Bound<'py, PyBytes>> {
        let bytes = self.jvm.class_file(klass, &self.format).map_err(error)?;
        Ok(PyBytes::new(py, &bytes))
    }

    /// A static field of `klass`, then instance fields along `path` (`a.b.c`).
    #[pyo3(signature = (klass, name, path = ""))]
    fn static_value<'py>(
        &self,
        py: Python<'py>,
        klass: u64,
        name: &str,
        path: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        let value = self.jvm.read_static(klass, name).map_err(error)?;
        python(py, self.jvm.follow(value, path).map_err(error)?)
    }

    /// The object at `address`, or `None` for null.
    fn object(&self, address: u64) -> PyResult<Option<Object>> {
        Ok(self.jvm.object(address).map_err(error)?.map(Object))
    }

    /// Instance fields along `path` (`a.b.c`) from `object`.
    fn value<'py>(
        &self,
        py: Python<'py>,
        object: &Object,
        path: &str,
    ) -> PyResult<Bound<'py, PyAny>> {
        python(
            py,
            self.jvm
                .follow(Value::Object(object.0), path)
                .map_err(error)?,
        )
    }

    /// Elements `start..start+count` of an array, all by default.
    #[pyo3(signature = (array, start = 0, count = None))]
    fn elements<'py>(
        &self,
        py: Python<'py>,
        array: &Object,
        start: u32,
        count: Option<u32>,
    ) -> PyResult<Vec<Bound<'py, PyAny>>> {
        let name = self.jvm.class_label(array.0.klass);
        let Some(element) = name.strip_prefix('[') else {
            return Err(error(format!("{name} is not an array")));
        };
        let length = self.jvm.array_length(array.0).map_err(error)?;
        let end = count.map_or(length, |count| start.saturating_add(count).min(length));
        (start..end)
            .map(|index| {
                python(
                    py,
                    self.jvm
                        .array_element(array.0, element, index)
                        .map_err(error)?,
                )
            })
            .collect()
    }
}

/// A value read from the game as Python: numbers, `str` (strings and
/// chars), `None`, or [`Object`].
fn python(py: Python<'_>, value: Value) -> PyResult<Bound<'_, PyAny>> {
    match value {
        Value::Boolean(value) => value.into_bound_py_any(py),
        Value::Byte(value) => value.into_bound_py_any(py),
        Value::Char(value) => value.into_bound_py_any(py),
        Value::Short(value) => value.into_bound_py_any(py),
        Value::Int(value) => value.into_bound_py_any(py),
        Value::Long(value) => value.into_bound_py_any(py),
        Value::Float(value) => value.into_bound_py_any(py),
        Value::Double(value) => value.into_bound_py_any(py),
        Value::Null => Ok(py.None().into_bound(py)),
        Value::String(value) => value.into_bound_py_any(py),
        Value::Object(object) => Object(object).into_bound_py_any(py),
    }
}

/// A reference: where the object is and its class. Valid until the
/// garbage collector moves the object.
#[pyclass(module = "sz.jvm", frozen, eq)]
#[derive(PartialEq)]
struct Object(sz_jvm::Object);

#[pymethods]
impl Object {
    #[getter]
    fn address(&self) -> u64 {
        self.0.address
    }

    #[getter]
    fn klass(&self) -> u64 {
        self.0.klass
    }

    fn __repr__(&self) -> String {
        format!("<Object {:#x}, Klass {:#x}>", self.0.address, self.0.klass)
    }
}

#[pyclass(module = "sz.jvm", frozen)]
struct Field(sz_jvm::Field);

#[pymethods]
impl Field {
    /// `Klass` of the declaring class.
    #[getter]
    fn klass(&self) -> u64 {
        self.0.class
    }

    #[getter]
    fn name(&self) -> &str {
        &self.0.name
    }

    #[getter]
    fn descriptor(&self) -> &str {
        &self.0.descriptor
    }

    #[getter]
    fn flags(&self) -> u16 {
        self.0.flags
    }

    /// In the object, or in the class mirror for statics.
    #[getter]
    fn offset(&self) -> u32 {
        self.0.offset
    }

    #[getter]
    fn is_static(&self) -> bool {
        self.0.is_static()
    }

    fn __repr__(&self) -> String {
        format!(
            "<Field {} {} +{:#x}>",
            self.0.name, self.0.descriptor, self.0.offset
        )
    }
}

#[pyclass(module = "sz.jvm", frozen)]
struct Method(sz_jvm::Method);

#[pymethods]
impl Method {
    /// `Klass` of the declaring class.
    #[getter]
    fn klass(&self) -> u64 {
        self.0.class
    }

    /// The `Method` in the game's memory.
    #[getter]
    fn address(&self) -> u64 {
        self.0.address
    }

    #[getter]
    fn name(&self) -> &str {
        &self.0.name
    }

    #[getter]
    fn descriptor(&self) -> &str {
        &self.0.descriptor
    }

    #[getter]
    fn flags(&self) -> u16 {
        self.0.flags
    }

    /// Where the bytecode is; `None` for native and abstract methods.
    #[getter]
    fn code_address(&self) -> Option<u64> {
        self.0.code.as_ref().map(|code| code.address)
    }

    /// The bytecode in the game's own opcodes.
    #[getter]
    fn code<'py>(&self, py: Python<'py>) -> Option<Bound<'py, PyBytes>> {
        self.0
            .code
            .as_ref()
            .map(|code| PyBytes::new(py, &code.bytes))
    }

    #[getter]
    fn max_stack(&self) -> Option<u16> {
        self.0.code.as_ref().map(|code| code.max_stack)
    }

    #[getter]
    fn max_locals(&self) -> Option<u16> {
        self.0.code.as_ref().map(|code| code.max_locals)
    }

    /// `(start, end, handler, catch type pool index)` of each entry.
    #[getter]
    fn handlers(&self) -> Vec<(u16, u16, u16, u16)> {
        self.0.code.as_ref().map_or_else(Vec::new, |code| {
            code.handlers
                .iter()
                .map(|entry| (entry.start, entry.end, entry.handler, entry.catch_type))
                .collect()
        })
    }

    fn __repr__(&self) -> String {
        format!(
            "<Method {}{} at {:#x}>",
            self.0.name, self.0.descriptor, self.0.address
        )
    }
}

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Jvm>()?;
    module.add_class::<Object>()?;
    module.add_class::<Field>()?;
    module.add_class::<Method>()?;
    module.add("JvmError", module.py().get_type::<JvmError>())?;
    Ok(())
}
