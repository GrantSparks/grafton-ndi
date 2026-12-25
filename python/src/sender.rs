use crate::{
    discovery::Source,
    handle::{context_manager, interruptible, Handle},
    input::{extract_seconds, seconds},
    media::{AudioFrame, MetadataFrame, VideoFrame},
    runtime::{with_runtime, Runtime},
};
use grafton_ndi as ndi;
use pyo3::{exceptions::PyValueError, prelude::*};
use std::sync::Arc;

fn validate_attached(status: ndi::FrameMetadataStatus) -> PyResult<()> {
    match status {
        ndi::FrameMetadataStatus::Absent | ndi::FrameMetadataStatus::Text => Ok(()),
        _ => Err(PyValueError::new_err(
            "cannot forward a frame with unreadable attached metadata",
        )),
    }
}

/// Synchronously submit immutable frames. A clocked send can block.
/// Returning from a send does not acknowledge delivery to a remote receiver.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct Sender(Handle<Arc<ndi::Sender>>);

context_manager!(Sender);

#[pymethods]
impl Sender {
    #[new]
    #[pyo3(signature = (name, *, clock_video=true, clock_audio=true, groups=None, runtime=None))]
    fn new(
        py: Python<'_>,
        name: String,
        clock_video: bool,
        clock_audio: bool,
        groups: Option<Vec<String>>,
        runtime: Option<&Runtime>,
    ) -> PyResult<Self> {
        let mut settings = ndi::SenderOptions::new(name)
            .clock_video(clock_video)
            .clock_audio(clock_audio);
        if let Some(groups) = groups {
            settings = settings.groups(groups);
        }
        with_runtime(py, runtime, move |ndi| ndi::Sender::new(ndi, &settings))
            .map(|sender| Self(Handle::new(Arc::new(sender))))
    }

    /// Query this sender's advertised identity. Its address may be absent.
    #[getter]
    fn source(&self, py: Python<'_>) -> PyResult<Source> {
        self.0.call(py, |sender| sender.source()).map(Source)
    }

    /// Number of receivers currently connected.
    fn connection_count(&self, py: Python<'_>) -> PyResult<u32> {
        self.0.call(py, |sender| sender.connection_count())
    }

    /// Return a positive count after connection, or None on timeout.
    #[pyo3(signature = (timeout=1.0))]
    fn wait_for_connection(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<u32>> {
        let wait = seconds(timeout)?;
        Ok(self
            .0
            .wait(py, |sender| {
                interruptible(sender.as_ref()).wait_for_connection(wait)
            })?
            .map(u32::from))
    }

    /// Submit the retained Rust video frame, including its validated send room.
    fn send_video(&self, py: Python<'_>, frame: &VideoFrame) -> PyResult<()> {
        validate_attached(frame.inner.metadata_status())?;
        self.0
            .call(py, |sender| sender.send_video(frame.inner.as_ref()))
    }

    /// Submit planar samples directly from the retained Rust frame.
    fn send_audio(&self, py: Python<'_>, frame: &AudioFrame) -> PyResult<()> {
        validate_attached(frame.inner.metadata_status())?;
        self.0.call(py, |sender| {
            sender.send_audio(&frame.inner);
            Ok(())
        })
    }

    /// Submit standalone metadata to receivers of this sender.
    fn send_metadata(&self, py: Python<'_>, frame: &MetadataFrame) -> PyResult<()> {
        self.0.call(py, |sender| {
            sender.send_metadata(&frame.0);
            Ok(())
        })
    }
}
