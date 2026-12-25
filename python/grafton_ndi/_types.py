"""Discriminated results common to synchronous and asynchronous receivers."""

from typing import TypeAlias

from ._native import (
    AudioFrame,
    MetadataFrame,
    SourceChanged,
    StatusChanged,
    UnknownEvent,
    VideoFrame,
)

ReceiverEvent: TypeAlias = StatusChanged | SourceChanged | UnknownEvent
ReceiverItem: TypeAlias = VideoFrame | AudioFrame | MetadataFrame | ReceiverEvent
