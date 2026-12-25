//! Frames own packed, initialized Rust storage independently of live handles.
use crate::{
    buffer::{self, Export, Layout, Sample},
    error::{invalid_input, UnsupportedLayoutError},
    formats::{MetadataStatus, PixelFormat, PlanePacking, ScanType},
    input::{explicit_timecode, frame_rate, number},
};
use grafton_ndi as ndi;
use pyo3::{
    exceptions::{PyIndexError, PyValueError},
    prelude::*,
    types::{PyMemoryView, PySlice},
};
use std::sync::Arc;

fn ticks(value: ndi::Timecode) -> Option<i64> {
    (value != ndi::Timecode::SYNTHESIZE).then(|| value.ticks())
}

macro_rules! timing {
    ($name:ident) => {
        #[pymethods]
        impl $name {
            /// Signed 100 ns ticks or None for a sender-synthesized timecode.
            #[getter]
            fn timecode(&self) -> Option<i64> {
                ticks(self.inner.timecode())
            }

            /// Signed 100 ns ticks from the source, or None when undefined.
            #[getter]
            fn timestamp(&self) -> Option<i64> {
                self.inner.timestamp().map(ndi::ReceivedTimestamp::ticks)
            }

            /// Attached UTF-8 text. Check metadata_status when this is None.
            #[getter]
            fn metadata(&self) -> Option<&str> {
                self.inner.metadata()
            }

            /// Whether text was absent, valid, invalid UTF-8 or unterminated.
            #[getter]
            fn metadata_status(&self) -> PyResult<MetadataStatus> {
                self.inner.metadata_status().try_into()
            }
        }
    };
}

fn packed_image(format: ndi::PixelFormat) -> bool {
    matches!(
        format.info().plane_packings(),
        [ndi::PlanePacking::Bgra
            | ndi::PlanePacking::Bgrx
            | ndi::PlanePacking::Rgba
            | ndi::PlanePacking::Rgbx]
    ) && format.info().sample_bits() == 8
}

fn plane_layout(plane: ndi::VideoPlane<'_>) -> PyResult<Layout> {
    let sample = match plane.sample_bits() {
        8 => Sample::Byte,
        16 => Sample::Word,
        _ => {
            return Err(UnsupportedLayoutError::new_err(
                "unsupported video sample precision",
            ))
        }
    };
    Layout::new(
        sample,
        plane.row_count(),
        plane.groups_per_row(),
        plane.packing().samples_per_group(),
    )
}

/// One plane in SDK order. A view of it retains the whole frame.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct VideoPlane {
    owner: Arc<ndi::VideoFrame>,
    index: usize,
    layout: Layout,
}

impl VideoPlane {
    fn plane(&self) -> PyResult<ndi::VideoPlane<'_>> {
        self.owner
            .plane(self.index)
            .ok_or_else(|| PyIndexError::new_err("invalid plane"))
    }
}

impl Export for VideoPlane {
    type Element = u8;
    fn buffer(&self) -> PyResult<(&Layout, &[u8])> {
        let data = self
            .plane()?
            .data()
            .ok_or_else(|| UnsupportedLayoutError::new_err("plane rows are not adjacent"))?;
        Ok((&self.layout, data))
    }
}

#[pymethods]
impl VideoPlane {
    /// Role and memory order of the repeating component group.
    #[getter]
    fn packing(&self) -> PyResult<PlanePacking> {
        self.plane()?.packing().try_into()
    }

    /// Precision of one unsigned component in native byte order.
    #[getter]
    fn sample_bits(&self) -> PyResult<u32> {
        Ok(self.plane()?.sample_bits())
    }

    /// Number of complete groups in each active row.
    #[getter]
    fn groups_per_row(&self) -> PyResult<usize> {
        Ok(self.plane()?.groups_per_row())
    }

    /// Number of initialized bytes in one active row.
    #[getter]
    fn active_row_bytes(&self) -> PyResult<usize> {
        Ok(self.plane()?.active_row_bytes())
    }

    /// Distance between consecutive row starts, in bytes.
    #[getter]
    fn row_stride_bytes(&self) -> PyResult<usize> {
        Ok(self.plane()?.row_stride_bytes())
    }

