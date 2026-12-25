"""Exercise synchronous discovery and capture against the Rust SDK stand-in."""

import asyncio
import gc
import multiprocessing
import os
import pickle
import runpy
import signal
import threading
import unittest
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor
from fractions import Fraction
from pathlib import Path

import grafton_ndi as ndi
from scripted import INVALID_WAITS, await_gate, log, runtime


def interrupt_at_gate(call, entered="entered", release="release"):
    """Signal the calling thread's interpreter after native admission."""

    def interrupt():
        try:
            await_gate(entered)
            signal.pthread_kill(main, signal.SIGINT)
        finally:
            Path(release).touch()

    main = threading.get_ident()
    with ThreadPoolExecutor(1) as pool:
        trigger = pool.submit(interrupt)
        try:
            return call()
        finally:
            trigger.result(timeout=6)


class Discovery(unittest.TestCase):
    def test_spawn_with_discovered_source(self):
        with (
            runtime() as rt,
            ndi.Finder(runtime=rt) as finder,
            ndi.Receiver(runtime=rt) as rx,
            ndi.Sender("local", runtime=rt) as tx,
        ):
            (source,) = finder.current_sources()
            for handle in (rt, finder, rx, tx):
                with self.assertRaises(TypeError):
                    pickle.dumps(handle)
        before = log()
        # The worker needs just the public installed module. A tuple also
        # forces the return path through the worker's own pickler.
        with ProcessPoolExecutor(
            1, mp_context=multiprocessing.get_context("spawn")
        ) as pool:
            restored, color = pool.submit(tuple, (source, ndi.ColorFormat.BEST)).result(
                10
            )
        self.assertEqual(restored, source)
        self.assertEqual(hash(restored), hash(source))
        self.assertEqual(restored.port, 5962)
        self.assertIs(color, ndi.ColorFormat.BEST)
        self.assertEqual(log(), before)

    def test_interrupt_after_snapshot_releases_the_lock(self):
        error = LookupError("stop discovery")
        with runtime() as rt, ndi.Finder(runtime=rt) as finder:

            def check(signum, frame):
                finder.current_sources()
                raise error

            self.addCleanup(
                signal.signal, signal.SIGINT, signal.signal(signal.SIGINT, check)
            )
            Path("block").touch()
            with self.assertRaises(LookupError) as caught:
                interrupt_at_gate(lambda: finder.find_sources(2))
            self.assertIs(caught.exception, error)
            self.assertEqual(log().count("finder-snapshot"), 2)

    def test_interrupt_temporary_finder(self):
        with runtime() as rt:
            Path("hold-wait").touch()
            with self.assertRaises(KeyboardInterrupt):
                interrupt_at_gate(
                    lambda: ndi.find_sources(2, runtime=rt), "waiting", "wait-release"
                )
            self.assertEqual(log().count("finder-snapshot"), 1)
            self.assertEqual(log().count("finder-destroy"), 1)

    def test_interrupt_discovery_before_final_snapshot(self):
        with runtime() as rt, ndi.Finder(runtime=rt) as finder:
            Path("hold-wait").touch()
            with self.assertRaises(KeyboardInterrupt):
                interrupt_at_gate(
                    lambda: finder.find_source_by_name("missing", 2),
                    "waiting",
                    "wait-release",
                )
            self.assertEqual(log().count("finder-snapshot"), 1)
            finder.current_sources()
            self.assertEqual(log().count("finder-snapshot"), 2)

    def test_selection_and_reinitialization(self):
        self.assertEqual(log(), [])
        with runtime() as first, runtime() as second:
            self.assertEqual(first.edition, "standard")
            self.assertEqual(first.version, "6.3.2.0")
            self.assertEqual(second.raw_version, "NDI SDK TEST 6.3.2.0")
            self.assertTrue(
                first.library_path.samefile(os.environ["GRAFTON_TEST_RUNTIME"])
            )
            self.assertFalse(first.capabilities["planar 4:4:4 video"])
            with self.assertRaises(ndi.CapabilityError):
                first.require_feature("planar 4:4:4 video")
            with self.assertRaises(ValueError):
                first.require_feature("unknown")
            with self.assertRaises(ndi.RuntimeConflictError):
                ndi.Runtime(edition="advanced")
            self.assertEqual(log(), ["initialize"])
        self.assertEqual(log(), ["initialize", "destroy"])
        with runtime():
            self.assertEqual(log()[-1], "initialize")
        self.assertEqual(log().count("destroy"), 2)

    def test_initialization_failure(self):
        os.environ["GRAFTON_FAKE_NDI_INITIALIZE"] = "fail"
        os.environ["GRAFTON_FAKE_NDI_CPU"] = "unsupported"
        with self.assertRaises(ndi.UnsupportedCpuError):
            runtime()
        del os.environ["GRAFTON_FAKE_NDI_CPU"]
        with self.assertRaises(ndi.InitializationError):
            runtime()
        del os.environ["GRAFTON_FAKE_NDI_INITIALIZE"]
        runtime().close()

    def test_children_and_concurrent_close(self):
        parent = runtime()
        finder = ndi.Finder(runtime=parent)
        parent.close()
        parent.close()
        with self.assertRaises(ndi.ClosedError):
            ndi.Finder(runtime=parent)
        Path("block").touch()
        with ThreadPoolExecutor(max_workers=2) as pool:
            snapshot = pool.submit(finder.current_sources)
            try:
                await_gate("entered")
                # The other read's entire wait budget includes the snapshot lock.
                busy = pool.submit(finder.find_sources, 0.03).result(timeout=2)
                poll = finder.find_source_by_name("STUDIO (Camera)", 0)
                finder.close()
                finder.close()
                before_release = log()
            finally:
                Path("release").touch()
            (source,) = snapshot.result(timeout=2)
        self.assertEqual(busy, [])
        self.assertIsNone(poll)
        self.assertNotIn("finder-destroy", before_release)
        self.assertEqual(log()[-2:], ["finder-destroy", "destroy"])
        self.assertEqual(source.address, "192.0.2.10:5962")
        self.assertTrue(finder.closed)
        with self.assertRaises(ndi.ClosedError):
            finder.current_sources()
        with self.assertRaises(ndi.ClosedError), finder:
            pass

    def test_discovery(self):
        os.environ["GRAFTON_FAKE_FINDER_CASE"] = "selection"
        settings = {
            "show_local_sources": False,
            "groups": ["Studio"],
            "extra_ips": ["192.0.2.10", "192.0.2.20"],
        }
        with runtime() as parent, ndi.Finder(runtime=parent, **settings) as finder:
            self.assertEqual(len(finder.find_sources(0)), 1)
            self.assertIsNone(finder.find_source_by_name("studio (program)", 0))
            match = finder.find_source_by_name("STUDIO (Program)", 0)
            self.assertEqual(match.name, "STUDIO (Program)")
            sources = ndi.find_sources(timeout=0.15, **settings)
        programs = [s for s in sources if s.name == "STUDIO (Program)"]
        self.assertEqual({s.port for s in programs}, {5961, 5962})
        self.assertIn("STUDIO (Camera 2)", {s.name for s in sources})

    def test_limits_and_invalid_options(self):
        with runtime() as parent:
            for groups in ([], ["bad,group"], ["bad\0group"]):
                with self.assertRaises(ValueError):
                    ndi.Finder(groups=groups, runtime=parent)
            with ndi.Finder(runtime=parent) as finder:
                for timeout in [-1.0, float("nan"), 1e10]:
                    with self.assertRaises(ndi.InvalidTimeoutError):
                        finder.find_sources(timeout)
                for scenario in ("count", "bytes"):
                    os.environ["GRAFTON_FAKE_FINDER_CASE"] = scenario
                    with self.assertRaises(ndi.ResourceLimitError):
                        finder.current_sources()
                    with self.assertRaises(ndi.ResourceLimitError):
                        finder.find_sources(0)
                os.environ["GRAFTON_FAKE_FINDER_CASE"] = "retained-bytes"
                with self.assertRaises(ndi.ResourceLimitError):
                    finder.find_sources(5)

    def test_process_exit(self):
        # Let the interpreter dispose of live handles in whichever order it chooses.
        global live_finder, live_parent
        live_parent = runtime()
        live_finder = ndi.Finder(runtime=live_parent)


