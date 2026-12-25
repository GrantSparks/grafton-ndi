from collections.abc import Sequence
from fractions import Fraction
from os import PathLike
from pathlib import Path
from types import TracebackType
from typing import ClassVar, Literal, Self, TypeAlias, final

import numpy as np
from numpy.typing import NDArray
from typing_extensions import Buffer

__version__: str
__rust_version__: str

class NdiError(Exception): ...
class RuntimeLoadError(NdiError): ...
class RuntimeConflictError(NdiError): ...
class UnsupportedCpuError(NdiError): ...
class InitializationError(NdiError): ...
class CapabilityError(NdiError): ...
class ResourceLimitError(NdiError): ...
class ClosedError(NdiError): ...
class InvalidTimeoutError(ValueError): ...

class _Handle:
    def close(self) -> None: ...
    @property
    def closed(self) -> bool: ...
    def __enter__(self) -> Self: ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
        /,
    ) -> None: ...

@final
class Runtime(_Handle):
    def __init__(
        self,
        *,
        library_path: str | PathLike[str] | None = None,
        edition: Literal["standard", "advanced"] | None = None,
    ) -> None: ...
    @property
    def version(self) -> str | None: ...
    @property
    def raw_version(self) -> str: ...
    @property
    def edition(self) -> str: ...
    @property
    def library_path(self) -> Path | None: ...
    @property
    def capabilities(self) -> dict[str, bool]: ...
    def require_feature(self, name: str) -> None: ...

@final
class Source:
    def __init__(self, name: str, address: str | None = None) -> None: ...
    @property
    def name(self) -> str: ...
    @property
    def address(self) -> str | None: ...
    @property
    def port(self) -> int | None: ...

@final
class Finder(_Handle):
    def __init__(
        self,
        *,
        show_local_sources: bool = True,
        groups: Sequence[str] | None = None,
        extra_ips: Sequence[str] | None = None,
        runtime: Runtime | None = None,
    ) -> None: ...
    def current_sources(self) -> list[Source]: ...
    def find_sources(self, timeout: float = 2.0) -> list[Source]: ...
    def find_source_by_name(self, name: str, timeout: float = 2.0) -> Source | None: ...

def find_sources(
    timeout: float = 2.0,
    *,
    show_local_sources: bool = True,
    groups: Sequence[str] | None = None,
    extra_ips: Sequence[str] | None = None,
    runtime: Runtime | None = None,
) -> list[Source]: ...

class ConnectionLostError(NdiError): ...
class MalformedMediaError(NdiError): ...
class UnsupportedLayoutError(BufferError): ...

@final
class PixelFormat:
    BGRA: ClassVar[PixelFormat]
    BGRX: ClassVar[PixelFormat]
    I420: ClassVar[PixelFormat]
    NA48: ClassVar[PixelFormat]
    NA4G: ClassVar[PixelFormat]
    NB48: ClassVar[PixelFormat]
    NB4G: ClassVar[PixelFormat]
    NV12: ClassVar[PixelFormat]
    P216: ClassVar[PixelFormat]
    PA16: ClassVar[PixelFormat]
    RGBA: ClassVar[PixelFormat]
    RGBX: ClassVar[PixelFormat]
    UYVA: ClassVar[PixelFormat]
    UYVY: ClassVar[PixelFormat]
    YV12: ClassVar[PixelFormat]
    @property
    def has_alpha(self) -> bool: ...
    @property
    def sample_bits(self) -> int: ...
    @property
    def plane_count(self) -> int: ...

@final
class PlanePacking:
    ALPHA: ClassVar[PlanePacking]
    BGRA: ClassVar[PlanePacking]
    BGRX: ClassVar[PlanePacking]
    CB: ClassVar[PlanePacking]
    CB_CR: ClassVar[PlanePacking]
    CR: ClassVar[PlanePacking]
    LUMA: ClassVar[PlanePacking]
    RGBA: ClassVar[PlanePacking]
    RGBX: ClassVar[PlanePacking]
    UYVY: ClassVar[PlanePacking]

@final
class ScanType:
    FIELD0: ClassVar[ScanType]
    FIELD1: ClassVar[ScanType]
    INTERLACED: ClassVar[ScanType]
    PROGRESSIVE: ClassVar[ScanType]

@final
class ColorFormat:
    BEST: ClassVar[ColorFormat]
    BEST444: ClassVar[ColorFormat]
    BGRX_BGRA: ClassVar[ColorFormat]
    FASTEST: ClassVar[ColorFormat]
    RGBX_RGBA: ClassVar[ColorFormat]
    UYVY_BGRA: ClassVar[ColorFormat]
    UYVY_RGBA: ClassVar[ColorFormat]

@final
class Bandwidth:
    AUDIO_ONLY: ClassVar[Bandwidth]
    HIGHEST: ClassVar[Bandwidth]
    LOWEST: ClassVar[Bandwidth]
    METADATA_ONLY: ClassVar[Bandwidth]
    VIDEO_ONLY_HIGHEST: ClassVar[Bandwidth]
    VIDEO_ONLY_LOWEST: ClassVar[Bandwidth]

@final
class MetadataStatus:
    ABSENT: ClassVar[MetadataStatus]
    NOT_UTF8: ClassVar[MetadataStatus]
    TEXT: ClassVar[MetadataStatus]
    UNTERMINATED: ClassVar[MetadataStatus]

