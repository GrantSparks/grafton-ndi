//! Public names for the supported Rust enum values. Storage semantics stay in Rust.
use crate::error::UnsupportedLayoutError;
use grafton_ndi as ndi;
use pyo3::{prelude::*, types::PyType};

type MemberReduction<'py> = (Bound<'py, PyAny>, (Bound<'py, PyType>, &'static str));

macro_rules! media_enum {
    ($name:ident, $native:ident, $doc:literal, $($variant:ident => $public:literal),+ $(,)?) => {
        #[doc = $doc]
        #[pyclass(frozen, eq, hash, from_py_object, module = "grafton_ndi")]
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $(#[pyo3(name = $public)] $variant,)+ }

        #[pymethods]
        impl $name {
            /// Stable public attribute name on the member's class.
            #[getter]
            fn name(&self) -> &'static str {
                match self { $(Self::$variant => $public,)+ }
            }

            // Restore the canonical class attribute, including for values
            // obtained from a native frame rather than a Python constant.
            fn __reduce__<'py>(&self, py: Python<'py>) -> PyResult<MemberReduction<'py>> {
                Ok((py.import("builtins")?.getattr("getattr")?, (py.get_type::<Self>(), self.name())))
            }
        }

        impl From<$name> for ndi::$native {
            fn from(value: $name) -> Self {
                match value { $($name::$variant => Self::$variant,)+ }
            }
        }

        impl TryFrom<ndi::$native> for $name {
            type Error = PyErr;

            fn try_from(value: ndi::$native) -> PyResult<Self> {
                match value {
                    $(ndi::$native::$variant => Ok(Self::$variant),)+
                    _ => Err(UnsupportedLayoutError::new_err(format!("unsupported {} {value:?}", stringify!($name)))),
                }
            }
        }
    };
}

media_enum!(
    PixelFormat,
    PixelFormat,
    "Decoded pixel storage format.",
    Uyvy => "UYVY",
    Uyva => "UYVA",
    P216 => "P216",
    Pa16 => "PA16",
    Yv12 => "YV12",
    I420 => "I420",
    Nv12 => "NV12",
    Bgra => "BGRA",
    Bgrx => "BGRX",
    Rgba => "RGBA",
    Rgbx => "RGBX",
    Na48 => "NA48",
    Nb48 => "NB48",
    Na4g => "NA4G",
    Nb4g => "NB4G",
);
media_enum!(
    PlanePacking,
    PlanePacking,
    "Components of a repeating group in memory order.",
    Bgra => "BGRA",
    Bgrx => "BGRX",
    Rgba => "RGBA",
    Rgbx => "RGBX",
    Uyvy => "UYVY",
    Luma => "LUMA",
    Cb => "CB",
    Cr => "CR",
    CbCr => "CB_CR",
    Alpha => "ALPHA",
);
media_enum!(
    ScanType,
    ScanType,
    "Progressive, interlaced or single-field video.",
    Progressive => "PROGRESSIVE",
    Interlaced => "INTERLACED",
    Field0 => "FIELD0",
    Field1 => "FIELD1",
);
media_enum!(
    MetadataStatus,
    FrameMetadataStatus,
    "Presence or validation status of attached UTF-8 text.",
    Absent => "ABSENT",
    Text => "TEXT",
    NotUtf8 => "NOT_UTF8",
    Unterminated => "UNTERMINATED",
);
media_enum!(
    ColorFormat,
    ReceiverColorFormat,
    "Requested receiver color policy. Inspect the actual frame format.",
    BgrxBgra => "BGRX_BGRA",
    UyvyBgra => "UYVY_BGRA",
    RgbxRgba => "RGBX_RGBA",
    UyvyRgba => "UYVY_RGBA",
    Fastest => "FASTEST",
    Best => "BEST",
    Best444 => "BEST444",
);
media_enum!(
    Bandwidth,
    ReceiverBandwidth,
    "Requested receiver bandwidth and media selection.",
    MetadataOnly => "METADATA_ONLY",
    AudioOnly => "AUDIO_ONLY",
    Lowest => "LOWEST",
    Highest => "HIGHEST",
    VideoOnlyLowest => "VIDEO_ONLY_LOWEST",
    VideoOnlyHighest => "VIDEO_ONLY_HIGHEST",
);

#[pymethods]
impl PixelFormat {
    /// Whether the format defines alpha. X in BGRX and RGBX is unused.
    #[getter]
    fn has_alpha(&self) -> bool {
        ndi::PixelFormat::from(*self).info().has_alpha()
    }

    /// Component precision in bits.
    #[getter]
    fn sample_bits(&self) -> u32 {
        ndi::PixelFormat::from(*self).info().sample_bits()
    }

    /// Plane count, in SDK memory order.
    #[getter]
    fn plane_count(&self) -> usize {
        ndi::PixelFormat::from(*self).info().plane_count()
    }
}

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<PixelFormat>()?;
    module.add_class::<PlanePacking>()?;
    module.add_class::<ScanType>()?;
    module.add_class::<MetadataStatus>()?;
    module.add_class::<ColorFormat>()?;
    module.add_class::<Bandwidth>()
}
