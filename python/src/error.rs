//! Translate typed failures at the boundary, independently of diagnostic text.
use grafton_ndi::{Error, InputDefect};
use pyo3::{
    exceptions::{PyBufferError, PyException, PyValueError},
    prelude::*,
};
use std::time::Duration;

macro_rules! exceptions {
    ($($name:ident: $base:ident, $doc:literal;)+) => {
        $(pyo3::create_exception!(grafton_ndi, $name, $base, $doc);)+

        pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
            $(module.add(stringify!($name), module.py().get_type::<$name>())?;)+
            Ok(())
        }
    };
}

exceptions! {
    NdiError: PyException, "An NDI operation failed.";
    RuntimeLoadError: NdiError, "No usable NDI library was found.";
    RuntimeConflictError: NdiError, "The process has already selected another runtime.";
    UnsupportedCpuError: NdiError, "The selected runtime cannot start on this CPU.";
    InitializationError: NdiError, "NDI initialization failed.";
    CapabilityError: NdiError, "The runtime or this build lacks a required capability.";
    ResourceLimitError: NdiError, "A native operation exceeded its resource budget.";
    ConnectionLostError: NdiError, "A receiver reported connection loss.";
    MalformedMediaError: NdiError, "Native media did not pass validation.";
    UnsupportedLayoutError: PyBufferError, "The requested view cannot represent this media layout.";
    ClosedError: NdiError, "The handle was closed.";
    InvalidTimeoutError: PyValueError, "The wait is outside the supported finite range in seconds.";
}

pub fn translate(error: Error) -> PyErr {
    let message = error.to_string();
    match error {
        Error::RuntimeLoadFailed(_) => RuntimeLoadError::new_err(format!(
            "{message}. Install an NDI 6 runtime and set NDI_RUNTIME_DIR_V6 to its absolute directory, or pass library_path to Runtime."
        )),
        Error::RuntimeConflict(_) => RuntimeConflictError::new_err(message),
        Error::UnsupportedCpu => UnsupportedCpuError::new_err(message),
        Error::InitializationFailed(_) => InitializationError::new_err(message),
        Error::UnsupportedCapability { .. } => CapabilityError::new_err(message),
        Error::ResourceLimit { .. } | Error::AllocationFailed(_) => ResourceLimitError::new_err(message),
        Error::InvalidInput(InputDefect::TimeoutTooLong { .. } | InputDefect::TimeoutInstantOverflow { .. }) => InvalidTimeoutError::new_err(message),
        Error::ConnectionLost | Error::NotConnected => ConnectionLostError::new_err(message),
        Error::InvalidFrame(_) | Error::InvalidUtf8(_) => MalformedMediaError::new_err(message),
        Error::InvalidInput(_) | Error::InvalidCString(_) => PyValueError::new_err(message),
        _ => NdiError::new_err(message),
    }
}

/// Only an explicit zero is a poll, even below Duration's resolution.
pub fn seconds(value: f64) -> PyResult<Duration> {
    if !(0.0..=grafton_ndi::MAX_TIMEOUT.as_secs_f64()).contains(&value) {
        return Err(InvalidTimeoutError::new_err(format!(
            "timeout must be finite and between 0 and {} seconds",
            grafton_ndi::MAX_TIMEOUT.as_secs_f64()
        )));
    }
    let duration = Duration::from_secs_f64(value);
    Ok(if value > 0.0 {
        duration.max(Duration::from_nanos(1))
    } else {
        duration
    })
}

/// A rejected caller buffer is an input error, distinct from malformed captured media.
pub fn invalid_input(error: Error) -> PyErr {
    PyValueError::new_err(error.to_string())
}