    /// Number of rows in this plane.
    #[getter]
    fn row_count(&self) -> PyResult<usize> {
        Ok(self.plane()?.row_count())
    }

    /// View the plane as read-only NumPy samples, or request a writable copy.
    #[pyo3(signature = (*, copy=false))]
    fn to_numpy(slf: Bound<'_, Self>, copy: bool) -> PyResult<Bound<'_, PyAny>> {
        buffer::numpy(slf.as_any(), copy, false)
    }
}

/// Packed, owned video. Use memoryview(frame) for four-slot RGB images
/// and memoryview(frame.planes[i]) for individual planes of any format.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct VideoFrame {
    pub inner: Arc<ndi::VideoFrame>,
    image: Option<Layout>,
}

impl VideoFrame {
    pub fn owned(frame: ndi::VideoFrame) -> PyResult<Self> {
        let image = frame
            .plane(0)
            .filter(|_| packed_image(frame.pixel_format()))
            .map(plane_layout)
            .transpose()?;
        Ok(Self {
            inner: Arc::new(frame),
            image,
        })
    }
}

impl Export for VideoFrame {
    type Element = u8;
    fn buffer(&self) -> PyResult<(&Layout, &[u8])> {
        let layout = self.image.as_ref().ok_or_else(|| {
            UnsupportedLayoutError::new_err(
                "a single image needs BGRA, BGRX, RGBA or RGBX. Use frame.planes for this layout",
            )
        })?;
        Ok((layout, self.inner.data()))
    }
}

timing!(VideoFrame);

#[pymethods]
impl VideoFrame {
    /// Snapshot contiguous unsigned bytes in SDK plane order. A shaped H×W×4
    /// array is also accepted for packed RGB. A flat input includes row padding.
    #[staticmethod]
    #[pyo3(signature = (data, *, width, height, pixel_format, frame_rate=None, line_stride_bytes=None, scan=None, picture_aspect_ratio=0.0, timecode=None, metadata=None))]
    #[expect(
        clippy::too_many_arguments,
        reason = "keyword-only Python media descriptor"
    )]
    fn from_buffer(
        data: &Bound<'_, PyAny>,
        #[pyo3(from_py_with = number)] width: u32,
        #[pyo3(from_py_with = number)] height: u32,
        pixel_format: PixelFormat,
        #[pyo3(from_py_with = frame_rate)] frame_rate: Option<ndi::FrameRate>,
        #[pyo3(from_py_with = number)] line_stride_bytes: Option<usize>,
        scan: Option<ScanType>,
        #[pyo3(from_py_with = number)] picture_aspect_ratio: f32,
        #[pyo3(from_py_with = explicit_timecode)] timecode: Option<ndi::Timecode>,
        metadata: Option<String>,
    ) -> PyResult<Self> {
        let format = ndi::PixelFormat::from(pixel_format);
        let extent = format
            .buffer_len(width, height, line_stride_bytes)
            .map_err(invalid_input)?;
        let active = format.line_stride_bytes(width).map_err(invalid_input)?;
        let stride = line_stride_bytes.unwrap_or(active);
        let mut builder = ndi::VideoFrame::builder()
            .resolution(width, height)
            .pixel_format(format)
            .scan_type(scan.unwrap_or(ScanType::Progressive).into())
            .picture_aspect_ratio(
                ndi::PictureAspectRatio::new(picture_aspect_ratio).map_err(invalid_input)?,
            )
            .timecode(timecode.unwrap_or_default());
        if let Some(rate) = frame_rate {
            builder = builder.frame_rate(rate);
        }
        if let Some(text) = metadata {
            builder = builder.metadata(text);
        }
        let buffer = buffer::input::<u8>(data, extent)?;
        match buffer.shape() {
            [_] => {}
            [h, w, 4]
                if packed_image(format)
                    && stride == active
                    && *h == height as usize
                    && *w == width as usize => {}
            _ => {
                return Err(PyValueError::new_err(
                    "expected flat storage or an H×W×4 packed RGB array",
                ))
            }
        }
        // PyBuffer copies under the GIL. No Python memory is borrowed as a
        // Rust slice. Tight inputs transfer the snapshot to the Rust builder.
        let snapshot = buffer.to_vec(data.py())?;
        let pixels = if stride == active {
            snapshot
        } else {
            ndi::BorrowedVideoFrame::builder(&snapshot, width, height, format)
                .line_stride_bytes(stride)
                .build()
                .map_err(invalid_input)?
                .to_owned()
                .into_data()
        };
        Self::owned(
            builder
                .data(pixels)
                .build()
                .map_err(|e| invalid_input(e.into_error()))?,
        )
    }

    /// Horizontal pixel count.
    #[getter]
    fn width(&self) -> u32 {
        self.inner.width()
    }

    /// Vertical pixel count.
    #[getter]
    fn height(&self) -> u32 {
        self.inner.height()
    }

    /// Actual pixel storage format of this frame.
    #[getter]
    fn pixel_format(&self) -> PyResult<PixelFormat> {
        self.inner.pixel_format().try_into()
    }

    /// Frame rate as an exact fractions.Fraction.
    #[getter]
    fn frame_rate<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let rate = self.inner.frame_rate();
        py.import("fractions")?
            .getattr("Fraction")?
            .call1((rate.numerator(), rate.denominator()))
    }

    /// Field or scan mode of this frame.
    #[getter]
    fn scan(&self) -> PyResult<ScanType> {
        self.inner.scan_type().try_into()
    }

    /// Display width divided by height. Zero requests square pixels.
    #[getter]
    fn picture_aspect_ratio(&self) -> f32 {
        self.inner.picture_aspect_ratio().get()
    }

    /// Byte stride of the first plane after packing.
    #[getter]
    fn line_stride_bytes(&self) -> usize {
        self.inner.line_stride_bytes()
    }

    /// All planes in SDK order, sharing this frame's active storage.
    #[getter]
    fn planes(&self) -> PyResult<Vec<VideoPlane>> {
        self.inner
            .planes()
            .enumerate()
            .map(|(index, plane)| {
                Ok(VideoPlane {
                    owner: Arc::clone(&self.inner),
                    index,
                    layout: plane_layout(plane)?,
                })
            })
            .collect()
    }

    /// Return a read-only H×W×4 view of a supported image, or a writable copy.
    #[pyo3(signature = (*, copy=false))]
    fn to_numpy(slf: Bound<'_, Self>, copy: bool) -> PyResult<Bound<'_, PyAny>> {
        buffer::numpy(slf.as_any(), copy, false)
    }
}