class Media(unittest.TestCase):
    def test_invalid_waits_before_submission(self):
        os.environ["GRAFTON_FAKE_CONNECTION_GATE"] = str(Path.cwd())
        Path("release").touch()
        with (
            runtime() as rt,
            ndi.Finder(runtime=rt) as finder,
            ndi.Receiver(runtime=rt) as rx,
            ndi.Sender("wait", runtime=rt) as tx,
        ):
            before = log()
            for wait in (
                ndi.find_sources,
                finder.find_sources,
                lambda duration: finder.find_source_by_name("missing", duration),
                rx.capture_video,
                rx.capture_audio,
                rx.capture_metadata,
                rx.capture_any,
                rx.next_event,
                rx.wait_for_source_name_change,
                tx.wait_for_connection,
            ):
                for duration, error in INVALID_WAITS:
                    with self.assertRaises(error):
                        wait(duration)
            self.assertEqual(log(), before)
            for duration in (0, 1e-15):
                self.assertIsNone(rx.capture_video(duration))
            self.assertEqual(sum(s.startswith("capture:") for s in log()), 2)

    def test_interrupt_sender_wait(self):
        os.environ["GRAFTON_FAKE_CONNECTION_GATE"] = str(Path.cwd())
        with runtime() as rt, ndi.Sender("sender", runtime=rt) as tx:
            with self.assertRaises(KeyboardInterrupt):
                interrupt_at_gate(lambda: tx.wait_for_connection(2))
            waits = [
                int(line.split(":")[-1])
                for line in log()
                if line.startswith("sender-wait:")
            ]
            self.assertEqual(len(waits), 1)
            self.assertLessEqual(waits[0], 100)
            self.assertIsNone(tx.wait_for_connection(0))
            self.assertEqual(log()[-1], "sender-wait:0")

    def test_interrupt_source_name_wait(self):
        with runtime() as rt, ndi.Receiver(runtime=rt) as rx:
            os.environ["GRAFTON_FAKE_SOURCE_NAME_RELEASE_FILE"] = str(
                Path("release").resolve()
            )
            with self.assertRaises(KeyboardInterrupt):
                interrupt_at_gate(
                    lambda: rx.wait_for_source_name_change(2),
                    lambda: any(s.startswith("source-name:") for s in log()),
                )
            self.assertEqual(sum(s.startswith("source-name:") for s in log()), 1)
            os.environ["GRAFTON_FAKE_SOURCE_NAME_SCRIPT"] = "reuse:Camera"
            self.assertEqual(rx.wait_for_source_name_change(0).name, "Camera")

    def test_interrupt_before_capture_retry(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "interrupt:hold,video"
        with runtime() as rt, ndi.Receiver(runtime=rt) as rx:
            with self.assertRaises(KeyboardInterrupt):
                interrupt_at_gate(lambda: rx.capture_video(2))
            self.assertFalse(any(s.startswith("capture:video:") for s in log()), log())
            self.assertIsNotNone(rx.capture_video(0))
            self.assertEqual(log().count("free-video"), 1)

    def test_returning_signal_handler(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "resume:hold,video"
        with runtime() as rt, ndi.Receiver(runtime=rt) as rx:
            observations = []

            def observe(signum, frame):
                observations.append((rx.connection_stats().connections, log()))

            self.addCleanup(
                signal.signal, signal.SIGINT, signal.signal(signal.SIGINT, observe)
            )
            self.assertIsInstance(
                interrupt_at_gate(lambda: rx.capture_any(2)), ndi.VideoFrame
            )
            self.assertEqual(len(observations), 1)
            connections, before = observations[0]
            self.assertEqual(connections, 0)
            self.assertTrue(before[-1].startswith("capture:hold:"))
            self.assertEqual(log().count("free-video"), 1)

    def test_empty_target_is_not_a_disconnect(self):
        target = ndi.Source("Program")
        address = ndi.Source("", "opaque://studio")
        with runtime() as rt, ndi.Receiver(target, runtime=rt) as rx:
            for empty in (ndi.Source(""), ndi.Source("", "")):
                before = log()
                with self.assertRaisesRegex(ValueError, "disconnect"):
                    rx.connect_to(empty)
                with self.assertRaisesRegex(ValueError, "None"):
                    ndi.Receiver(empty, runtime=rt)
                self.assertEqual(log(), before)
                self.assertEqual(rx.connection_target(), target)
            rx.disconnect()
            self.assertEqual(log()[-1], "receiver-connect:<disconnected>")
            rx.reconnect()
            self.assertEqual(log()[-1], "receiver-connect:Program")
            rx.connect_to(address)
            self.assertEqual(log()[-1], "receiver-connect:")
            self.assertEqual(rx.connection_target(), address)
            with ndi.Receiver(None, runtime=rt) as idle:
                self.assertIsNone(idle.connection_target())
        with self.assertRaises(ndi.ClosedError):
            rx.connect_to(ndi.Source(""))

    def test_installed_examples(self):
        examples = Path(__file__).resolve().parents[1] / "examples"
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "examples:video,video"
        with runtime(), ndi.Sender("Examples", clock_video=True) as sender:
            runpy.run_path(str(examples / "discover.py"), run_name="__main__")
            source = ndi.Source("STUDIO (Camera)")
            pixels = runpy.run_path(str(examples / "receive.py"))["snapshot"](source)
            snapshot = runpy.run_path(str(examples / "async_receive.py"))["snapshot"]
            frame = asyncio.run(snapshot(source))
            runpy.run_path(str(examples / "send.py"))["send_clip"](sender)
        self.assertEqual(pixels.shape, (2, 4, 4))
        self.assertEqual(pixels.tobytes(), memoryview(frame).tobytes())
        self.assertEqual(log().count("sender-send"), 90)

    def test_mixed(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = (
            "mixed:video,planar,alpha,audio,metadata,status,source,unknown"
        )
        with runtime() as parent, ndi.Receiver(runtime=parent) as rx:
            parent.close()
            frame = rx.capture_any(0)
            self.assertIsInstance(frame, ndi.VideoFrame)
            self.assertEqual(frame.pixel_format, ndi.PixelFormat.BGRA)
            self.assertEqual(
                (frame.width, frame.height, frame.line_stride_bytes), (4, 2, 16)
            )
            self.assertEqual(frame.frame_rate, Fraction(30_000, 1001))
            self.assertEqual(frame.scan, ndi.ScanType.FIELD1)
            self.assertEqual(frame.picture_aspect_ratio, 1.25)
            self.assertEqual(
                (frame.timecode, frame.timestamp, frame.metadata),
                (1234, 5678, "<video/>"),
            )
            self.assertEqual(log()[-1], "free-video")
            pixels = memoryview(frame)
            del frame
            for fmt in (ndi.PixelFormat.I420, ndi.PixelFormat.UYVA):
                image = rx.capture_any(0)
                self.assertEqual(image.pixel_format, fmt)
                self.assertEqual(
                    b"".join(memoryview(p).tobytes() for p in image.planes),
                    bytes([37]) * 24,
                )
            samples = rx.capture_any(0)
            self.assertIsInstance(samples, ndi.AudioFrame)
            self.assertEqual(
                (samples.timecode, samples.timestamp, samples.metadata),
                (2345, 6789, "<audio/>"),
            )
            self.assertEqual(samples.channel_stride_bytes, 8)
            sound, channel = memoryview(samples), samples.channel(1)
            del samples
            text = rx.capture_any(0)
            self.assertIsInstance(text, ndi.MetadataFrame)
            self.assertEqual((text.text, text.timecode), ("<metadata/>", 3456))
            self.assertIsInstance(rx.capture_any(0), ndi.StatusChanged)
            self.assertIsInstance(rx.capture_any(0), ndi.SourceChanged)
            self.assertEqual(rx.capture_any(0).code, 987)
            self.assertIsNone(rx.capture_any(0))
        gc.collect()
        self.assertTrue(rx.closed)
        self.assertEqual(log()[-2:], ["receiver-destroy", "destroy"])
        self.assertEqual(log().count("free-video"), 3)
        self.assertEqual(log().count("free-audio"), 1)
        self.assertEqual(log().count("free-metadata"), 1)
        calls = [line for line in log() if line.startswith("capture:")]
        self.assertEqual(len(calls), 9)
        self.assertTrue(all(line.endswith(":111:0") for line in calls))
        self.assertEqual(pixels.tobytes(), bytes([37]) * 32)
        self.assertEqual(sound.tolist(), [[0.25, 0.5], [-0.25, -0.5]])
        self.assertEqual(channel.tolist(), [-0.25, -0.5])

    def test_typed_and_mixed_events(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = (
            "mixed:status,source,video,audio,metadata,unknown"
        )
        with runtime() as parent, ndi.Receiver(runtime=parent) as rx:
            self.assertIsNone(rx.capture_audio(0))
            before = log()
            self.assertEqual(rx.capture_any(0).connections, 0)
            self.assertEqual(log(), before)
            self.assertIsNone(rx.capture_video(0))
            self.assertIsInstance(rx.capture_video(0), ndi.VideoFrame)
            self.assertIsInstance(rx.next_event(), ndi.SourceChanged)
            self.assertIsInstance(rx.capture_audio(0), ndi.AudioFrame)
            self.assertIsInstance(rx.capture_metadata(0), ndi.MetadataFrame)
            self.assertEqual(rx.next_event().code, 987)
            self.assertIsNone(rx.next_event())
            self.assertEqual(
                [s for s in log() if s.startswith("capture:")],
                [
                    "capture:status:010:0",
                    "capture:source:100:0",
                    "capture:video:100:0",
                    "capture:audio:010:0",
                    "capture:metadata:001:0",
                    "capture:unknown:000:0",
                    "capture:none:000:0",
                ],
            )
            with self.assertRaises(ndi.InvalidTimeoutError):
                rx.capture_any(float("inf"))

    def test_controls(self):
        target = ndi.Source("Requested")
        with (
            runtime() as parent,
            ndi.Receiver(
                runtime=parent,
                color_format=ndi.ColorFormat.BGRX_BGRA,
                allow_video_fields=False,
                bandwidth=ndi.Bandwidth.HIGHEST,
            ) as rx,
        ):
            self.assertIsNone(rx.connection_target())
            rx.connect_to(target)
            rx.disconnect()
            rx.reconnect()
            self.assertEqual(rx.connection_target(), target)
            self.assertEqual(rx.connection_stats().connections, 0)
            os.environ["GRAFTON_FAKE_SOURCE_NAME_SCRIPT"] = "1:Actual"
            self.assertEqual(rx.wait_for_source_name_change().name, "Actual")
            self.assertIsNone(rx.wait_for_source_name_change())
            os.environ["GRAFTON_FAKE_SOURCE_NAME_SCRIPT"] = "2:disconnected"
            self.assertIsNone(rx.wait_for_source_name_change().name)
            self.assertEqual(log().count("receiver-connect:Requested"), 2)

    def test_invalid_media_and_metadata(self):
        with (
            runtime() as parent,
            ndi.Receiver(runtime=parent) as rx,
            ndi.Sender("Test", runtime=parent) as tx,
        ):
            for kind, send in (("video", tx.send_video), ("audio", tx.send_audio)):
                os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = (
                    f"{kind}:{kind}-invalid-metadata,{kind}-unterminated-metadata"
                )
                for status in (
                    ndi.MetadataStatus.NOT_UTF8,
                    ndi.MetadataStatus.UNTERMINATED,
                ):
                    frame = rx.capture_any(0)
                    self.assertEqual(frame.metadata_status, status)
                    self.assertIsNone(frame.metadata)
                    with self.assertRaises(ValueError):
                        send(frame)
            self.assertNotIn("sender-send", log())
            self.assertNotIn("sender-audio", log())
            os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = (
                "bad:bad-video,bad-audio,bad-metadata,error"
            )
            for kind in ("video", "audio", "metadata"):
                with (
                    self.subTest(kind=kind),
                    self.assertRaises(ndi.MalformedMediaError),
                ):
                    rx.capture_any(0)
                self.assertEqual(log()[-1], "free-" + kind)
            with self.assertRaises(ndi.ConnectionLostError):
                rx.capture_any(0)

    def test_close_wait(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "wait:hold"
        os.environ["GRAFTON_FAKE_CAPTURE_GATE"] = os.getcwd()
        with runtime() as parent, ThreadPoolExecutor(max_workers=1) as pool:
            rx = ndi.Receiver(runtime=parent)
            task = pool.submit(rx.capture_any, 0)
            try:
                await_gate("entered")
                rx.close()
                before_release = log()
            finally:
                Path("release").touch()
            self.assertIsNone(task.result(timeout=2))
            self.assertNotIn("receiver-destroy", before_release)
            self.assertEqual(log().count("receiver-destroy"), 1)
            with self.assertRaises(ndi.ClosedError):
                rx.capture_video(0)

    def test_forward_and_close_during_send(self):
        from test_buffers import export

        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "forward:audio,metadata,video"
        os.environ["GRAFTON_FAKE_SEND_GATE"] = os.getcwd()
        with runtime() as parent, ThreadPoolExecutor(max_workers=1) as pool:
            with ndi.Receiver(runtime=parent) as rx:
                samples = rx.capture_audio(0)
                text = rx.capture_metadata(0)
                frame = rx.capture_video(0)
            tx = ndi.Sender("Forward", clock_video=True, runtime=parent)
            self.assertIsNone(tx.wait_for_connection(0))
            tx.send_audio(samples)
            tx.send_metadata(text)
            self.assertIn("sender-audio", log())
            with export(frame) as raw:
                pointer = raw.buf
            task = pool.submit(tx.send_video, frame)
            del frame
            try:
                await_gate("entered")
                tx.close()
                tx.close()
                gc.collect()
                before_release = log()
            finally:
                Path("release").touch()
            task.result(timeout=2)
            self.assertNotIn("sender-destroy", before_release)
            self.assertIn(f"sender-data:{pointer}", before_release)
            self.assertIn("sender-pixel:37", log())
            self.assertEqual(log().count("sender-destroy"), 1)
            with self.assertRaises(ndi.ClosedError):
                tx.send_metadata(text)
