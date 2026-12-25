//! Public names for the supported Rust enum values. Storage semantics stay in Rust.
use crate::error::UnsupportedLayoutError;
use grafton_ndi as ndi;
use pyo3::prelude::*;

macro_rules! media_enum {
    ($name:ident, $native:ident, $doc:literal, $($variant:ident),+ $(,)?) => {
        #[doc = $doc]
        #[pyclass(frozen, eq, hash, from_py_object, module = "grafton_ndi", rename_all = "SCREAMING_SNAKE_CASE")]
        #[derive(Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($variant,)+ }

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
    Uyvy,
    Uyva,
    P216,
    Pa16,
    Yv12,
    I420,
    Nv12,
    Bgra,
    Bgrx,
    Rgba,
    Rgbx,
    Na48,
    Nb48,
    Na4g,
    Nb4g
);
media_enum!(
    PlanePacking,
    PlanePacking,
    "Components of a repeating group in memory order.",
    Bgra,
    Bgrx,
    Rgba,
    Rgbx,
    Uyvy,
    Luma,
    Cb,
    Cr,
    CbCr,
    Alpha
);
media_enum!(
    ScanType,
    ScanType,
    "Progressive, interlaced or single-field video.",
    Progressive,
    Interlaced,
    Field0,
    Field1
);
media_enum!(
    MetadataStatus,
    FrameMetadataStatus,
    "Presence or validation status of attached UTF-8 text.",
    Absent,
    Text,
    NotUtf8,
    Unterminated
);
media_enum!(
    ColorFormat,
    ReceiverColorFormat,
    "Requested receiver color policy. Inspect the actual frame format.",
    BgrxBgra,
    UyvyBgra,
    RgbxRgba,
    UyvyRgba,
    Fastest,
    Best,
    Best444
);
media_enum!(
    Bandwidth,
    ReceiverBandwidth,
    "Requested receiver bandwidth and media selection.",
    MetadataOnly,
    AudioOnly,
    Lowest,
    Highest,
    VideoOnlyLowest,
    VideoOnlyHighest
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
