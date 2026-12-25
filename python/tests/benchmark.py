"""Explicit release probe for buffers and unclocked sender-to-receiver throughput."""

import statistics
import time
import timeit

import numpy as np

import grafton_ndi as ndi
from loopback import SenderFixture
from test_buffers import export


def throughput(label, operation, iterations):
    seconds = statistics.median(timeit.repeat(operation, number=iterations, repeat=5))
    print(
        f"  {label} {iterations / seconds:,.0f} operations/s (median of 5 × {iterations})"
    )


class Buffers(SenderFixture):
    # Fresh senders avoid a previous resolution cached by the SDK.
    def test_hd(self):
        self.measure(1920, 1080)

    def test_uhd(self):
        self.measure(3840, 2160)

    def measure(self, width, height):
        # Repeated uniform input favors the codec. The live path includes
        # submission, codec work, transport, owned capture and delivery.
        print(f"NumPy {np.__version__} {width}×{height} BGRA, uniform gray")
        pixels = bytes([80, 80, 80, 255]) * width * height

        def snapshot():
            return ndi.VideoFrame.from_buffer(
                pixels,
                width=width,
                height=height,
                pixel_format=ndi.PixelFormat.BGRA,
                frame_rate=60,
            )

        original = snapshot()
        frame = None
        with self.receiver() as rx:
            warmup, iterations = 4, 24
            start = None
            for i in range(warmup + iterations):
                if i == warmup:
                    start = time.perf_counter()
                self.sender.send_video(original)
                frame = rx.capture_video(timeout=2.0)
                self.assertIsNotNone(frame)
                self.assertEqual((frame.width, frame.height), (width, height))
            print(
                f"  live {iterations / (time.perf_counter() - start):,.1f} frames/s "
                f"({iterations} frames after {warmup} warmup frames)"
            )

        view = frame.to_numpy(copy=False)
        writable = frame.to_numpy(copy=True)
        with export(frame) as raw:
            self.assertEqual(view.ctypes.data, raw.buf)
        self.assertEqual(view.strides, (width * 4, 4, 1))
        self.assertFalse(np.shares_memory(writable, view))
        self.assertFalse(view.flags.writeable)
        self.assertTrue(writable.flags.writeable)
        copies = 128 * 1024 * 1024 // len(pixels)
        throughput("snapshot", snapshot, copies)
        throughput("memoryview", lambda: memoryview(frame), 10000)
        throughput("to_numpy(copy=False)", lambda: frame.to_numpy(copy=False), 10000)
        throughput("to_numpy(copy=True)", lambda: frame.to_numpy(copy=True), copies)
