//! One checked, C-contiguous, read-only buffer exporter for all owned media.
use pyo3::{
    buffer::{Element, PyBuffer},
    exceptions::{PyBufferError, PyOverflowError, PyValueError},
    ffi,
    prelude::*,
    pyclass::boolean_struct::True,
    types::{PyDict, PyMemoryView},
    PyClass,
};
use std::ffi::{c_int, CStr};

pub enum Sample {
    Byte,
    Word,
    Float,
}

impl Sample {
    fn format(&self) -> &'static CStr {
        match self {
            Self::Byte => c"B",
            Self::Word => c"H",
            Self::Float => c"f",
        }
    }

    fn size(&self) -> isize {
        match self {
            Self::Byte => 1,
            Self::Word => 2,
            Self::Float => 4,
        }
    }
}

/// Shape and stride arrays live at a stable address in the frozen exporter.
/// Every outstanding Py_buffer owns its own reference to that exporter.
pub struct Layout {
    sample: Sample,
    dimensions: c_int,
    shape: [isize; 3],
    strides: [isize; 3],
    len: isize,
}

impl Layout {
    pub fn new(sample: Sample, rows: usize, groups: usize, slots: usize) -> PyResult<Self> {
        let overflow = || PyOverflowError::new_err("media dimensions exceed Python buffer limits");
        let dimensions = if slots == 1 { 2 } else { 3 };
        let mut shape = [0; 3];
        let mut strides = [0; 3];
        let mut len = sample.size();
        for (index, size) in [rows, groups, slots].into_iter().enumerate().rev() {
            shape[index] = isize::try_from(size).map_err(|_| overflow())?;
            strides[index] = len;
            len = len.checked_mul(shape[index]).ok_or_else(overflow)?;
        }
        Ok(Self {
            sample,
            dimensions,
            shape,
            strides,
            len,
        })
    }
}

pub trait Export: PyClass<Frozen = True> + Sync {
    type Element: Element;
    fn buffer(&self) -> PyResult<(&Layout, &[Self::Element])>;
}

/// # Safety
/// Python passes a writable Py_buffer (or null) and must release each success.
pub(crate) unsafe fn export<T: Export>(
    owner: Bound<'_, T>,
    view: *mut ffi::Py_buffer,
    flags: c_int,
) -> PyResult<()> {
    if view.is_null() {
        return Err(PyBufferError::new_err("missing Py_buffer"));
    }
    // SAFETY: initialize even on failure so obj is null until a successful export.
    unsafe { view.write(ffi::Py_buffer::new()) };
    let wants = |mask| flags & mask == mask;
    if wants(ffi::PyBUF_WRITABLE) {
        return Err(PyBufferError::new_err("NDI frames are read-only"));
    }
    let (layout, data) = owner.get().buffer()?;
    if layout.len as usize != size_of_val(data) {
        return Err(PyBufferError::new_err(
            "active data does not match its shape",
        ));
    }
    if wants(ffi::PyBUF_F_CONTIGUOUS) && layout.shape.iter().filter(|&&n| n > 1).count() > 1 {
        return Err(PyBufferError::new_err("NDI media is C-contiguous"));
    }
    // Plane bytes reside in a Vec<u8>. Do not promise native word alignment
    // just because a particular allocator normally provides it.
    if data.as_ptr().align_offset(layout.sample.size() as usize) != 0 {
        return Err(PyBufferError::new_err("unaligned sample data"));
    }
    let mut result = ffi::Py_buffer::new();
    result.buf = data.as_ptr().cast_mut().cast();
    result.len = layout.len;
    result.itemsize = layout.sample.size();
    result.readonly = 1;
    result.ndim = 1;
    if wants(ffi::PyBUF_FORMAT) {
        result.format = layout.sample.format().as_ptr().cast_mut();
    }
    if wants(ffi::PyBUF_ND) {
        result.ndim = layout.dimensions;
        result.shape = layout.shape.as_ptr().cast_mut();
    }
    if wants(ffi::PyBUF_STRIDES) {
        result.strides = layout.strides.as_ptr().cast_mut();
    }
    // Each new reference pins the immutable Rust owner, its shape and its active
    // slice. PyBuffer_Release drops the reference. No per-view allocation or
    // release callback is needed. The format strings have static storage.
    result.obj = owner.into_ptr();
    // SAFETY: the caller supplied this destination. All pointers above remain
    // valid until release and the consumer is only granted read access.
    unsafe { view.write(result) };
    Ok(())
}

