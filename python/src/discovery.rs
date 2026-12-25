use crate::{
    error::translate,
    handle::{context_manager, deliver, interruptible, Handle},
    input::{extract_seconds, seconds},
    runtime::{with_runtime, Runtime},
};
use grafton_ndi as ndi;
use pyo3::{prelude::*, types::PyType};

/// An immutable NDI descriptor. Both the name and the opaque address
/// participate in equality and hashing, even after the finder has closed.
#[pyclass(frozen, eq, hash, from_py_object, module = "grafton_ndi")]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Source(pub ndi::Source);

#[pymethods]
impl Source {
    #[new]
    #[pyo3(signature = (name, address=None))]
    fn new(name: String, address: Option<String>) -> PyResult<Self> {
        let mut source = ndi::Source::new(name).map_err(translate)?;
        if let Some(address) = address {
            source = source.with_address(ndi::SourceAddress::new(address).map_err(translate)?);
        }
        Ok(Self(source))
    }

    /// Complete case-sensitive name.
    #[getter]
    fn name(&self) -> &str {
        self.0.name()
    }

    /// Original endpoint text, when present.
    #[getter]
    fn address(&self) -> Option<&str> {
        self.0.address().map(ndi::SourceAddress::as_str)
    }

    /// Explicit non-zero port from the address authority, if present.
    #[getter]
    fn port(&self) -> Option<u16> {
        self.0.address().and_then(ndi::SourceAddress::port)
    }

    fn __reduce__<'py>(&self, py: Python<'py>) -> (Bound<'py, PyType>, (&str, Option<&str>)) {
        (py.get_type::<Self>(), (self.name(), self.address()))
    }

    fn __str__(&self) -> String {
        self.0.to_string()
    }

    fn __repr__(&self) -> String {
        match self.address() {
            Some(address) => format!("Source({:?}, {address:?})", self.name()),
            None => format!("Source({:?})", self.name()),
        }
    }
}

pub fn options(
    show_local_sources: bool,
    groups: Option<Vec<String>>,
    extra_ips: Option<Vec<String>>,
) -> ndi::FinderOptions {
    let mut options = ndi::FinderOptions::new().show_local_sources(show_local_sources);
    if let Some(groups) = groups {
        options = options.groups(groups);
    }
    if let Some(ips) = extra_ips {
        options = options.extra_ips(ips);
    }
    options
}

pub fn sources(values: Vec<ndi::Source>) -> Vec<Source> {
    values.into_iter().map(Source).collect()
}

/// Discover sources. Omit groups or extra_ips to inherit the runtime's settings.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct Finder(pub Handle<ndi::asynchronous::tokio::AsyncFinder>);

context_manager!(Finder);

#[pymethods]
impl Finder {
    #[new]
    #[pyo3(signature = (*, show_local_sources=true, groups=None, extra_ips=None, runtime=None))]
    fn new(
        py: Python<'_>,
        show_local_sources: bool,
        groups: Option<Vec<String>>,
        extra_ips: Option<Vec<String>>,
        runtime: Option<&Runtime>,
    ) -> PyResult<Self> {
        let settings = options(show_local_sources, groups, extra_ips);
        let finder = with_runtime(py, runtime, move |ndi| ndi::Finder::new(ndi, &settings))?;
        Ok(Self(Handle::new(
            ndi::asynchronous::tokio::AsyncFinder::new(finder),
        )))
    }

    /// Copy the current snapshot, serializing with other native snapshot reads.
    fn current_sources(&self, py: Python<'_>) -> PyResult<Vec<Source>> {
        self.0
            .wait(py, |owner| interruptible(owner.finder()).current_sources())
            .map(sources)
    }

    /// Collect distinct descriptors over the full window in seconds. Zero polls once.
    #[pyo3(signature = (timeout=2.0))]
    fn find_sources(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Vec<Source>> {
        let wait = seconds(timeout)?;
        self.0
            .wait(py, |owner| interruptible(owner.finder()).find_sources(wait))
            .map(sources)
    }

    /// Stop at the first exact name match, or return None when the wait expires.
    #[pyo3(signature = (name, timeout=2.0))]
    fn find_source_by_name(
        &self,
        py: Python<'_>,
        name: String,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<Source>> {
        let wait = seconds(timeout)?;
        self.0
            .wait(py, |owner| {
                interruptible(owner.finder()).find_source_by_name(&name, wait)
            })
            .map(|value| value.map(Source))
    }
}

/// Collect distinct sources over a discovery window using a short-lived finder.
#[pyfunction]
#[pyo3(signature = (timeout=2.0, *, show_local_sources=true, groups=None, extra_ips=None, runtime=None))]
pub fn find_sources(
    py: Python<'_>,
    #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    show_local_sources: bool,
    groups: Option<Vec<String>>,
    extra_ips: Option<Vec<String>>,
    runtime: Option<&Runtime>,
) -> PyResult<Vec<Source>> {
    let wait = seconds(timeout)?;
    let settings = options(show_local_sources, groups, extra_ips);
    with_runtime(py, runtime, move |ndi| {
        interruptible(&ndi::Finder::new(ndi, &settings)?).find_sources(wait)
    })
    .and_then(deliver)
    .map(sources)
}
