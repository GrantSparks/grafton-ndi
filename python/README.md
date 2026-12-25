# grafton-ndi for Python

Discover NDI sources, capture media and publish streams with the Rust
[grafton-ndi](https://github.com/GrantSparks/grafton-ndi) library.

## Install

Use a binary wheel for standard, GIL-enabled CPython 3.11 through 3.15.
The initial targets are Linux x86-64 with glibc, Windows x64 and macOS arm64.
Check the platform tag on the wheel for its OS or glibc floor. PyPy, free-threaded
CPython and other architectures are outside this support policy.

```sh
python -m pip install --only-binary=:all: /path/to/grafton_ndi-0.1.0-cp311-abi3-PLATFORM.whl
```

Substitute the actual wheel path. A source checkout can build a wheel with
`python -m pip install 'maturin>=1.14,<2'` and `maturin build --release --locked`
from the `python/` directory. The Rust binding is a separate Cargo workspace.
The wheel contains the extension, typed Python interface and package metadata.
It does not include NDI libraries or SDK headers.

## Select a runtime

Import, source construction and local frame operations work offline. Before
the first live operation, install an [NDI 6 runtime](https://ndi.video/for-developers/ndi-sdk/).
The Rust loader checks the executable's directory, an absolute
`NDI_RUNTIME_DIR_V6`, then platform loader locations. `NDI_SDK_DIR` selects
build inputs for other Rust configurations and has no role in wheel runtime
selection. See the [loader policy](https://github.com/GrantSparks/grafton-ndi/blob/main/docs/setup.md#finding-the-runtime).

```python
import grafton_ndi as ndi

print(ndi.__version__, ndi.__rust_version__)
with ndi.Runtime() as runtime:
    print(runtime.library_path, runtime.edition, runtime.version, runtime.raw_version)
    print(runtime.capabilities)
    runtime.require_feature("planar 4:4:4 video")
```

To load one trusted file, pass an absolute `library_path` to `Runtime`. A
failed selection raises `RuntimeLoadError` with the attempted locations and
can be retried. An explicit path has no fallback. The first successful selection
pins that library for the process. A conflicting path or edition raises
`RuntimeConflictError`. Restart the process to change libraries. An Advanced
library can satisfy a Standard request. Check `edition` for the actual result.

`UnsupportedCpuError` identifies a runtime that cannot start on this CPU.
Other startup failures raise `InitializationError`. A `CapabilityError`
explains why a requested feature is unavailable in this build or runtime.
The capability map describes Rust and native support, independent of licensing,
hardware and the subset of operations exposed in Python.

## Discover sources

```python
import grafton_ndi as ndi

with ndi.Finder(show_local_sources=True) as finder:
    for source in finder.find_sources(timeout=2.0):
        print(source.name, source.address)
```

`ndi.find_sources(timeout=2.0)` opens a temporary finder. Use
`finder.current_sources()` for a serialized snapshot and
`finder.find_source_by_name("HOST (Camera)", timeout=1.0)` to stop at the
first exact case-sensitive match. Enumeration keeps distinct descriptors
over the whole window. An immutable `Source` retains its name and optional
opaque address after close. Identical names with different addresses are
distinct. Omit `groups` and `extra_ips` to inherit the runtime configuration.
An explicit list replaces that setting and must have at least one nonempty
element without commas or NULs.

Waits take finite seconds from 0 through 4,294,967.294. Invalid waits raise
`InvalidTimeoutError`. Zero makes one nonblocking attempt and may miss a
busy snapshot lock. Lock contention consumes the budget. Native work and
copying may finish later. A snapshot or accumulated result exceeding the
[Rust discovery limits](https://github.com/GrantSparks/grafton-ndi/blob/main/docs/usage.md#discover-sources)
raises `ResourceLimitError`.

Live constructors accept an optional `runtime=`. Each child keeps NDI running
independently. Use `with` or repeated-safe `close()` for deterministic release.
Synchronous calls release the GIL for native work. Close rejects new calls
with `ClosedError` and lets admitted calls finish before freeing the handle.
