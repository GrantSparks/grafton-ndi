use crate::error::{translate, ClosedError};
use parking_lot::Mutex;
use pyo3::prelude::*;

/// Close withdraws the handle from new calls. Each admitted call owns a lease
/// until it returns. Neither blocking native work nor destruction holds a lock
/// or requires reattaching to Python. Store a cheap cloneable owner, using
/// the adapters' own Arc where available.
pub struct Handle<T>(Mutex<Option<T>>);

impl<T: Send + Clone> Handle<T> {
    pub fn new(value: T) -> Self {
        Self(Mutex::new(Some(value)))
    }

    pub fn open(&self) -> PyResult<T> {
        self.0
            .lock()
            .clone()
            .ok_or_else(|| ClosedError::new_err("NDI handle is closed"))
    }

    pub fn call<R: Send>(
        &self,
        py: Python<'_>,
        work: impl FnOnce(&T) -> grafton_ndi::Result<R> + Send,
    ) -> PyResult<R> {
        let owner = self.open()?;
        py.detach(move || work(&owner)).map_err(translate)
    }

    pub fn close(&self, py: Python<'_>) {
        let owner = self.0.lock().take();
        py.detach(move || drop(owner));
    }

    pub fn closed(&self) -> bool {
        self.0.lock().is_none()
    }
}

macro_rules! context_manager {
    ($name:ident) => {
        #[pyo3::pymethods]
        impl $name {
            /// Release this handle. Calls already admitted may finish.
            fn close(&self, py: Python<'_>) {
                self.0.close(py);
            }

            /// Whether this handle has been closed.
            #[getter]
            fn closed(&self) -> bool {
                self.0.closed()
            }

            fn __enter__(slf: Bound<'_, Self>) -> PyResult<Bound<'_, Self>> {
                slf.get().0.open()?;
                Ok(slf)
            }

            fn __exit__(
                &self,
                py: Python<'_>,
                _ty: &Bound<'_, PyAny>,
                _value: &Bound<'_, PyAny>,
                _traceback: &Bound<'_, PyAny>,
            ) {
                self.close(py);
            }
        }
    };
}
pub(crate) use context_manager;
