//! Python owns Rust values. Only live constructors initialize the NDI runtime.
#![deny(unsafe_op_in_unsafe_fn, clippy::undocumented_unsafe_blocks)]

use pyo3::prelude::*;

mod discovery;
mod error;
mod handle;
mod runtime;

#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    module.add("__rust_version__", grafton_ndi::CRATE_VERSION)?;
    error::register(module)?;
    module.add_class::<runtime::Runtime>()?;
    module.add_class::<discovery::Source>()?;
    module.add_class::<discovery::Finder>()?;
    module.add_function(wrap_pyfunction!(discovery::find_sources, module)?)?;
    Ok(())
}