class _TimedFrame(Buffer):
    @property
    def timecode(self) -> int | None: ...
    @property
    def timestamp(self) -> int | None: ...
    @property
    def metadata(self) -> str | None: ...
    @property
    def metadata_status(self) -> MetadataStatus: ...

@final
class VideoPlane(Buffer):
    @property
    def packing(self) -> PlanePacking: ...
    @property
    def sample_bits(self) -> int: ...
    @property
    def groups_per_row(self) -> int: ...
    @property
    def active_row_bytes(self) -> int: ...
    @property
    def row_stride_bytes(self) -> int: ...
    @property
    def row_count(self) -> int: ...
    def to_numpy(
        self, *, copy: bool = False
    ) -> NDArray[np.uint8] | NDArray[np.uint16]: ...

@final
class VideoFrame(_TimedFrame):
    @staticmethod
    def from_buffer(
        data: Buffer,
        *,
        width: int,
        height: int,
        pixel_format: PixelFormat,
        frame_rate: Fraction | int | None = None,
        line_stride_bytes: int | None = None,
        scan: ScanType | None = None,
        picture_aspect_ratio: float = 0.0,
        timecode: int | None = None,
        metadata: str | None = None,
    ) -> VideoFrame: ...
    @property
    def width(self) -> int: ...
    @property
    def height(self) -> int: ...
    @property
    def pixel_format(self) -> PixelFormat: ...
    @property
    def frame_rate(self) -> Fraction: ...
    @property
    def scan(self) -> ScanType: ...
    @property
    def picture_aspect_ratio(self) -> float: ...
    @property
    def line_stride_bytes(self) -> int: ...
    @property
    def planes(self) -> list[VideoPlane]: ...
    def to_numpy(self, *, copy: bool = False) -> NDArray[np.uint8]: ...

@final
class AudioFrame(_TimedFrame):
    @staticmethod
    def from_buffer(
        data: Buffer,
        *,
        sample_rate: int,
        channels: int,
        samples_per_channel: int,
        channel_stride_bytes: int | None = None,
        timecode: int | None = None,
        metadata: str | None = None,
    ) -> AudioFrame: ...
    @property
    def sample_rate(self) -> int: ...
    @property
    def channels(self) -> int: ...
    @property
    def samples_per_channel(self) -> int: ...
    @property
    def channel_stride_bytes(self) -> int: ...
    def channel(self, index: int) -> memoryview: ...
    def to_numpy(
        self, *, copy: bool = False, interleaved: bool = False
    ) -> NDArray[np.float32]: ...

@final
class MetadataFrame:
    def __init__(self, text: str, *, timecode: int | None = None) -> None: ...
    @property
    def text(self) -> str: ...
    @property
    def timecode(self) -> int | None: ...

@final
class StatusChanged:
    @property
    def connections(self) -> int: ...

@final
class SourceChanged: ...

@final
class UnknownEvent:
    @property
    def code(self) -> int: ...

@final
class SourceNameChange:
    @property
    def name(self) -> str | None: ...

@final
class ConnectionStats:
    @property
    def connections(self) -> int: ...
    @property
    def video_frames_received(self) -> int: ...
    @property
    def audio_frames_received(self) -> int: ...
    @property
    def metadata_frames_received(self) -> int: ...
    @property
    def video_frames_dropped(self) -> int: ...
    @property
    def audio_frames_dropped(self) -> int: ...
    @property
    def metadata_frames_dropped(self) -> int: ...
    @property
    def video_frames_queued(self) -> int: ...
    @property
    def audio_frames_queued(self) -> int: ...
    @property
    def metadata_frames_queued(self) -> int: ...

_Event: TypeAlias = StatusChanged | SourceChanged | UnknownEvent
_Item: TypeAlias = VideoFrame | AudioFrame | MetadataFrame | _Event

@final
class Receiver(_Handle):
    def __init__(
        self,
        source: Source | None = None,
        *,
        color_format: ColorFormat | None = None,
        bandwidth: Bandwidth | None = None,
        allow_video_fields: bool = True,
        name: str | None = None,
        runtime: Runtime | None = None,
    ) -> None: ...
    def capture_video(self, timeout: float = 1.0) -> VideoFrame | None: ...
    def capture_audio(self, timeout: float = 1.0) -> AudioFrame | None: ...
    def capture_metadata(self, timeout: float = 1.0) -> MetadataFrame | None: ...
    def capture_any(self, timeout: float = 1.0) -> _Item | None: ...
    def next_event(self, timeout: float = 0.0) -> _Event | None: ...
    def wait_for_source_name_change(
        self, timeout: float = 0.0
    ) -> SourceNameChange | None: ...
    def connection_target(self) -> Source | None: ...
    def connection_stats(self) -> ConnectionStats: ...
    def connect_to(self, source: Source) -> None: ...
    def disconnect(self) -> None: ...
    def reconnect(self) -> None: ...

@final
class Sender(_Handle):
    def __init__(
        self,
        name: str,
        *,
        clock_video: bool = True,
        clock_audio: bool = True,
        groups: Sequence[str] | None = None,
        runtime: Runtime | None = None,
    ) -> None: ...
    @property
    def source(self) -> Source: ...
    def connection_count(self) -> int: ...
    def wait_for_connection(self, timeout: float = 1.0) -> int | None: ...
    def send_video(self, frame: VideoFrame) -> None: ...
    def send_audio(self, frame: AudioFrame) -> None: ...
    def send_metadata(self, frame: MetadataFrame) -> None: ...
