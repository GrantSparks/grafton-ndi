"""Type-check as a consumer of the installed package. Never run this file."""

from array import array
from fractions import Fraction
from typing import assert_type

import grafton_ndi as ndi


def use_values(event: ndi.ReceiverEvent) -> None:
    source = ndi.Source("Studio", "ndi://example.test:5912/x")
    assert_type(source.port, int | None)
    assert_type(ndi.MetadataFrame("<m/>").text, str)
    assert_type(ndi.ColorFormat.BEST, ndi.ColorFormat)
    assert_type(ndi.ColorFormat.BEST.name, str)
    video = ndi.VideoFrame.from_buffer(
        bytes(32),
        width=4,
        height=2,
        pixel_format=ndi.PixelFormat.BGRA,
        frame_rate=Fraction(60_000, 1001),
    )
    audio = ndi.AudioFrame.from_buffer(
        array("f", range(4)),
        sample_rate=48_000,
        channels=2,
        samples_per_channel=2,
    )
    assert_type(video, ndi.VideoFrame)
    assert_type(video.planes[0], ndi.VideoPlane)
    assert_type(audio, ndi.AudioFrame)
    memoryview(video)
    memoryview(video.planes[0])
    memoryview(audio)
    if isinstance(event, ndi.StatusChanged):
        assert_type(event.connections, int)
    elif isinstance(event, ndi.UnknownEvent):
        assert_type(event.code, int)
    else:
        assert_type(event, ndi.SourceChanged)


# Strict checking reports an unused ignore if any constructor becomes public.
ndi.PixelFormat()  # type: ignore[call-arg]
ndi.PlanePacking()  # type: ignore[call-arg]
ndi.ScanType()  # type: ignore[call-arg]
ndi.ColorFormat()  # type: ignore[call-arg]
ndi.Bandwidth()  # type: ignore[call-arg]
ndi.MetadataStatus()  # type: ignore[call-arg]
ndi.ConnectionStats()  # type: ignore[call-arg]
ndi.StatusChanged()  # type: ignore[call-arg]
ndi.SourceChanged()  # type: ignore[call-arg]
ndi.UnknownEvent()  # type: ignore[call-arg]
ndi.SourceNameChange()  # type: ignore[call-arg]
ndi.VideoFrame()  # type: ignore[call-arg]
ndi.VideoPlane()  # type: ignore[call-arg]
ndi.AudioFrame()  # type: ignore[call-arg]
