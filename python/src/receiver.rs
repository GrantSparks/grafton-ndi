use crate::{
    discovery::Source,
    error::{seconds, NdiError},
    formats::{Bandwidth, ColorFormat},
    handle::{context_manager, Handle},
    media::{AudioFrame, MetadataFrame, VideoFrame},
    runtime::{with_runtime, Runtime},
};
use grafton_ndi as ndi;
use pyo3::prelude::*;

/// A status invalidation with a connection count at the time of consumption.
#[pyclass(frozen, get_all, module = "grafton_ndi")]
pub struct StatusChanged {
    connections: u32,
}

/// Source information changed. Query the receiver for its actual source name.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct SourceChanged;

/// An unrecognized non-media event. Only its numeric code is retained.
#[pyclass(frozen, get_all, module = "grafton_ndi")]
pub struct UnknownEvent {
    code: u32,
}

/// A new connected name, or name=None for an observed disconnection.
#[pyclass(frozen, get_all, module = "grafton_ndi")]
pub struct SourceNameChange {
    name: Option<String>,
}

impl TryFrom<ndi::SourceNameChange> for SourceNameChange {
    type Error = PyErr;
    fn try_from(value: ndi::SourceNameChange) -> PyResult<Self> {
        let name = match value {
            ndi::SourceNameChange::Connected(name) => Some(name),
            ndi::SourceNameChange::Disconnected => None,
            _ => return Err(NdiError::new_err("unknown source-name change")),
        };
        Ok(Self { name })
    }
}

pub fn event(py: Python<'_>, event: ndi::ReceiverEvent) -> PyResult<Py<PyAny>> {
    Ok(match event {
        ndi::ReceiverEvent::StatusChanged(status) => Py::new(
            py,
            StatusChanged {
                connections: status.connections(),
            },
        )?
        .into_any(),
        ndi::ReceiverEvent::SourceChanged => Py::new(py, SourceChanged)?.into_any(),
        ndi::ReceiverEvent::Unknown(code) => Py::new(py, UnknownEvent { code })?.into_any(),
        _ => return Err(NdiError::new_err("unknown receiver event")),
    })
}

pub fn item(py: Python<'_>, item: ndi::ReceiverItem) -> PyResult<Py<PyAny>> {
    Ok(match item {
        ndi::ReceiverItem::Video(frame) => Py::new(py, VideoFrame::owned(frame)?)?.into_any(),
        ndi::ReceiverItem::Audio(frame) => Py::new(py, AudioFrame::owned(frame)?)?.into_any(),
        ndi::ReceiverItem::Metadata(frame) => Py::new(py, MetadataFrame(frame))?.into_any(),
        ndi::ReceiverItem::Event(value) => event(py, value)?,
        _ => return Err(NdiError::new_err("unknown receiver item")),
    })
}

/// Snapshot of native connections, cumulative media counts and current queues.
#[pyclass(frozen, get_all, module = "grafton_ndi")]
pub struct ConnectionStats {
    connections: u32,
    video_frames_received: u64,
    audio_frames_received: u64,
    metadata_frames_received: u64,
    video_frames_dropped: u64,
    audio_frames_dropped: u64,
    metadata_frames_dropped: u64,
    video_frames_queued: u32,
    audio_frames_queued: u32,
    metadata_frames_queued: u32,
}

impl From<ndi::ConnectionStats> for ConnectionStats {
    fn from(stats: ndi::ConnectionStats) -> Self {
        Self {
            connections: stats.connections(),
            video_frames_received: stats.video_frames_received(),
            audio_frames_received: stats.audio_frames_received(),
            metadata_frames_received: stats.metadata_frames_received(),
            video_frames_dropped: stats.video_frames_dropped(),
            audio_frames_dropped: stats.audio_frames_dropped(),
            metadata_frames_dropped: stats.metadata_frames_dropped(),
            video_frames_queued: stats.video_frames_queued(),
            audio_frames_queued: stats.audio_frames_queued(),
            metadata_frames_queued: stats.metadata_frames_queued(),
        }
    }
}

pub fn options(
    source: Option<Source>,
    color_format: Option<ColorFormat>,
    bandwidth: Option<Bandwidth>,
    allow_video_fields: bool,
    name: Option<String>,
) -> ndi::ReceiverOptions {
    let mut settings = source
        .map_or_else(ndi::ReceiverOptions::disconnected, |source| {
            ndi::ReceiverOptions::new(source.0)
        })
        .allow_video_fields(allow_video_fields);
    if let Some(color) = color_format {
        settings = settings.color_format(color.into());
    }
    if let Some(bandwidth) = bandwidth {
        settings = settings.bandwidth(bandwidth.into());
    }
    if let Some(name) = name {
        settings = settings.name(name);
    }
    settings
}

