"""Pull-based asyncio adapters over the Rust Tokio discovery and media APIs."""

from __future__ import annotations

import asyncio
from collections.abc import AsyncIterator, Callable, Sequence
from functools import partial
from threading import Lock
from types import TracebackType
from typing import Any, Generic, Never, Protocol, Self, TypeVar, final

from ._native import (
    AudioFrame,
    Bandwidth,
    ClosedError,
    ColorFormat,
    ConnectionStats,
    Finder,
    MetadataFrame,
    Receiver,
    Runtime,
    Source,
    SourceNameChange,
    VideoFrame,
    _Watch,
)
from ._types import ReceiverEvent, ReceiverItem


class _Closable(Protocol):
    def close(self) -> None: ...


_T = TypeVar("_T", bound=_Closable)
_R = TypeVar("_R")


class _Owner(Generic[_T]):
    """All operations on an open async owner belong to the same event loop."""

    def __init__(self, factory: Callable[[], _T] | None, handle: _T | None = None):
        self._factory = factory
        self._handle = handle
        self._closed = False
        # An unopened plan can be passed between threads. Serialize first
        # open against another opener or a close before handing off to a loop.
        self._lifecycle = Lock()
        self._loop = asyncio.get_running_loop() if handle is not None else None
        self._pending: set[asyncio.Future[Any]] = set()

    def __reduce__(self) -> Never:
        raise TypeError(
            "async handles are process-local. Pass a Source and options instead"
        )

    @property
    def closed(self) -> bool:
        """Whether aclose has withdrawn this handle from new operations."""
        return self._closed

    def _check_loop(self) -> None:
        if self._loop is not None and self._loop is not asyncio.get_running_loop():
            raise RuntimeError("NDI handle belongs to a different event loop")

    @property
    def _native(self) -> _T:
        # Check before the caller can submit to Tokio or asyncio.to_thread.
        handle = self._handle
        self._check_loop()
        if self._closed:
            raise ClosedError("NDI handle is closed")
        if handle is None:
            raise ClosedError(
                "open this handle with 'async with' or 'await handle.open()'"
            )
        return handle

    async def open(self) -> Self:
        """Bind to the running event loop and create the native handle off-loop."""
        with self._lifecycle:
            self._check_loop()
            if self._closed:
                raise ClosedError("NDI handle is closed")
            if self._handle is not None:
                return self
            factory, self._factory = self._factory, None
            if factory is None:
                raise RuntimeError("already opening this handle")
            self._loop = asyncio.get_running_loop()
        try:
            handle = await asyncio.to_thread(factory)
        except BaseException:
            self._closed = True
            self._loop = None
            raise
        if self._closed:
            await asyncio.to_thread(handle.close)
            raise ClosedError("NDI handle closed during initialization")
        self._handle = handle
        return self

    async def __aenter__(self) -> Self:
        return await self.open()

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        await self.aclose()

    async def aclose(self) -> None:
        """Stop outstanding waits and release this handle. Native attempts may finish."""
        with self._lifecycle:
            self._check_loop()
            if self._closed:
                return
            self._closed = True
            self._factory = None
            handle, self._handle = self._handle, None
            self._loop = None
        for pending in self._pending:
            pending.cancel()
        if handle is not None:
            await asyncio.to_thread(handle.close)

    async def _wait(self, operation: asyncio.Future[_R]) -> _R:
        # Track only active native waits. No producer task, buffering or polling.
        self._pending.add(operation)
        try:
            result = await operation
        except asyncio.CancelledError:
            task = asyncio.current_task()
            if not self._closed or (task is not None and task.cancelling()):
                raise
            raise ClosedError("NDI handle closed during operation") from None
        finally:
            self._pending.remove(operation)
            if not operation.done():
                operation.cancel()  # The coroutine itself was closed while suspended.
        if self._closed:
            raise ClosedError("NDI handle closed during operation")
        return result


@final
class AsyncSourceWatch(_Owner[_Watch]):
    """An independent single-consumer cursor created with AsyncFinder.watch()."""

    def __init__(self, cursor: _Watch):
        super().__init__(None, cursor)

    def _cursor(self) -> _Watch:
        cursor = self._native
        if self._pending:
            raise RuntimeError("use a separate watch for each concurrent consumer")
        return cursor

    async def current_sources(self) -> list[Source]:
        """Read the snapshot, advancing the cursor only after successful delivery."""
        self._handle, result = await self._wait(self._cursor().current_sources())
        return result

    async def wait_for_change(self, timeout: float = 2.0) -> bool:
        """Wait for a change, returning False if the timeout in seconds expires."""
        self._handle, changed = await self._wait(
            self._cursor().wait_for_change(timeout)
        )
        return changed


