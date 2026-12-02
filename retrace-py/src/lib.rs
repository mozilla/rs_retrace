// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Python bindings for `rs_retrace`.
//!
//! Mappings and stack traces can be passed as text (`str`), UTF-8 data
//! (`bytes` or `bytearray`), or a path (`os.PathLike`, such as `pathlib.Path`).
//! File reads and work on large inputs release the GIL.

use std::borrow::Cow;
use std::io;
use std::path::{Path, PathBuf};

use pyo3::create_exception;
use pyo3::exceptions::{PyOSError, PyTypeError, PyUnicodeDecodeError, PyValueError};
use pyo3::marker::Ungil;
use pyo3::prelude::*;
use pyo3::types::{PyByteArray, PyBytes, PySet, PyString};
use rs_retrace::{ClassFilter, RetraceOptions};

create_exception!(
    rs_retrace,
    MappingError,
    PyValueError,
    "Raised when a mapping cannot be parsed."
);

/// Inputs smaller than this are processed without releasing the GIL. For a
/// typical stack trace, the work takes a few microseconds, and releasing and
/// reacquiring the GIL costs more than that once several threads contend.
const DETACH_MIN_BYTES: usize = 16 * 1024;

/// Runs `work` with the GIL released if the input is large enough.
fn run<T: Ungil>(py: Python<'_>, input_len: usize, work: impl Ungil + FnOnce() -> T) -> T {
    if input_len >= DETACH_MIN_BYTES {
        py.detach(work)
    } else {
        work()
    }
}