/// Capture owned media from a source. Omit the source to start disconnected.
/// Timeouts are in seconds. Each ordinary timeout returns None.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct Receiver(Handle<ndi::Receiver>);

context_manager!(Receiver);

#[pymethods]
impl Receiver {
    #[new]
    #[pyo3(signature = (source=None, *, color_format=None, bandwidth=None, allow_video_fields=true, name=None, runtime=None))]
    fn new(
        py: Python<'_>,
        source: Option<Source>,
        color_format: Option<ColorFormat>,
        bandwidth: Option<Bandwidth>,
        allow_video_fields: bool,
        name: Option<String>,
        runtime: Option<&Runtime>,
    ) -> PyResult<Self> {
        let settings = options(source, color_format, bandwidth, allow_video_fields, name);
        with_runtime(py, runtime, move |ndi| ndi::Receiver::new(ndi, &settings))
            .map(|rx| Self(Handle::new(rx)))
    }

    /// Wait once for any medium or coalesced receiver event.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_any(&self, py: Python<'_>, timeout: f64) -> PyResult<Option<Py<PyAny>>> {
        let wait = seconds(timeout)?;
        self.0
            .call(py, |rx| rx.capture_any(wait))?
            .map(|value| item(py, value))
            .transpose()
    }

    /// Capture one owned video frame, retaining only active pixels.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_video(&self, py: Python<'_>, timeout: f64) -> PyResult<Option<VideoFrame>> {
        let wait = seconds(timeout)?;
        self.0
            .call(py, |rx| rx.capture_video(wait))?
            .map(VideoFrame::owned)
            .transpose()
    }

    /// Capture one owned planar audio frame.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_audio(&self, py: Python<'_>, timeout: f64) -> PyResult<Option<AudioFrame>> {
        let wait = seconds(timeout)?;
        self.0
            .call(py, |rx| rx.capture_audio(wait))?
            .map(AudioFrame::owned)
            .transpose()
    }

    /// Capture one standalone UTF-8 metadata frame.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_metadata(&self, py: Python<'_>, timeout: f64) -> PyResult<Option<MetadataFrame>> {
        let wait = seconds(timeout)?;
        Ok(self
            .0
            .call(py, |rx| rx.capture_metadata(wait))?
            .map(MetadataFrame))
    }

    /// Consume an event. Competes with capture_any for coalesced notifications.
    #[pyo3(signature = (timeout=0.0))]
    fn next_event(&self, py: Python<'_>, timeout: f64) -> PyResult<Option<Py<PyAny>>> {
        let wait = seconds(timeout)?;
        self.0
            .call(py, |rx| rx.next_event(wait))?
            .map(|value| event(py, value))
            .transpose()
    }

    /// Read an actual source-name change. None means the wait expired.
    #[pyo3(signature = (timeout=0.0))]
    fn wait_for_source_name_change(
        &self,
        py: Python<'_>,
        timeout: f64,
    ) -> PyResult<Option<SourceNameChange>> {
        let wait = seconds(timeout)?;
        self.0
            .call(py, |rx| rx.wait_for_source_name_change(wait))?
            .map(SourceNameChange::try_from)
            .transpose()
    }

    /// Query current connections, totals and queue depth.
    fn connection_stats(&self, py: Python<'_>) -> PyResult<ConnectionStats> {
        self.0
            .call(py, ndi::Receiver::connection_stats)
            .map(Into::into)
    }

    /// Read the latest requested source, which can differ from the live peer.
    fn connection_target(&self, py: Python<'_>) -> PyResult<Option<Source>> {
        Ok(self
            .0
            .call(py, |rx| Ok(rx.connection_target()))?
            .map(Source))
    }

    /// Request a new connection and remember this target.
    fn connect_to(&self, py: Python<'_>, source: Source) -> PyResult<()> {
        self.0.call(py, |rx| {
            rx.connect_to(&source.0);
            Ok(())
        })
    }

    /// Disconnect without forgetting the previous target.
    fn disconnect(&self, py: Python<'_>) -> PyResult<()> {
        self.0.call(py, |rx| {
            rx.disconnect();
            Ok(())
        })
    }

    /// Request another connection to the remembered target.
    fn reconnect(&self, py: Python<'_>) -> PyResult<()> {
        self.0.call(py, |rx| {
            rx.reconnect();
            Ok(())
        })
    }
}

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Receiver>()?;
    module.add_class::<ConnectionStats>()?;
    module.add_class::<SourceNameChange>()?;
    module.add_class::<StatusChanged>()?;
    module.add_class::<SourceChanged>()?;
    module.add_class::<UnknownEvent>()
}