@final
class AsyncFinder(_Owner[Finder]):
    """Open with async with before making discovery requests or creating watches."""

    def __init__(
        self,
        *,
        show_local_sources: bool = True,
        groups: Sequence[str] | None = None,
        extra_ips: Sequence[str] | None = None,
        runtime: Runtime | None = None,
    ):
        super().__init__(
            partial(
                Finder,
                show_local_sources=show_local_sources,
                groups=groups,
                extra_ips=extra_ips,
                runtime=runtime,
            )
        )

    async def current_sources(self) -> list[Source]:
        """Return a current snapshot without advancing any watch."""
        return await self._wait(self._native._current_sources())

    async def find_sources(self, timeout: float = 2.0) -> list[Source]:
        """Collect distinct descriptors over the full window in seconds."""
        return await self._wait(self._native._find_sources(timeout))

    async def find_source_by_name(
        self, name: str, timeout: float = 2.0
    ) -> Source | None:
        """Stop at an exact name match or return None on timeout."""
        return await self._wait(self._native._find_source_by_name(name, timeout))

    def watch(self) -> AsyncSourceWatch:
        """Start an independent watch at this finder's current generation."""
        return AsyncSourceWatch(self._native._watch())


@final
class AsyncReceiver(_Owner[Receiver]):
    """Open with a named or addressed source, or use None to start disconnected."""

    def __init__(
        self,
        source: Source | None = None,
        *,
        color_format: ColorFormat | None = None,
        bandwidth: Bandwidth | None = None,
        allow_video_fields: bool = True,
        name: str | None = None,
        runtime: Runtime | None = None,
    ):
        super().__init__(
            partial(
                Receiver,
                source,
                color_format=color_format,
                bandwidth=bandwidth,
                allow_video_fields=allow_video_fields,
                name=name,
                runtime=runtime,
            )
        )

    async def capture_any(self, timeout: float = 1.0) -> ReceiverItem | None:
        """Wait once for media or an event. A timeout yields None."""
        return await self._wait(self._native._capture_any(timeout))

    async def capture_video(self, timeout: float = 1.0) -> VideoFrame | None:
        """Wait for a retained video frame."""
        return await self._wait(self._native._capture_video(timeout))

    async def capture_audio(self, timeout: float = 1.0) -> AudioFrame | None:
        """Wait for retained planar audio."""
        return await self._wait(self._native._capture_audio(timeout))

    async def capture_metadata(self, timeout: float = 1.0) -> MetadataFrame | None:
        """Wait for standalone metadata."""
        return await self._wait(self._native._capture_metadata(timeout))

    async def next_event(self, timeout: float = 0.0) -> ReceiverEvent | None:
        """Consume a receiver notification. Defaults to a single poll."""
        return await self._wait(self._native._next_event(timeout))

    async def wait_for_source_name_change(
        self, timeout: float = 0.0
    ) -> SourceNameChange | None:
        """Wait for a connected name or an observed disconnection."""
        return await self._wait(self._native._wait_for_source_name_change(timeout))

    async def connect_to(self, source: Source) -> None:
        """Connect by name or address. Use disconnect() to detach."""
        await self._wait(self._native._connect_to(source))

    async def disconnect(self) -> None:
        """Disconnect while remembering the last target."""
        await self._wait(self._native._disconnect())

    async def reconnect(self) -> None:
        """Ask the receiver to connect to its last target again."""
        await self._wait(self._native._reconnect())

    async def connection_stats(self) -> ConnectionStats:
        """Read the current native connection counters and queue depths."""
        return await asyncio.to_thread(self._native.connection_stats)

    async def connection_target(self) -> Source | None:
        """Read the last requested target, which may differ from the live peer."""
        return await asyncio.to_thread(self._native.connection_target)

    def __aiter__(self) -> AsyncIterator[ReceiverItem | None]:
        return self.items()

    async def items(self, timeout: float = 1.0) -> AsyncIterator[ReceiverItem | None]:
        """Yield one result per request, including None on timeout. Close ends iteration."""
        while not self.closed:
            try:
                item = await self.capture_any(timeout)
            except ClosedError:
                if not self.closed:
                    raise
                return
            yield item
