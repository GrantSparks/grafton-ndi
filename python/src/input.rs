//! Keep Python's boolean and sentinel conventions out of the SDK value types.
use crate::error::{invalid_input, InvalidTimeoutError};
use grafton_ndi as ndi;
use pyo3::{
    exceptions::{PyAttributeError, PyOverflowError, PyTypeError, PyValueError},
    prelude::*,
    types::PyBool,
};
use std::time::Duration;

fn reject_flag(value: &Bound<'_, PyAny>) -> PyResult<()> {
    if value.is_instance_of::<PyBool>() {
        return Err(PyTypeError::new_err("expected a number, got bool"));
    }
    Ok(())
}

pub fn number<'a, 'py, T: FromPyObject<'a, 'py>>(value: &'a Bound<'py, PyAny>) -> PyResult<T> {
    reject_flag(value)?;
    value.extract().map_err(Into::into)
}

pub fn explicit_timecode(value: &Bound<'_, PyAny>) -> PyResult<Option<ndi::Timecode>> {
    let timecode = number::<Option<i64>>(value)?.map(ndi::Timecode::from_ticks);
    if timecode == Some(ndi::Timecode::SYNTHESIZE) {
        return Err(PyValueError::new_err(
            "reserved timecode. Use None to request synthesis",
        ));
    }
    Ok(timecode)
}

pub fn frame_rate(value: &Bound<'_, PyAny>) -> PyResult<Option<ndi::FrameRate>> {
    if value.is_none() {
        return Ok(None);
    }
    reject_flag(value)?;
    let part = |key: &str| {
        let attr = value.getattr(key).map_err(|error| {
            if error.is_instance_of::<PyAttributeError>(value.py()) {
                PyTypeError::new_err("frame_rate must be a Fraction or integer")
            } else {
                error
            }
        })?;
        number::<u32>(&attr)
    };
    ndi::FrameRate::new(part("numerator")?, part("denominator")?)
        .map(Some)
        .map_err(invalid_input)
}

fn invalid_timeout() -> PyErr {
    InvalidTimeoutError::new_err(format!(
        "timeout must be finite and between 0 and {} seconds",
        ndi::MAX_TIMEOUT.as_secs_f64()
    ))
}

pub fn extract_seconds(value: &Bound<'_, PyAny>) -> PyResult<f64> {
    number(value).map_err(|error| {
        if error.is_instance_of::<PyOverflowError>(value.py()) {
            invalid_timeout()
        } else {
            error
        }
    })
}

/// Only an explicit zero is a poll, even below Duration's resolution.
pub fn seconds(value: f64) -> PyResult<Duration> {
    if !(0.0..=ndi::MAX_TIMEOUT.as_secs_f64()).contains(&value) {
        return Err(invalid_timeout());
    }
    let duration = Duration::from_secs_f64(value);
    Ok(if value > 0.0 {
        duration.max(Duration::from_nanos(1))
    } else {
        duration
    })
}
