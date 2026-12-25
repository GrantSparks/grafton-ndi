"""Send a short blue clip to a receiver. Video clocking paces the send calls."""

from fractions import Fraction

import grafton_ndi as ndi


def send_clip(sender: ndi.Sender) -> None:
    width, height = 640, 360
    frame = ndi.VideoFrame.from_buffer(
        bytes([220, 60, 40, 255]) * width * height,
        width=width,
        height=height,
        pixel_format=ndi.PixelFormat.BGRA,
        frame_rate=Fraction(30000, 1001),
        metadata="<blue/>",
    )
    sender.send_metadata(ndi.MetadataFrame("<start/>"))
    for _ in range(90):
        sender.send_video(frame)


def main() -> None:
    with ndi.Sender("Python blue", clock_video=True, clock_audio=False) as sender:
        print(sender.source.name, flush=True)
        if sender.wait_for_connection(timeout=5.0) is None:
            print("No receiver connected within five seconds")
            return
        send_clip(sender)


if __name__ == "__main__":
    main()
