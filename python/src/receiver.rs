use crate::{
    discovery::Source,
    error::NdiError,
    formats::{Bandwidth, ColorFormat},
    handle::{context_manager, interruptible, Handle},
    input::{extract_seconds, seconds},
    media::{AudioFrame, MetadataFrame, VideoFrame},
    runtime::{with_runtime, Runtime},
};
use grafton_ndi as ndi;
use pyo3::{exceptions::PyValueError, prelude::*};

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

// Convert only after Rust releases the SDK guard. Each single-field
// variant converts directly to its Python type on the delivery thread.
#[derive(IntoPyObject)]
pub enum Event {
    Status(StatusChanged),
    Source(SourceChanged),
    Unknown(UnknownEvent),
}

impl TryFrom<ndi::ReceiverEvent> for Event {
    type Error = PyErr;
    fn try_from(event: ndi::ReceiverEvent) -> PyResult<Self> {
        Ok(match event {
            ndi::ReceiverEvent::StatusChanged(status) => Self::Status(StatusChanged {
                connections: status.connections(),
            }),
            ndi::ReceiverEvent::SourceChanged => Self::Source(SourceChanged),
            ndi::ReceiverEvent::Unknown(code) => Self::Unknown(UnknownEvent { code }),
            _ => return Err(NdiError::new_err("unknown receiver event")),
        })
    }
}

#[derive(IntoPyObject)]
pub enum Item {
    Video(VideoFrame),
    Audio(AudioFrame),
    Metadata(MetadataFrame),
    Event(Event),
}

impl TryFrom<ndi::ReceiverItem> for Item {
    type Error = PyErr;
    fn try_from(item: ndi::ReceiverItem) -> PyResult<Self> {
        Ok(match item {
            ndi::ReceiverItem::Video(frame) => Self::Video(VideoFrame::owned(frame)?),
            ndi::ReceiverItem::Audio(frame) => Self::Audio(AudioFrame::owned(frame)?),
            ndi::ReceiverItem::Metadata(frame) => Self::Metadata(MetadataFrame(frame)),
            ndi::ReceiverItem::Event(value) => Self::Event(value.try_into()?),
            _ => return Err(NdiError::new_err("unknown receiver item")),
        })
    }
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

impl Source {
    pub fn into_target(self) -> PyResult<ndi::Source> {
        if self.0.is_empty() {
            return Err(PyValueError::new_err(
                "a receiver target needs a name or address. Use None to start disconnected or call disconnect()",
            ));
        }
        Ok(self.0)
    }
}

fn options(
    source: Option<ndi::Source>,
    color_format: Option<ColorFormat>,
    bandwidth: Option<Bandwidth>,
    allow_video_fields: bool,
    name: Option<String>,
) -> ndi::ReceiverOptions {
    let mut settings = source
        .map_or_else(
            ndi::ReceiverOptions::disconnected,
            ndi::ReceiverOptions::new,
        )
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

/// Capture from a named or addressed source. Omit it or use None to start disconnected.
/// Timeouts are in seconds. Each ordinary timeout returns None.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct Receiver(pub Handle<ndi::asynchronous::tokio::AsyncReceiver>);

impl Receiver {
    fn wait<T: Send>(
        &self,
        py: Python<'_>,
        work: impl FnOnce(
                ndi::Interruptible<'_, ndi::Receiver, PyErr>,
            ) -> ndi::Result<std::ops::ControlFlow<PyErr, T>>
            + Send,
    ) -> PyResult<T> {
        self.0
            .wait(py, |owner| work(interruptible(owner.receiver())))
    }

    fn call<T: Send>(
        &self,
        py: Python<'_>,
        work: impl FnOnce(&ndi::Receiver) -> ndi::Result<T> + Send,
    ) -> PyResult<T> {
        self.0.call(py, |owner| work(owner.receiver()))
    }
}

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
        let source = source.map(Source::into_target).transpose()?;
        let settings = options(source, color_format, bandwidth, allow_video_fields, name);
        with_runtime(py, runtime, move |ndi| ndi::Receiver::new(ndi, &settings)).map(|rx| {
            Self(Handle::new(ndi::asynchronous::tokio::AsyncReceiver::new(
                rx,
            )))
        })
    }

    /// Wait once for any medium or coalesced receiver event.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_any(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<Item>> {
        let wait = seconds(timeout)?;
        self.wait(py, |rx| rx.capture_any(wait))?
            .map(Item::try_from)
            .transpose()
    }

    /// Capture one owned video frame, retaining only active pixels.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_video(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<VideoFrame>> {
        let wait = seconds(timeout)?;
        self.wait(py, |rx| rx.capture_video(wait))?
            .map(VideoFrame::owned)
            .transpose()
    }

    /// Capture one owned planar audio frame.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_audio(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<AudioFrame>> {
        let wait = seconds(timeout)?;
        self.wait(py, |rx| rx.capture_audio(wait))?
            .map(AudioFrame::owned)
            .transpose()
    }

    /// Capture one standalone UTF-8 metadata frame.
    #[pyo3(signature = (timeout=1.0))]
    fn capture_metadata(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<MetadataFrame>> {
        let wait = seconds(timeout)?;
        Ok(self
            .wait(py, |rx| rx.capture_metadata(wait))?
            .map(MetadataFrame))
    }

    /// Consume an event. Competes with capture_any for coalesced notifications.
    #[pyo3(signature = (timeout=0.0))]
    fn next_event(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<Event>> {
        let wait = seconds(timeout)?;
        self.wait(py, |rx| rx.next_event(wait))?
            .map(Event::try_from)
            .transpose()
    }

    /// Read an actual source-name change. None means the wait expired.
    #[pyo3(signature = (timeout=0.0))]
    fn wait_for_source_name_change(
        &self,
        py: Python<'_>,
        #[pyo3(from_py_with = extract_seconds)] timeout: f64,
    ) -> PyResult<Option<SourceNameChange>> {
        let wait = seconds(timeout)?;
        self.wait(py, |rx| rx.wait_for_source_name_change(wait))?
            .map(SourceNameChange::try_from)
            .transpose()
    }

    /// Query current connections, totals and queue depth.
    fn connection_stats(&self, py: Python<'_>) -> PyResult<ConnectionStats> {
        self.call(py, ndi::Receiver::connection_stats)
            .map(Into::into)
    }

    /// Read the latest requested source, which can differ from the live peer.
    fn connection_target(&self, py: Python<'_>) -> PyResult<Option<Source>> {
        Ok(self.call(py, |rx| Ok(rx.connection_target()))?.map(Source))
    }

    /// Connect to a named or addressed source. Use disconnect() to detach.
    fn connect_to(&self, py: Python<'_>, source: Source) -> PyResult<()> {
        let owner = self.0.open()?;
        let source = source.into_target()?;
        py.detach(move || owner.receiver().connect_to(&source));
        Ok(())
    }

    /// Disconnect without forgetting the previous target.
    fn disconnect(&self, py: Python<'_>) -> PyResult<()> {
        self.call(py, |rx| {
            rx.disconnect();
            Ok(())
        })
    }

    /// Request another connection to the remembered target.
    fn reconnect(&self, py: Python<'_>) -> PyResult<()> {
        self.call(py, |rx| {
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
