"""Required SDK cases. Run inside ci/offline/linux.sh after the isolation check."""

import asyncio
import gc
import os
import platform
import socket
import subprocess
import sys
import time
import unittest
from array import array
from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
from threading import Event
from uuid import uuid4

import grafton_ndi as ndi


def endpoint(sender: ndi.Sender) -> ndi.Source:
    """Use the exact advertised identity and dynamic port of our own sender."""
    name = sender.source.name
    deadline = time.monotonic() + 15
    with ndi.Finder(extra_ips=["127.0.0.1"]) as finder:
        while time.monotonic() < deadline:
            for source in finder.find_sources(0.1):
                if (
                    source.name == name
                    and source.address
                    and "://" not in source.address
                    and source.port
                ):
                    return ndi.Source(name, f"127.0.0.1:{source.port}")
    raise TimeoutError(f"no local endpoint advertised for {name}")


def picture(timecode: int) -> ndi.VideoFrame:
    return ndi.VideoFrame.from_buffer(
        bytes([80, 80, 80, 255]) * 16 * 16,
        width=16,
        height=16,
        pixel_format=ndi.PixelFormat.BGRA,
        frame_rate=50,
        metadata="<video/>",
        timecode=timecode,
    )


class SenderFixture(unittest.TestCase):
    def setUp(self):
        self.assertEqual({name for _, name in socket.if_nameindex()}, {"lo"})
        self.assertEqual(os.environ["GRAFTON_NDI_REQUIRE_RUNTIME"], "1")
        runtime = self.enterContext(ndi.Runtime())
        print(
            platform.platform(),
            platform.python_implementation(),
            platform.python_version(),
            "grafton-ndi",
            ndi.__version__,
            "Rust",
            ndi.__rust_version__,
            runtime.edition,
            runtime.raw_version,
            flush=True,
        )
        self.assertTrue(
            runtime.library_path.samefile(os.environ["GRAFTON_NDI_EXPECTED_RUNTIME"])
        )
        self.assertEqual(runtime.edition, os.environ["GRAFTON_NDI_EXPECTED_EDITION"])
        self.assertEqual(runtime.version, os.environ["GRAFTON_NDI_EXPECTED_VERSION"])
        self.marker = uuid4().hex
        self.sender = self.enterContext(
            ndi.Sender(
                f"wheel-{self.marker}",
                clock_video=False,
                clock_audio=False,
                runtime=runtime,
            )
        )
        self.source = endpoint(self.sender)

    def receiver(self):
        receiver = ndi.Receiver(self.source, color_format=ndi.ColorFormat.BGRX_BGRA)
        self.addCleanup(receiver.close)
        self.assertIsNotNone(self.sender.wait_for_connection(10))
        self.assertGreater(self.sender.connection_count(), 0)
        return receiver


