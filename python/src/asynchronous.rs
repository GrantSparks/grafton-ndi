//! The public Python coroutines call these private methods on first poll.
//! Cancelling the returned asyncio future drops the Rust wait. Only owned
//! results reach the bridge, after the worker has released any SDK guard.
use crate::{
    discovery::{sources, Finder, Source},
    error::translate,
    handle::Handle,
    input::{extract_seconds, seconds},
    media::{AudioFrame, MetadataFrame, VideoFrame},
    receiver::{Event, Item, Receiver, SourceNameChange},
};
use grafton_ndi::asynchronous::tokio::AsyncSourceWatch;
use pyo3::{exceptions::PyValueError, prelude::*};
use pyo3_async_runtimes::tokio::future_into_py;

#[pymethods]
impl Finder {
    fn _current_sources<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let mut watch = self.0.open()?.watch();
        future_into_py(py, async move {
            watch
                .current_sources()
                .await
                .map(sources)
                .map_err(translate)
        })
    }

    fn _find_sources<'py>(
        &self,
        py: Python<'py>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Bound<'py, PyAny>> {
        let wait = seconds(timeout)?;
        let finder = self.0.open()?;
        future_into_py(py, async move {
            finder
                .find_sources(wait)
                .await
                .map(sources)
                .map_err(translate)
        })
    }

    fn _find_source_by_name<'py>(
        &self,
        py: Python<'py>,
        name: String,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Bound<'py, PyAny>> {
        let wait = seconds(timeout)?;
        let finder = self.0.open()?;
        future_into_py(py, async move {
            finder
                .find_source_by_name(&name, wait)
                .await
                .map(|result| result.map(Source))
                .map_err(translate)
        })
    }

    fn _watch(&self) -> PyResult<Watch> {
        Ok(Watch::new(self.0.open()?.watch()))
    }
}

// Rust commits a cursor when its future is ready. The Python task may still
// be cancelled while the result is being delivered to its event loop. Work
// on a clone and let the task replace its cursor only on a successful await.
#[pyclass(frozen, name = "_Watch", module = "grafton_ndi._native")]
struct Watch(Handle<AsyncSourceWatch>);

impl Watch {
    fn new(cursor: AsyncSourceWatch) -> Self {
        Self(Handle::new(cursor))
    }
}

#[pymethods]
impl Watch {
    fn close(&self, py: Python<'_>) {
        self.0.close(py);
    }

    fn current_sources<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let mut cursor = self.0.open()?;
        future_into_py(py, async move {
            let values = cursor.current_sources().await.map_err(translate)?;
            Ok((Self::new(cursor), sources(values)))
        })
    }

    fn wait_for_change<'py>(
        &self,
        py: Python<'py>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Bound<'py, PyAny>> {
        let wait = seconds(timeout)?;
        let mut cursor = self.0.open()?;
        future_into_py(py, async move {
            let changed = cursor.wait_for_change(wait).await.map_err(translate)?;
            Ok((Self::new(cursor), changed))
        })
    }
}

// Each wait selects exactly one Rust operation. The Rust adapter starts its
// deadline before submitting to the blocking pool and checks for cancellation
// between bounded attempts. Do not add a Python poll or a frame queue here.
macro_rules! receiver_waits {
    ($($method:ident => $operation:ident, $convert:expr;)+) => {
        #[pymethods]
        impl Receiver {
            $(fn $method<'py>(&self, py: Python<'py>, #[pyo3(from_py_with = extract_seconds)] timeout: f64) -> PyResult<Bound<'py, PyAny>> {
                let wait = seconds(timeout)?;
                let receiver = self.0.open()?;
                future_into_py(py, async move {
                    receiver.$operation(wait).await.map_err(translate)?.map($convert).transpose()
                })
            })+
        }
    };
}

receiver_waits! {
    _capture_any => capture_any, Item::try_from;
    _capture_video => capture_video, VideoFrame::owned;
    _capture_audio => capture_audio, AudioFrame::owned;
    _capture_metadata => capture_metadata, |value| Ok(MetadataFrame(value));
    _next_event => next_event, Event::try_from;
    _wait_for_source_name_change => wait_for_source_name_change, SourceNameChange::try_from;
}

#[pymethods]
impl Receiver {
    fn _connect_to<'py>(&self, py: Python<'py>, source: Source) -> PyResult<Bound<'py, PyAny>> {
        let receiver = self.0.open()?;
        let source = source.into_target()?;
        future_into_py(py, async move {
            receiver.connect_to(&source).await.map_err(translate)
        })
    }

    fn _disconnect<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let receiver = self.0.open()?;
        future_into_py(
            py,
            async move { receiver.disconnect().await.map_err(translate) },
        )
    }

    fn _reconnect<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let receiver = self.0.open()?;
        future_into_py(
            py,
            async move { receiver.reconnect().await.map_err(translate) },
        )
    }
}

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    // Configure only the extension's private runtime. The builder doesn't
    // start threads until the first async call. Leave Tokio defaults intact
    // unless the host explicitly limits concurrent blocking workers.
    if let Some(value) = std::env::var_os("GRAFTON_NDI_ASYNC_WORKERS") {
        let workers = value
            .to_str()
            .and_then(|s| s.parse::<std::num::NonZeroU16>().ok())
            .ok_or_else(|| {
                PyValueError::new_err("GRAFTON_NDI_ASYNC_WORKERS must be between 1 and 65535")
            })?;
        let mut builder = tokio::runtime::Builder::new_multi_thread();
        builder
            .enable_all()
            .max_blocking_threads(workers.get().into());
        pyo3_async_runtimes::tokio::init(builder);
    }
    module.add_class::<Watch>()
}