pub fn numpy<'py>(
    owner: &Bound<'py, PyAny>,
    copy: bool,
    interleaved: bool,
) -> PyResult<Bound<'py, PyAny>> {
    if interleaved && !copy {
        return Err(PyValueError::new_err("interleaving requires copy=True"));
    }
    let py = owner.py();
    let view = PyMemoryView::from(owner)?;
    let kwargs = PyDict::new(py);
    kwargs.set_item("copy", false)?;
    let array = py
        .import("numpy")?
        .call_method("asarray", (view,), Some(&kwargs))?;
    if interleaved {
        array.getattr("T")?.call_method0("copy")
    } else if copy {
        array.call_method0("copy")
    } else {
        Ok(array)
    }
}

// The generated PyO3 trampoline calls the unsafe slot without an inner block.
// Keep the exception here, separate from the implementation of export().
#[expect(unsafe_op_in_unsafe_fn, reason = "PyO3 buffer slot trampoline")]
mod slots {
    use super::*;
    use crate::media::{AudioFrame, VideoFrame, VideoPlane};

    macro_rules! buffer_protocol {
        ($name:ident) => {
            #[pyo3::pymethods]
            impl $name {
                unsafe fn __getbuffer__(
                    slf: Bound<'_, Self>,
                    view: *mut pyo3::ffi::Py_buffer,
                    flags: std::ffi::c_int,
                ) -> PyResult<()> {
                    // SAFETY: PyO3 forwards CPython's buffer protocol contract.
                    unsafe { crate::buffer::export(slf, view, flags) }
                }
            }
        };
    }

    buffer_protocol!(VideoFrame);
    buffer_protocol!(VideoPlane);
    buffer_protocol!(AudioFrame);
}

/// Reject indirect, non-contiguous and reversed arrays, even for singleton
/// axes that PyBuffer_IsContiguous may ignore. PyO3 checks alignment, format,
/// and item width. Check byte order and extent before allocating.
pub fn input<T: Element>(data: &Bound<'_, PyAny>, bytes: usize) -> PyResult<PyBuffer<T>> {
    let buffer = PyBuffer::<T>::get(data)?;
    // Do not rely on Element::is_compatible_format for byte order. An
    // explicit foreign-endian float must never be read as a native sample.
    let foreign_order = match buffer.format().to_bytes() {
        [b'>' | b'!', ..] => cfg!(target_endian = "little"),
        [b'<', ..] => cfg!(target_endian = "big"),
        _ => false,
    };
    if size_of::<T>() > 1 && foreign_order {
        return Err(PyBufferError::new_err("expected native byte order"));
    }
    let extent = buffer
        .shape()
        .iter()
        .try_fold(size_of::<T>(), |n, dim| n.checked_mul(*dim));
    if extent != Some(bytes) || buffer.len_bytes() != bytes || buffer.buf_ptr().is_null() {
        return Err(PyValueError::new_err(format!(
            "expected {bytes} bytes of media storage"
        )));
    }
    if buffer.suboffsets().is_some()
        || buffer.strides().iter().any(|&s| s <= 0)
        || !buffer.is_c_contiguous()
    {
        return Err(PyBufferError::new_err(
            "expected direct C-contiguous storage with positive strides",
        ));
    }
    Ok(buffer)
}