/// Planar native float32 audio. Rows are channels, columns are samples.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct AudioFrame {
    pub inner: ndi::AudioFrame,
    layout: Layout,
}

impl AudioFrame {
    pub fn owned(frame: ndi::AudioFrame) -> PyResult<Self> {
        let layout = Layout::new(
            Sample::Float,
            frame.num_channels() as usize,
            frame.num_samples() as usize,
            1,
        )?;
        Ok(Self {
            inner: frame,
            layout,
        })
    }
}

impl Export for AudioFrame {
    type Element = f32;
    fn buffer(&self) -> PyResult<(&Layout, &[f32])> {
        Ok((&self.layout, self.inner.data()))
    }
}

timing!(AudioFrame);

#[pymethods]
impl AudioFrame {
    /// Snapshot contiguous native float32 samples. A flat input may include
    /// gaps between channels. Shaped input must be channels × samples.
    #[staticmethod]
    #[pyo3(signature = (data, *, sample_rate, channels, samples_per_channel, channel_stride_bytes=None, timecode=None, metadata=None))]
    fn from_buffer(
        data: &Bound<'_, PyAny>,
        #[pyo3(from_py_with = number)] sample_rate: u32,
        #[pyo3(from_py_with = number)] channels: u32,
        #[pyo3(from_py_with = number)] samples_per_channel: u32,
        #[pyo3(from_py_with = number)] channel_stride_bytes: Option<usize>,
        #[pyo3(from_py_with = explicit_timecode)] timecode: Option<ndi::Timecode>,
        metadata: Option<String>,
    ) -> PyResult<Self> {
        let extent = ndi::AudioFormat::Fltp
            .buffer_len(
                sample_rate,
                channels,
                samples_per_channel,
                channel_stride_bytes,
            )
            .map_err(invalid_input)?;
        let buffer = buffer::input::<f32>(data, extent)?;
        let active = samples_per_channel as usize * size_of::<f32>();
        let stride = channel_stride_bytes.unwrap_or(active);
        match buffer.shape() {
            [_] => {}
            [c, s]
                if stride == active
                    && *c == channels as usize
                    && *s == samples_per_channel as usize => {}
            _ => {
                return Err(PyValueError::new_err(
                    "expected flat storage or a channels × samples array",
                ))
            }
        }
        let snapshot = buffer.to_vec(data.py())?;
        let samples = if stride == active {
            snapshot
        } else {
            ndi::BorrowedAudioFrame::builder(&snapshot, sample_rate, channels, samples_per_channel)
                .channel_stride_bytes(stride)
                .build()
                .map_err(invalid_input)?
                .to_owned()
                .into_data()
        };
        let mut builder = ndi::AudioFrame::builder()
            .sample_rate(sample_rate)
            .num_channels(channels)
            .num_samples(samples_per_channel)
            .timecode(timecode.unwrap_or_default())
            .data(samples);
        if let Some(text) = metadata {
            builder = builder.metadata(text);
        }
        Self::owned(builder.build().map_err(|e| invalid_input(e.into_error()))?)
    }

