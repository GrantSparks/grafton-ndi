# grafton-ndi for Python

Discover NDI sources, capture media and publish streams with the Rust
[grafton-ndi](https://github.com/GrantSparks/grafton-ndi) library.

## Changes in Python 0.2.0

The Python package is versioned independently of the Rust library.
When migrating from 0.1.0, keep every open async handle on its original
event loop. Replace an empty receiver target with `None` at construction
or an explicit `disconnect()` on a live receiver. Synchronous waits now
let main-thread signal handlers run between bounded attempts.
Use `None` for synthesized timecodes and replace any flags in numeric
arguments with actual counts, rates, ticks or seconds. Out-of-range waits
consistently raise `InvalidTimeoutError`, including extremely large integers.
`Source` and media option constants now support copying and trusted pickle
round trips. Option constants expose their stable symbolic `name`.

## Install

Python 0.2.0 embeds grafton-ndi 3.2.0. Use the `cp311-abi3` wheel for
standard, GIL-enabled CPython 3.11 through 3.15 on Linux x86-64 (glibc
2.17 or later), Windows x64 or macOS 11+ arm64. PyPy, free-threaded CPython
and other architectures are outside this support policy.

The Linux base wheel carries both `manylinux2014` and `manylinux_2_17`
tags. It needs neither NumPy nor the NDI runtime for offline work. The
optional NumPy extra requires a separate compatible wheel. NumPy 2.2.6
works with CPython 3.11 on glibc 2.17. On CPython 3.15 the tested NumPy
2.5.5 wheel requires glibc 2.27 or later. Use a newer userspace for
arrays when your interpreter has no compatible NumPy binary.

### Versioned downloads and previews

Look for a `python-vX.Y.Z` entry in
[GitHub Releases](https://github.com/GrantSparks/grafton-ndi/releases).
Until a version appears there, it is a preview. For a published version,
use the matching filename and SHA-256 from its `manifest.json`. Replace
`X.Y.Z`, `FILENAME` and `SHA256` below. The first command installs the base
package. Use the second for NumPy support.

```sh
python -m pip install --only-binary=:all: --no-index "grafton-ndi @ https://github.com/GrantSparks/grafton-ndi/releases/download/python-vX.Y.Z/FILENAME#sha256=SHA256"
python -m pip install --only-binary=:all: "grafton-ndi[numpy] @ https://github.com/GrantSparks/grafton-ndi/releases/download/python-vX.Y.Z/FILENAME#sha256=SHA256"
```

For a preview, download and unzip the matching
`grafton-ndi-python-OS-ARCH-ATTEMPT` artifact from a successful optimized
[CI run](https://github.com/GrantSparks/grafton-ndi/actions/workflows/rust.yml).
Verify the wheel's SHA-256 against the installed-wheel step. Preview
artifacts expire after 14 days. There is no PyPI upload.

```sh
python -m pip install --no-index --only-binary=:all: /path/to/grafton_ndi-0.2.0-cp311-abi3-PLATFORM.whl
```

Substitute the actual wheel path. For arrays, append `[numpy]` to the
quoted wheel path and omit `--no-index` so pip can resolve NumPy binaries.
A source checkout can build a local wheel with
`python -m pip install 'maturin>=1.14,<2'` and `maturin build --release --locked`
from the `python/` directory. To target glibc 2.17 use the
[optimized build instructions](https://github.com/GrantSparks/grafton-ndi/blob/main/ci/README.md#python-wheels).
The Rust binding is a separate Cargo workspace.
The wheel contains the extension, typed Python interface and package metadata.
It does not include NDI libraries or SDK headers.

## Select a runtime

Import, source construction and local frame operations work offline. Before
the first live operation, install an [NDI 6 runtime](https://ndi.video/for-developers/ndi-sdk/).
The runtime and its dependencies have their own system requirements.
Linux loopback checks use Standard 6.4.0.2 with the host's Avahi client and
common libraries (`libavahi-client.so.3` and `libavahi-common.so.3`).
The wheel's glibc floor covers the extension only.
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

### Pass configuration to workers

You can put a `Source` and option constants in a dataclass or send them
through a trusted local multiprocessing queue. Each worker opens and closes
its own handles. For example, pass a discovered source and
`ndi.ColorFormat.BEST` to this top-level function in a spawned worker.

```python
def read_width(source: ndi.Source, color: ndi.ColorFormat) -> int | None:
    with ndi.Receiver(source, color_format=color) as receiver:
        frame = receiver.capture_video(1)
        return None if frame is None else frame.width
```

Source reconstruction uses the exact name and optional address, preserving
the difference between `None` and `""`. Retrieve a constant by its public
name with `getattr(ndi.ColorFormat, color.name)`. This also works for
`Bandwidth`, `PixelFormat`, `PlanePacking`, `ScanType` and `MetadataStatus`.
Never unpickle untrusted data. Runtime handles, async objects, video and
audio frames and buffer views stay local to their owning process.

### Waits and handle lifetime

Waits take finite seconds from 0 through 4,294,967.294. Negative, nonfinite or
overflowing durations raise `InvalidTimeoutError`. A boolean raises `TypeError`.
Zero makes one nonblocking attempt and may miss a
busy snapshot lock. Lock contention consumes the budget. Native work and
copying may finish later. A snapshot or accumulated result exceeding the
[Rust discovery limits](https://github.com/GrantSparks/grafton-ndi/blob/main/docs/usage.md#discover-sources)
raises `ResourceLimitError`.

Live constructors accept an optional `runtime=`. Each child keeps NDI running
independently. Use `with` or repeated-safe `close()` for deterministic release.
Synchronous calls release the GIL for native work. Close rejects new calls
with `ClosedError` and lets admitted calls finish before freeing the handle.

On the main thread, discovery, capture, event, source-name and sender
connection waits check Python signals between attempts. Each interruptible
SDK wait requests at most 100 ms. A handler that raises (including Ctrl+C
with the default handler) stops further attempts and propagates its exception.
A returning handler shares the remaining deadline. A native call or copy
already in progress may finish and consume a frame. Async task cancellation
has separate [delivery rules](#async-discovery-and-capture).

## Capture media

The [receive example](https://github.com/GrantSparks/grafton-ndi/blob/main/python/examples/receive.py)
keeps a frame after its receiver closes and also shows a mixed reader.

```python
import grafton_ndi as ndi


def snapshot(source: ndi.Source) -> memoryview | None:
    with ndi.Receiver(source, color_format=ndi.ColorFormat.BGRX_BGRA) as rx:
        frame = rx.capture_video(timeout=1.0)
    if frame is None:
        return None
    print(frame.pixel_format, frame.frame_rate, frame.scan, frame.picture_aspect_ratio)
    return memoryview(frame)
```

`Receiver` and `AsyncReceiver` start disconnected when the source is omitted
or `None`. Supplying a descriptor with both name and address empty raises
`ValueError` on open or `connect_to`, leaving any current target intact.
An empty name with a nonempty address is valid. The Rust API continues to
accept an empty descriptor as a disconnect request.

`Receiver` defaults to
`ColorFormat.BGRX_BGRA`, `Bandwidth.HIGHEST` and `allow_video_fields=True`.
The actual pixel format and scan mode belong to each delivered frame.
`capture_video`, `capture_audio` and `capture_metadata` select one medium.
`capture_any` requests all three and receiver events in the same native wait.
All four use seconds, default to one second and return `None` on timeout.

```python
def inspect(rx: ndi.Receiver) -> None:
    item = rx.capture_any(timeout=0.25)
    if isinstance(item, ndi.AudioFrame):
        print(item.sample_rate, item.channels, item.samples_per_channel)
    elif isinstance(item, ndi.MetadataFrame):
        print(item.timecode, item.text)
    elif isinstance(item, ndi.SourceChanged):
        change = rx.wait_for_source_name_change(timeout=0)
        if change is not None:
            print(change.name)
    elif isinstance(item, ndi.StatusChanged):
        print(item.connections)
    elif isinstance(item, ndi.UnknownEvent):
        print(item.code)
    elif isinstance(item, ndi.VideoFrame):
        print(item.pixel_format, item.timestamp)
```

Typed reads retain event notifications. `next_event(timeout=0)` and
`capture_any` compete for those coalesced notifications. Several changes can
produce one event, and another reader can consume it. Check
`rx.connection_stats()` for current connection count, totals, drops and queue
depths. A timeout or a missing event cannot establish disconnection.
`wait_for_source_name_change` returns `None` on timeout and a change whose
`name` is `None` on observed disconnection. `connection_target()` tracks the
requested source across `connect_to(source)`, `disconnect()` and `reconnect()`.
The current peer may have a different name. A native connection-loss error
raises `ConnectionLostError`. Invalid incoming media raises `MalformedMediaError`.

`timecode` and `timestamp` are signed 100 ns ticks. `None` represents a
synthesized timecode request or an undefined timestamp. The source determines
the timestamp origin. Compare only timestamps with a known common origin.
For video, audio and standalone metadata, omit `timecode` or pass `None`
for synthesis. Explicit ticks range from `-2**63` to `2**63 - 2`. The
SDK reserves `2**63 - 1`, which raises `ValueError` when supplied explicitly.
Integers outside the signed 64-bit range raise `OverflowError`.

`frame_rate` accepts an integer or `fractions.Fraction` and reads back as
a `Fraction`. Numeric media parameters and channel indices reject Python
booleans with `TypeError`. Boolean options such as `allow_video_fields` keep
their usual meaning.

Standalone metadata is strict UTF-8 text with a timecode. Invalid standalone
text fails capture. Missing or unreadable attached metadata leaves pixels and
samples usable. Check `metadata_status` before forwarding.

| `MetadataStatus` | `metadata` | Meaning |
| --- | --- | --- |
| `ABSENT` | `None` | No text was supplied |
| `TEXT` | `str` | Valid UTF-8, including the empty string |
| `NOT_UTF8` | `None` | Invalid byte sequence |
| `UNTERMINATED` | `None` | No terminator within 4 MiB |

## Read-only buffers and NumPy

Owned capture copies the active rows or channels once into packed Rust storage,
then releases the SDK frame. Each [buffer](https://docs.python.org/3/c-api/buffer.html)
keeps that allocation alive across later calls, receiver close and deletion
of the original frame. Multiple views may coexist. Even a small slice can
retain the entire frame. Release views promptly in long-running consumers.

| Object | `memoryview` layout |
| --- | --- |
| BGRA, BGRX, RGBA or RGBX `VideoFrame` | Height × width × 4 unsigned bytes, strides `(line_stride_bytes, 4, 1)` |
| `VideoPlane` | Rows × groups, plus a final component axis for multi-sample groups. Native unsigned 8- or 16-bit samples |
| `AudioFrame` | Channels × samples per channel, native float32, strides `(channel_stride_bytes, 4)` |
| `audio.channel(index)` | One zero-based channel, read-only native float32 |

The X in BGRX or RGBX is unused. Only formats with `pixel_format.has_alpha`
define alpha. For grouped or planar video, `memoryview(frame)` and
`frame.to_numpy()` raise `UnsupportedLayoutError`. Inspect `frame.planes` in
storage order. Each plane reports `packing`, `sample_bits`, `groups_per_row`,
`row_count`, `active_row_bytes` and `row_stride_bytes`. For example, a UYVY
group is Cb, Y0, Cr, Y1 for two pixels. I420 stores Y, Cb, Cr and YV12
reverses the last two. A view describes storage without color conversion.

Install `numpy>=2` separately or use the wheel's `numpy` extra. NumPy is
imported only when requested. `to_numpy(copy=False)` uses
[NumPy's no-copy contract](https://numpy.org/doc/stable/reference/generated/numpy.asarray.html)
on the read-only buffer. As with [frombuffer](https://numpy.org/doc/stable/reference/generated/numpy.frombuffer.html),
the array keeps its owner alive through its base. An unsupported view fails
instead of silently allocating a converted array. `copy=True` makes an
independent writable copy. A view of one plane follows the same rules.

```python
def edit(audio: ndi.AudioFrame) -> None:
    planar = audio.to_numpy(copy=False)
    assert planar.shape == (audio.channels, audio.samples_per_channel)
    interleaved = audio.to_numpy(copy=True, interleaved=True)
    interleaved *= 0.5
```

## Send media

The [send example](https://github.com/GrantSparks/grafton-ndi/blob/main/python/examples/send.py)
builds a frame once and reuses it. A sender accepts captured frames directly.

```python
from array import array
from fractions import Fraction

import grafton_ndi as ndi

video = ndi.VideoFrame.from_buffer(
    bytes([80, 80, 80, 255]) * 640 * 360,
    width=640,
    height=360,
    pixel_format=ndi.PixelFormat.BGRA,
    frame_rate=Fraction(30000, 1001),
)
audio = ndi.AudioFrame.from_buffer(
    array("f", [0.25] * 960 + [-0.25] * 960),
    sample_rate=48000,
    channels=2,
    samples_per_channel=960,
)
with ndi.Sender("Example", clock_video=True, clock_audio=False) as tx:
    print(tx.source.name)
    if tx.wait_for_connection(timeout=5) is not None:
        tx.send_video(video)
        tx.send_audio(audio)
        tx.send_metadata(ndi.MetadataFrame("<example/>"))
```

- Supply a C-contiguous, positive-stride buffer. A video input is a flat
  sequence of unsigned bytes in SDK plane order, including full padded rows
  when `line_stride_bytes` is specified. Use native byte order for word
  samples. Four-slot packed RGB also accepts tightly packed H×W×4 `uint8`.
  Width must be positive and even. The default rate is 60 fps, scan is
  progressive and an aspect ratio of zero requests square pixels.
- Use aligned native float32 audio, either channels × samples or flat. Only a
  flat input can include `channel_stride_bytes` gaps. Include samples through
  the final active sample with no padding after the last channel.
- `from_buffer` checks the exact extent, shape, format and strides. Invalid
  layouts raise `BufferError` or `ValueError`. Integer range errors raise
  `OverflowError`. Explicitly pack reversed, strided or converted data first.
  Each call snapshots external storage under the GIL. Padded inputs need a
  further packing step. Keep other native writers idle during the snapshot.
  Afterwards the input can be changed or released.
- Supply optional `timecode` and attached `metadata` as keyword arguments.
  Embedded NULs and text exceeding 4 MiB including the terminator are
  rejected. The sender rejects captured frames with unreadable attached text.
  The caller supplies any required XML syntax.

Both sender clocks default to enabled. Clocked sends can block to pace output.
Disable clocks when the application already sets the cadence. The synchronous
methods reuse the frame's immutable Rust allocation, including any initialized
SDK tail space hidden from Python. Concurrent video submissions serialize in
Rust. Audio and metadata can proceed independently. Calls admitted before
`close()` may finish. Subsequent use raises `ClosedError`. Returning from a send
means local submission only. Even a positive `connection_count()` cannot
confirm delivery to a particular receiver.

## Async discovery and capture

Use an existing asyncio event loop with `async with` or `await handle.open()`
and `await handle.aclose()`. Opening constructs the native handle off the
event loop. You can construct the plan outside a loop. Opening binds it
to the running loop. Using it on a different loop, including for repeated
`open()`, iteration, control, diagnostics or `aclose()`, raises `RuntimeError`
before submitting work or changing state. Close it on the original loop
before that loop stops. A watch stays bound to its finder's loop even
after the finder closes. The
[async example](https://github.com/GrantSparks/grafton-ndi/blob/main/python/examples/async_receive.py)
combines an outer task deadline with an individual capture budget.

```python
import asyncio
import grafton_ndi as ndi


async def snapshot(source: ndi.Source) -> ndi.VideoFrame | None:
    async with ndi.AsyncReceiver(source) as rx:
        async with asyncio.timeout(2.0):
            return await rx.capture_video(timeout=1.5)
```

The async finder has `current_sources`, `find_sources` and
`find_source_by_name` with the synchronous discovery semantics. Each call to
`watch()` creates an independent cursor. Keep one cursor per consumer and
await its operations one at a time. A cancelled or failed operation leaves
the cursor unchanged. A watch keeps its finder alive after the finder closes.

```python
async def follow() -> None:
    async with ndi.AsyncFinder() as finder, finder.watch() as changes:
        print(await changes.current_sources())
        while await changes.wait_for_change(timeout=10):
            print(await changes.current_sources())
```

`AsyncReceiver` uses the same owned frames, typed events and errors as
`Receiver`. Await the corresponding capture, control and diagnostic methods.
`async for item in rx` starts one `capture_any` per pull, using a one-second
timeout. `rx.items(timeout=0.25)` adjusts that interval. Both yield `None`
when the wait expires and finish on close. Breaking out leaves the receiver
available for another operation. There is no background reader or Python
frame queue. Slow consumers can still encounter native buffering and drops.

- Waits start on first poll and take finite seconds, including time queued
  for a blocking worker. A normal capture timeout returns `None`.
  `wait_for_change` returns `False` on timeout. An external task cancellation
  propagates `asyncio.CancelledError`.
- Cancelling an await drops its Rust future. A worker that sees cancellation
  before starting skips the operation. An in-progress attempt may consume a
  frame or event and finish a copy. SDK wait requests are sliced to at most
  100 ms. Native latency, scheduling, copying and destruction can take longer.
- `aclose()` interrupts pending waits with `ClosedError` and prevents new
  operations on that object. It can return before the last native attempt
  finishes. An already started connection request can take effect even after
  cancellation or close. The worker retains its native handle until safe
  release. Async capture is independent of sender clocking and queued sends.
- The extension uses a shared Tokio runtime with its default blocking pool.
  Applications with a thread budget can set `GRAFTON_NDI_ASYNC_WORKERS` to
  a positive integer up to 65535 before import. Leave room for concurrent
  native calls and result delivery.

## License

The wrapper uses Apache-2.0 and generated declarations carry their MIT notice.
The wheel includes both notices. Obtain the NDI runtime separately under its
vendor terms. This community project is unaffiliated with NewTek or Vizrt.
