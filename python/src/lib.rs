//! Python owns Rust values. Only live constructors initialize the NDI runtime.
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

use pyo3::prelude::*;

mod asynchronous;
mod buffer;
mod discovery;
mod error;
mod formats;
mod handle;
mod input;
mod media;
mod receiver;
mod runtime;
mod sender;

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add("__rust_version__", grafton_ndi::CRATE_VERSION)?;
    error::register(module)?;
    asynchronous::register(module)?;
    formats::register(module)?;
    receiver::register(module)?;
    module.add_class::<sender::Sender>()?;
    module.add_class::<media::VideoFrame>()?;
    module.add_class::<media::VideoPlane>()?;
    module.add_class::<media::AudioFrame>()?;
    module.add_class::<media::MetadataFrame>()?;
    module.add_class::<runtime::Runtime>()?;
    module.add_class::<discovery::Source>()?;
    module.add_class::<discovery::Finder>()?;
    module.add_function(wrap_pyfunction!(discovery::find_sources, module)?)?;
    Ok(())
}