    /// Sample rate in Hz.
    #[getter]
    fn sample_rate(&self) -> u32 {
        self.inner.sample_rate()
    }

    /// Number of independent channels.
    #[getter]
    fn channels(&self) -> u32 {
        self.inner.num_channels()
    }

    /// Count of active samples in each channel.
    #[getter]
    fn samples_per_channel(&self) -> u32 {
        self.inner.num_samples()
    }

    /// Byte distance between consecutive packed channel starts.
    #[getter]
    fn channel_stride_bytes(&self) -> usize {
        self.inner.channel_stride_bytes()
    }

    /// Borrow a single channel as a one-dimensional read-only float32 memoryview.
    fn channel(
        slf: Bound<'_, Self>,
        #[pyo3(from_py_with = number)] index: usize,
    ) -> PyResult<Bound<'_, PyAny>> {
        let frame = &slf.get().inner;
        let channel = frame
            .channel_data(index)
            .ok_or_else(|| PyIndexError::new_err("channel out of range"))?;
        // Channels of an owned frame are contiguous. The validated audio
        // extent fits isize, including the end of this last sample.
        let count = channel.len() as isize;
        let start = index as isize * count;
        let range = PySlice::new(slf.py(), start, start + count, 1);
        PyMemoryView::from(slf.as_any())?
            .call_method1("cast", ("B",))?
            .call_method1("cast", ("f",))?
            .get_item(range)
    }

    /// Return channel-major float32 samples. Interleaved output needs an explicit copy.
    #[pyo3(signature = (*, copy=false, interleaved=false))]
    fn to_numpy(slf: Bound<'_, Self>, copy: bool, interleaved: bool) -> PyResult<Bound<'_, PyAny>> {
        buffer::numpy(slf.as_any(), copy, interleaved)
    }
}

/// Standalone UTF-8 metadata. The caller supplies any required XML syntax.
#[pyclass(frozen, module = "grafton_ndi")]
pub struct MetadataFrame(pub ndi::MetadataFrame);

#[pymethods]
impl MetadataFrame {
    #[new]
    #[pyo3(signature = (text, *, timecode=None))]
    fn new(
        text: String,
        #[pyo3(from_py_with = explicit_timecode)] timecode: Option<ndi::Timecode>,
    ) -> PyResult<Self> {
        Ok(Self(
            ndi::MetadataFrame::new(text)
                .map_err(|e| invalid_input(e.into_error()))?
                .with_timecode(timecode.unwrap_or_default()),
        ))
    }

    /// Complete validated UTF-8 payload, excluding the SDK terminator.
    #[getter]
    fn text(&self) -> &str {
        self.0.data()
    }

    /// Signed 100 ns ticks, or None to request synthesis.
    #[getter]
    fn timecode(&self) -> Option<i64> {
        ticks(self.0.timecode())
    }
}