/// Mapping or stack-trace data received from Python.
enum Input<'a> {
    Text(&'a str),
    Bytes(Cow<'a, [u8]>),
    Path(PathBuf),
}

impl<'a> Input<'a> {
    fn extract(value: &'a Bound<'_, PyAny>) -> PyResult<Self> {
        if let Ok(text) = value.cast::<PyString>() {
            return Ok(Self::Text(text.to_str()?));
        }
        if let Ok(bytes) = value.cast::<PyBytes>() {
            return Ok(Self::Bytes(Cow::Borrowed(bytes.as_bytes())));
        }
        if let Ok(bytes) = value.cast::<PyByteArray>() {
            // A bytearray can change while the GIL is released, so copy it.
            return Ok(Self::Bytes(Cow::Owned(bytes.to_vec())));
        }
        value.extract::<PathBuf>().map(Self::Path).map_err(|_| {
            let name = value
                .get_type()
                .name()
                .map_or_else(|_| "object".into(), |name| name.to_string());
            PyTypeError::new_err(format!(
                "expected str, bytes, bytearray, or os.PathLike, not {name}"
            ))
        })
    }

    /// Returns the data as text, reading a file if needed.
    fn text(&self, py: Python<'_>) -> PyResult<Cow<'_, str>> {
        match self {
            Self::Text(text) => Ok(Cow::Borrowed(text)),
            Self::Bytes(bytes) => run(py, bytes.len(), || std::str::from_utf8(bytes))
                .map(Cow::Borrowed)
                .map_err(|error| PyUnicodeDecodeError::new_err_from_utf8(py, bytes, error)),
            Self::Path(path) => py
                .detach(|| std::fs::read_to_string(path))
                .map(Cow::Owned)
                .map_err(|error| os_error(error, path)),
        }
    }
}

/// Converts an I/O error into the matching `OSError` subclass, such as
/// `FileNotFoundError`, with the file name set as Python's `open` does.
fn os_error(error: io::Error, path: &Path) -> PyErr {
    let Some(code) = error.raw_os_error() else {
        return PyOSError::new_err(format!("{}: {error}", path.display()));
    };
    let message = error.to_string();
    let message = message
        .strip_suffix(&format!(" (os error {code})"))
        .unwrap_or(&message)
        .to_owned();
    // An `OsString` converts to `str`, which is what `open` reports.
    PyOSError::new_err((code, message, path.as_os_str().to_owned()))
}

fn mapping_error(error: rs_retrace::MappingError, path: Option<&Path>) -> PyErr {
    match (error, path) {
        (rs_retrace::MappingError::Io(error), Some(path)) => os_error(error, path),
        (rs_retrace::MappingError::Io(error), None) => PyErr::from(error),
        (error, _) => MappingError::new_err(error.to_string()),
    }
}

/// Builds a filter from an iterable of obfuscated class names.
fn class_filter(classes: Option<&Bound<'_, PyAny>>) -> PyResult<Option<ClassFilter>> {
    let Some(classes) = classes else {
        return Ok(None);
    };
    // A `str` is iterable, but its characters are not class names.
    if classes.is_instance_of::<PyString>() {
        return Err(PyTypeError::new_err(
            "classes must be an iterable of str, not str",
        ));
    }
    let mut filter = ClassFilter::new();
    for class in classes.try_iter()? {
        filter.insert(class?.cast::<PyString>()?.to_str()?);
    }
    Ok(Some(filter))
}

/// An index of an R8 or ProGuard mapping. Reuse it for many stack traces.
///
/// `mapping` is the mapping content as `str`, UTF-8 `bytes`, or `bytearray`,
/// or a path as `os.PathLike`. Use `Retracer.from_path` to pass a path as `str`.
///
/// `classes` is an optional iterable of obfuscated class names, such as the
/// result of `trace_classes`. Only these classes keep their method and field
/// mappings, which uses much less memory and time with a large mapping. Every
/// class keeps its original name and source file. Indented member lines of
/// other classes are not checked for errors, but class headers still are.
#[pyclass(frozen, name = "Retracer", module = "rs_retrace")]
struct PyRetracer(rs_retrace::Retracer);

impl PyRetracer {
    fn load(py: Python<'_>, input: &Input<'_>, filter: Option<&ClassFilter>) -> PyResult<Self> {
        use rs_retrace::Retracer;
        let retracer = match input {
            // Stream files instead of reading them into memory first.
            Input::Path(path) => py
                .detach(|| match filter {
                    Some(filter) => Retracer::from_path_with_filter(path, filter),
                    None => Retracer::from_path(path),
                })
                .map_err(|error| mapping_error(error, Some(path)))?,
            _ => {
                let text = input.text(py)?;
                run(py, text.len(), || match filter {
                    Some(filter) => Retracer::from_mapping_with_filter(&text, filter),
                    None => Retracer::from_mapping(&text),
                })
                .map_err(|error| mapping_error(error, None))?
            }
        };
        Ok(Self(retracer))
    }

    fn retrace_text(&self, py: Python<'_>, trace: &str, verbose: bool) -> String {
        let options = RetraceOptions { verbose };
        run(py, trace.len(), || {
            self.0.retrace_stack_trace_with_options(trace, options)
        })
    }
}

#[pymethods]
impl PyRetracer {
    #[new]
    #[pyo3(signature = (mapping, *, classes = None))]
    fn new(
        py: Python<'_>,
        mapping: &Bound<'_, PyAny>,
        classes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let filter = class_filter(classes)?;
        Self::load(py, &Input::extract(mapping)?, filter.as_ref())
    }

    /// Parses the mapping file at `path`. `classes` works as in the
    /// constructor.
    #[staticmethod]
    #[pyo3(signature = (path, *, classes = None))]
    fn from_path(
        py: Python<'_>,
        path: PathBuf,
        classes: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let filter = class_filter(classes)?;
        Self::load(py, &Input::Path(path), filter.as_ref())
    }

    /// Non-fatal problems found in the mapping, as `(line, message)` pairs.
    #[getter]
    fn warnings(&self) -> Vec<(usize, String)> {
        self.0
            .warnings()
            .iter()
            .map(|warning| (warning.line, warning.message.clone()))
            .collect()
    }

    /// Retraces a stack trace given as `str`, UTF-8 `bytes`, `bytearray`, or
    /// an `os.PathLike` path. Returns the retraced text. Surrounding text and
    /// line endings are preserved.
    #[pyo3(signature = (trace, *, verbose = false))]
    fn retrace(&self, py: Python<'_>, trace: &Bound<'_, PyAny>, verbose: bool) -> PyResult<String> {
        let input = Input::extract(trace)?;
        let text = input.text(py)?;
        Ok(self.retrace_text(py, &text, verbose))
    }

    /// Returns the original name of an obfuscated class, or the name itself
    /// if the mapping does not contain it.
    fn retrace_class(&self, name: &str) -> String {
        self.0.retrace_class(name).to_owned()
    }

    /// Returns the original Java type, such as `com.example.Main[]` or `int`.
    fn retrace_type(&self, name: &str) -> String {
        self.0.retrace_type(name).into_owned()
    }

    /// Returns the source file recorded for an original class name.
    fn source_file(&self, original_class: &str) -> Option<String> {
        self.0.source_file(original_class).map(str::to_owned)
    }

    /// Returns the original methods for an obfuscated class and method name.
    /// `descriptor` is an optional obfuscated JVM descriptor, such as `(I)V`.
    #[pyo3(signature = (class_name, name, descriptor = None))]
    fn retrace_method(
        &self,
        class_name: &str,
        name: &str,
        descriptor: Option<&str>,
    ) -> Vec<Method> {
        let methods = match descriptor {
            Some(descriptor) => self
                .0
                .retrace_method_with_descriptor(class_name, name, descriptor),
            None => self.0.retrace_method(class_name, name),
        };
        methods.into_iter().map(Method::from).collect()
    }

    /// Returns the original fields for an obfuscated class and field name.
    /// `descriptor` is an optional obfuscated JVM type, such as `I`.
    #[pyo3(signature = (class_name, name, descriptor = None))]
    fn retrace_field(&self, class_name: &str, name: &str, descriptor: Option<&str>) -> Vec<Field> {
        let fields = match descriptor {
            Some(descriptor) => self
                .0
                .retrace_field_with_descriptor(class_name, name, descriptor),
            None => self.0.retrace_field(class_name, name),
        };
        fields.into_iter().map(Field::from).collect()
    }
}

/// An original Java method signature.
#[pyclass(frozen, eq, hash, get_all, module = "rs_retrace")]
#[derive(PartialEq, Eq, Hash)]
struct Method {
    class_name: String,
    name: String,
    return_type: String,
    parameters: Vec<String>,
}

impl From<rs_retrace::Method> for Method {
    fn from(method: rs_retrace::Method) -> Self {
        Self {
            class_name: method.class,
            name: method.name,
            return_type: method.return_type,
            parameters: method.parameters,
        }
    }
}

#[pymethods]
impl Method {
    fn __str__(&self) -> String {
        format!(
            "{} {}.{}({})",
            self.return_type,
            self.class_name,
            self.name,
            self.parameters.join(", ")
        )
    }

    fn __repr__(&self) -> String {
        format!("<Method {}>", self.__str__())
    }
}

/// An original Java field.
#[pyclass(frozen, eq, hash, get_all, module = "rs_retrace")]
#[derive(PartialEq, Eq, Hash)]
struct Field {
    class_name: String,
    name: String,
    field_type: String,
}

impl From<rs_retrace::Field> for Field {
    fn from(field: rs_retrace::Field) -> Self {
        Self {
            class_name: field.class,
            name: field.name,
            field_type: field.field_type,
        }
    }
}

#[pymethods]
impl Field {
    fn __str__(&self) -> String {
        format!("{} {}.{}", self.field_type, self.class_name, self.name)
    }

    fn __repr__(&self) -> String {
        format!("<Field {}>", self.__str__())
    }
}

/// Retraces `trace` with `mapping` once. Both accept `str`, UTF-8 `bytes`,
/// `bytearray`, or an `os.PathLike` path. Create a `Retracer` to retrace
/// several traces with the same mapping.
///
/// With `trace_classes_only=True`, only the classes in `trace` keep their
/// method and field mappings. This uses much less memory and time with a
/// large mapping, but the member lines of other classes are not checked for
/// errors.
#[pyfunction]
#[pyo3(signature = (mapping, trace, *, verbose = false, trace_classes_only = false))]
fn retrace(
    py: Python<'_>,
    mapping: &Bound<'_, PyAny>,
    trace: &Bound<'_, PyAny>,
    verbose: bool,
    trace_classes_only: bool,
) -> PyResult<String> {
    let mapping = Input::extract(mapping)?;
    if !trace_classes_only {
        // Report mapping errors before trace errors.
        let retracer = PyRetracer::load(py, &mapping, None)?;
        return retracer.retrace(py, trace, verbose);
    }
    // The filter needs the trace before the mapping is loaded.
    let trace = Input::extract(trace)?;
    let trace = trace.text(py)?;
    let filter = run(py, trace.len(), || ClassFilter::from_stack_trace(&trace));
    let retracer = PyRetracer::load(py, &mapping, Some(&filter))?;
    Ok(retracer.retrace_text(py, &trace, verbose))
}

/// Returns the obfuscated classes of the frames in `trace`, which accepts
/// `str`, UTF-8 `bytes`, `bytearray`, or an `os.PathLike` path. Pass them as
/// `classes` to `Retracer` to load only what retracing `trace` needs.
#[pyfunction]
fn trace_classes<'py>(py: Python<'py>, trace: &Bound<'_, PyAny>) -> PyResult<Bound<'py, PySet>> {
    let input = Input::extract(trace)?;
    let text = input.text(py)?;
    let filter = run(py, text.len(), || ClassFilter::from_stack_trace(&text));
    PySet::new(py, filter.iter())
}

/// Retrace R8 and ProGuard obfuscated JVM and Android stack traces.
#[pymodule(name = "rs_retrace")]
mod rs_retrace_py {
    use pyo3::prelude::*;

    #[pymodule_export]
    use super::{retrace, trace_classes, Field, Method, PyRetracer};

    #[pymodule_init]
    fn init(module: &Bound<'_, PyModule>) -> PyResult<()> {
        module.add(
            "MappingError",
            module.py().get_type::<super::MappingError>(),
        )?;
        module.add("__version__", env!("CARGO_PKG_VERSION"))
    }
}
