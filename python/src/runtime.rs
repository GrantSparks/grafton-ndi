use crate::{
    error::translate,
    handle::{context_manager, Handle},
};
use grafton_ndi::{Ndi, RuntimeFeature, RuntimeOptions, SdkEdition};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

/// Start NDI and inspect the selected runtime. The first successful selection
/// pins its library for this process. Closing a Runtime leaves its children live.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct Runtime(Handle<Arc<Ndi>>);

context_manager!(Runtime);

#[pymethods]
impl Runtime {
    #[new]
    #[pyo3(signature = (*, library_path=None, edition=None))]
    fn new(py: Python<'_>, library_path: Option<PathBuf>, edition: Option<&str>) -> PyResult<Self> {
        let mut options = RuntimeOptions::new();
        if let Some(path) = library_path {
            options = options.library_path(path);
        }
        if let Some(edition) = edition {
            options = options.edition(match edition {
                "standard" => SdkEdition::Standard,
                "advanced" => SdkEdition::Advanced,
                _ => {
                    return Err(PyValueError::new_err(
                        "edition must be 'standard' or 'advanced'",
                    ))
                }
            });
        }
        let ndi = py
            .detach(move || Ndi::with_options(&options))
            .map_err(translate)?;
        Ok(Self(Handle::new(Arc::new(ndi))))
    }

    /// Four-component runtime version, or None for unknown version text.
    #[getter]
    fn version(&self) -> PyResult<Option<String>> {
        Ok(self
            .0
            .open()?
            .info()
            .version()
            .map(|version| version.to_string()))
    }

    /// Complete native build string.
    #[getter]
    fn raw_version(&self) -> PyResult<&'static str> {
        Ok(self.0.open()?.info().raw_version())
    }

    /// Actual edition detected from the library's exports.
    #[getter]
    fn edition(&self) -> PyResult<&'static str> {
        Ok(match self.0.open()?.info().edition() {
            SdkEdition::Standard => "standard",
            SdkEdition::Advanced => "advanced",
            _ => "unknown",
        })
    }

    /// Path of the selected runtime library.
    #[getter]
    fn library_path(&self) -> PyResult<Option<PathBuf>> {
        Ok(self.0.open()?.info().library_path().map(PathBuf::from))
    }

    /// Support by operation group. This does not imply a hardware or license check.
    #[getter]
    fn capabilities(&self) -> PyResult<BTreeMap<&'static str, bool>> {
        let capabilities = self.0.open()?.capabilities();
        Ok(RuntimeFeature::all()
            .map(|feature| (feature.name(), capabilities.supports(feature)))
            .collect())
    }

    /// Raise CapabilityError with the native refusal for an unavailable group.
    fn require_feature(&self, name: &str) -> PyResult<()> {
        let feature = RuntimeFeature::all()
            .find(|feature| feature.name() == name)
            .ok_or_else(|| PyValueError::new_err(format!("unknown capability {name:?}")))?;
        self.0.open()?.require_feature(feature).map_err(translate)
    }
}

/// A child created with or without an explicit parent owns its Rust lifetime.
pub fn with_runtime<T: Send>(
    py: Python<'_>,
    runtime: Option<&Runtime>,
    work: impl FnOnce(&Ndi) -> grafton_ndi::Result<T> + Send,
) -> PyResult<T> {
    match runtime {
        Some(runtime) => runtime.0.call(py, |owner| work(owner)),
        None => py.detach(move || work(&Ndi::new()?)).map_err(translate),
    }
}
