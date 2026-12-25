"""Find one exact advertised name and inspect a frame after closing its receiver."""

import argparse

import grafton_ndi as ndi


def snapshot(source: ndi.Source) -> memoryview | None:
    with ndi.Receiver(source, color_format=ndi.ColorFormat.BGRX_BGRA) as receiver:
        frame = receiver.capture_video(timeout=2.0)
    if frame is None:
        return None
    print(frame.pixel_format, frame.frame_rate, frame.timestamp)
    # BGRA has alpha. In BGRX the fourth component is unused.
    if frame.pixel_format not in (ndi.PixelFormat.BGRA, ndi.PixelFormat.BGRX):
        raise ndi.UnsupportedLayoutError("expected a packed BGR image")
    return memoryview(frame)


def describe(item: ndi.ReceiverItem | None) -> str:
    if isinstance(item, ndi.VideoFrame):
        return f"Video {item.width}×{item.height} at {item.frame_rate} fps"
    if isinstance(item, ndi.AudioFrame):
        samples = item.to_numpy(copy=False)
        return f"Audio {samples.shape} at {item.sample_rate} Hz"
    if isinstance(item, ndi.MetadataFrame):
        return f"Metadata {item.timecode} {item.text}"
    if isinstance(item, ndi.SourceChanged):
        return "Source information changed"
    if isinstance(item, ndi.StatusChanged):
        return f"Status changed, {item.connections} connected"
    if isinstance(item, ndi.UnknownEvent):
        return f"Unrecognized event {item.code}"
    return "Wait expired"


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", help="Full source name as printed by discover.py")
    parser.add_argument(
        "--mixed", action="store_true", help="Read ten items (requires NumPy for audio)"
    )
    args = parser.parse_args()
    with ndi.Finder() as finder:
        source = finder.find_source_by_name(args.name, timeout=2.0)
    if source is None:
        raise SystemExit("Source not found")
    if args.mixed:
        with ndi.Receiver(source) as receiver:
            for _ in range(10):
                print(describe(receiver.capture_any(timeout=0.25)))
    else:
        pixels = snapshot(source)
        if pixels is not None:
            print(pixels.shape, pixels.strides, pixels[0, 0, 0])


if __name__ == "__main__":
    main()