class Loopback(SenderFixture):
    def check_video(self, frame):
        self.assertEqual((frame.width, frame.height), (16, 16))
        self.assertEqual(frame.frame_rate, Fraction(50))
        self.assertEqual(frame.scan, ndi.ScanType.PROGRESSIVE)
        self.assertEqual(frame.metadata, "<video/>")
        self.assertEqual(frame.timecode, 1234)
        self.assertIn(frame.pixel_format, (ndi.PixelFormat.BGRA, ndi.PixelFormat.BGRX))
        pixels = memoryview(frame).cast("B")
        for i in range(3):
            self.assertLessEqual(max(abs(value - 80) for value in pixels[i::4]), 8)

    def check_audio(self, frame):
        self.assertEqual(
            (frame.sample_rate, frame.channels, frame.samples_per_channel),
            (48000, 2, 960),
        )
        self.assertEqual(frame.timecode, 2345)
        self.assertEqual(frame.metadata, "<audio/>")
        for index, value in enumerate((0.25, -0.25)):
            self.assertLess(
                max(abs(sample - value) for sample in frame.channel(index)), 0.001
            )

    def exchange(self, mixed):
        video = picture(1234)
        audio = ndi.AudioFrame.from_buffer(
            array("f", [0.25] * 960 + [-0.25] * 960),
            sample_rate=48000,
            channels=2,
            samples_per_channel=960,
            timecode=2345,
            metadata="<audio/>",
        )
        text = ndi.MetadataFrame(f'<wheel id="{self.marker}">🎥</wheel>', timecode=3456)
        missing = {"video", "audio", "metadata"} if mixed else {"video"}
        with self.receiver() as rx:
            self.assertIsNone(rx.capture_video(0.02))
            deadline = time.monotonic() + 15
            next_send = 0.0
            sent = 0
            while missing or sent < 2:
                now = time.monotonic()
                if now >= deadline:
                    self.fail(
                        f"missing {missing}, connections {rx.connection_stats().connections}"
                    )
                # Drain all three streams between batches, even on a slow runner.
                if now >= next_send:
                    next_send = now + 0.02
                    self.sender.send_video(video)
                    if mixed:
                        self.sender.send_audio(audio)
                        self.sender.send_metadata(text)
                    sent += 1
                item = rx.capture_any(max(0, next_send - time.monotonic()))
                if isinstance(item, ndi.VideoFrame):
                    self.check_video(item)
                    pixels = memoryview(item)
                    missing.discard("video")
                elif isinstance(item, ndi.AudioFrame):
                    self.assertTrue(mixed)
                    self.check_audio(item)
                    missing.discard("audio")
                elif isinstance(item, ndi.MetadataFrame) and item.text == text.text:
                    self.assertTrue(mixed)
                    self.assertEqual(item.timecode, text.timecode)
                    missing.discard("metadata")
        del item
        gc.collect()
        self.assertLessEqual(abs(pixels[0, 0, 0] - 80), 8)

    def test_mixed(self):
        self.exchange(mixed=True)

    def test_video_only(self):
        self.exchange(mixed=False)

    def test_cancel_and_reuse(self):
        asyncio.run(self.cancel_and_reuse())

    async def cancel_and_reuse(self):
        async with ndi.AsyncFinder(extra_ips=["127.0.0.1"]) as finder:
            found = await finder.find_source_by_name(self.source.name, timeout=10)
            self.assertIsNotNone(found)
        async with ndi.AsyncReceiver(self.source) as rx:
            self.assertIsNotNone(
                await asyncio.to_thread(self.sender.wait_for_connection, 10)
            )
            # No video has been submitted. Timeout cancels the long native
            # wait, and the same receiver must handle subsequent live frames.
            with self.assertRaises(TimeoutError):
                async with asyncio.timeout(0.05):
                    await rx.capture_video(timeout=30)
            video = picture(1234)
            async with asyncio.timeout(3):
                while True:
                    await asyncio.to_thread(self.sender.send_video, video)
                    frame = await rx.capture_video(0.1)
                    if frame is not None:
                        break
        self.check_video(frame)

    def test_close_during_wait(self):
        rx = self.receiver()
        ready = Event()

        def capture():
            ready.set()
            return rx.capture_audio(0.25)

        with ThreadPoolExecutor(max_workers=1) as pool:
            wait = pool.submit(capture)
            self.assertTrue(ready.wait(2))
            # The scripted case separately gates exact admission inside capture.
            with self.assertRaises(TimeoutError):
                wait.result(timeout=0.02)
            rx.close()
            self.assertIsNone(wait.result(timeout=2))
        with self.assertRaises(ndi.ClosedError):
            rx.capture_any(0)


if __name__ == "__main__":
    if len(sys.argv) == 1:
        for name in unittest.defaultTestLoader.getTestCaseNames(Loopback):
            subprocess.run(
                [sys.executable, "-I", __file__, "-v", f"Loopback.{name}"],
                timeout=60,
                check=True,
            )
    elif sys.argv[1:] == ["--soak"]:
        # Exercise repeated destruction and reinitialization in one process,
        # including event-loop shutdown with the shared Tokio runtime alive.
        subprocess.run(
            [sys.executable, "-I", __file__, "-v"]
            + ["Loopback.test_mixed", "Loopback.test_cancel_and_reuse"] * 10,
            timeout=240,
            check=True,
        )
    else:
        unittest.main()
