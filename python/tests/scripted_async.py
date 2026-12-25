"""Each asyncio case has an independent process watchdog in scripted.py."""

import asyncio
import ctypes
import gc
import os
import pickle
import unittest
import weakref
from pathlib import Path

import grafton_ndi as ndi
from scripted import INVALID_WAITS, await_gate, log, runtime


async def observed(event: str, count: int = 1) -> None:
    async with asyncio.timeout(3):
        while log().count(event) < count:
            await asyncio.sleep(0.001)


def publish():
    change = ctypes.CDLL(os.environ["GRAFTON_TEST_RUNTIME"]).GRAFTON_fake_source_change
    change.argtypes, change.restype = [], None
    change()


def captures():
    return [line for line in log() if line.startswith("capture:")]


class Async(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.runtime = self.enterContext(runtime())

    async def test_live_owners_are_process_local(self):
        async with (
            ndi.AsyncFinder(runtime=self.runtime) as finder,
            finder.watch() as watch,
            ndi.AsyncReceiver(runtime=self.runtime) as rx,
        ):
            for owner in (finder, watch, rx):
                with self.assertRaises(TypeError):
                    pickle.dumps(owner)

    async def test_invalid_waits_before_submission(self):
        async with (
            ndi.AsyncFinder(runtime=self.runtime) as finder,
            finder.watch() as watch,
            ndi.AsyncReceiver(runtime=self.runtime) as rx,
        ):
            before = log()
            for wait in (
                finder.find_sources,
                lambda duration: finder.find_source_by_name("missing", duration),
                watch.wait_for_change,
                rx.capture_video,
                rx.capture_audio,
                rx.capture_metadata,
                rx.capture_any,
                rx.next_event,
                rx.wait_for_source_name_change,
                lambda duration: anext(rx.items(duration)),
            ):
                for duration, error in INVALID_WAITS:
                    with self.assertRaises(error):
                        await wait(duration)
            self.assertEqual(log(), before)
            self.assertFalse(await watch.wait_for_change(0))
            self.assertIsNone(await rx.capture_any(0))

    async def test_foreign_loop_cannot_close(self):
        async with ndi.AsyncReceiver(runtime=self.runtime) as rx:
            with self.assertRaisesRegex(RuntimeError, "event loop"):
                await asyncio.to_thread(lambda: asyncio.run(rx.aclose()))
            self.assertFalse(rx.closed)
            self.assertEqual((await rx.connection_stats()).connections, 0)
        self.assertEqual(log().count("receiver-destroy"), 1)

    async def test_foreign_loop_during_capture(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "affinity:hold,video,video"
        asyncio.get_running_loop().set_debug(True)
        async with ndi.AsyncReceiver(runtime=self.runtime) as rx:

            async def misuse():
                for operation in (
                    rx.open,
                    rx.__aenter__,
                    lambda: rx.__aexit__(None, None, None),
                    rx.connection_stats,
                    rx.connection_target,
                    lambda: rx.capture_video(0),
                    lambda: anext(rx.items(0)),
                    rx.next_event,
                    rx.wait_for_source_name_change,
                    lambda: rx.connect_to(ndi.Source("other")),
                    rx.disconnect,
                    rx.reconnect,
                    rx.aclose,
                ):
                    with self.assertRaisesRegex(RuntimeError, "different event loop"):
                        await operation()

            task = asyncio.create_task(rx.capture_any(15))
            try:
                await asyncio.to_thread(await_gate, "entered")
                before = log()
                await asyncio.to_thread(lambda: asyncio.run(misuse()))
                after = log()
            finally:
                Path("release").touch()
            done, _ = await asyncio.wait({task}, timeout=5)
            self.assertIn(task, done)
            self.assertEqual(after, before)
            self.assertFalse(rx.closed)
            self.assertIsInstance(task.result(), ndi.VideoFrame)
            self.assertIsInstance(await rx.capture_video(0), ndi.VideoFrame)
            self.assertIs(await rx.open(), rx)
        await observed("receiver-destroy")
        self.assertEqual(log().count("receiver-destroy"), 1)
        self.assertEqual(log().count("free-video"), 2)

    async def test_foreign_loop_finder_and_watch(self):
        os.environ["GRAFTON_FAKE_FINDER_CASE"] = "broadcast"
        async with ndi.AsyncFinder(runtime=self.runtime) as finder:
            watch = finder.watch()

            async def misuse_finder():
                with self.assertRaisesRegex(RuntimeError, "different event loop"):
                    finder.watch()
                for operation in (
                    finder.open,
                    finder.current_sources,
                    lambda: finder.find_sources(0),
                    lambda: finder.find_source_by_name("other", 0),
                    finder.aclose,
                ):
                    with self.assertRaisesRegex(RuntimeError, "different event loop"):
                        await operation()

            before = log()
            await asyncio.to_thread(lambda: asyncio.run(misuse_finder()))
            self.assertEqual(log(), before)
            self.assertEqual(len(await finder.current_sources()), 1)

        async with watch:

            async def misuse_watch():
                for operation in (
                    watch.open,
                    watch.current_sources,
                    lambda: watch.wait_for_change(0),
                    watch.aclose,
                ):
                    with self.assertRaisesRegex(RuntimeError, "different event loop"):
                        await operation()

            pending = asyncio.create_task(watch.wait_for_change(15))
            try:
                await observed("finder-wait-begin")
                before = log()
                await asyncio.to_thread(lambda: asyncio.run(misuse_watch()))
                after = log()
            finally:
                publish()
            self.assertEqual(after, before)
            self.assertTrue(await asyncio.wait_for(pending, 5))
            self.assertEqual(len(await watch.current_sources()), 2)
        await observed("finder-destroy")
        self.assertEqual(log().count("finder-destroy"), 1)

    async def test_empty_target_is_not_a_disconnect(self):
        target = ndi.Source("Program")
        address = ndi.Source("", "opaque://studio")
        async with ndi.AsyncReceiver(target, runtime=self.runtime) as rx:
            for empty in (ndi.Source(""), ndi.Source("", "")):
                before = log()
                with self.assertRaisesRegex(ValueError, "disconnect"):
                    await rx.connect_to(empty)
                with self.assertRaisesRegex(ValueError, "None"):
                    await ndi.AsyncReceiver(empty, runtime=self.runtime).open()
                self.assertEqual(log(), before)
                self.assertEqual(await rx.connection_target(), target)
            await rx.disconnect()
            self.assertEqual(log()[-1], "receiver-connect:<disconnected>")
            await rx.reconnect()
            self.assertEqual(log()[-1], "receiver-connect:Program")
            await rx.connect_to(address)
            self.assertEqual(log()[-1], "receiver-connect:")
            self.assertEqual(await rx.connection_target(), address)
            async with ndi.AsyncReceiver(None, runtime=self.runtime) as idle:
                self.assertIsNone(await idle.connection_target())
        with self.assertRaises(ndi.ClosedError):
            await rx.connect_to(ndi.Source(""))

    async def test_queued(self):
        # One Tokio blocking worker. A native call owns it until release.
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "queue:hold"
        async with ndi.AsyncReceiver(runtime=self.runtime) as rx:
            request = rx.capture_video(timeout=0)
            self.assertEqual(captures(), [])
            holder = asyncio.create_task(request)
            try:
                await asyncio.to_thread(await_gate, "entered")
                cancelled = asyncio.create_task(rx.capture_audio(30))
                queued = asyncio.create_task(rx.capture_any(0.03))
                # Let both coroutines submit their waits behind the blocker.
                await asyncio.sleep(0)
                cancelled.cancel()
                try:
                    await cancelled
                except asyncio.CancelledError:
                    pass
                # Intentionally spend the mixed wait's entire budget in the queue.
                await asyncio.sleep(0.06)
                blocked = captures()
            finally:
                Path("release").touch()
            self.assertIsNone(await holder)
            self.assertIsNone(await queued)
            self.assertTrue(cancelled.cancelled())
            self.assertEqual(blocked, ["capture:hold:100:0"])
            self.assertEqual(captures(), ["capture:hold:100:0", "capture:none:111:0"])
        await observed("receiver-destroy")

    async def test_in_flight_and_reuse(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "cancel:video,hold,video"
        async with (
            ndi.AsyncReceiver(runtime=self.runtime) as rx,
            ndi.AsyncReceiver(runtime=self.runtime) as other,
        ):
            held = memoryview(await rx.capture_video(0))
            task = asyncio.create_task(rx.capture_video(30))
            try:
                await asyncio.to_thread(await_gate, "entered")
                task.cancel()
                try:
                    await task
                except asyncio.CancelledError:
                    pass
                # The event loop and another receiver can both make progress.
                heartbeat = asyncio.Event()
                asyncio.get_running_loop().call_soon(heartbeat.set)
                await asyncio.wait_for(heartbeat.wait(), 2)
                other_frame = await asyncio.wait_for(other.capture_video(0), 2)
            finally:
                Path("release").touch()
            self.assertTrue(task.cancelled())
            self.assertIsInstance(other_frame, ndi.VideoFrame)
            os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "reuse:audio,video"
            samples = await asyncio.wait_for(rx.capture_audio(1), 2)
            self.assertEqual(samples.channel(1).tolist(), [-0.25, -0.5])
            self.assertIsInstance(await rx.capture_video(1), ndi.VideoFrame)
        await observed("receiver-destroy", 2)
        gc.collect()
        self.assertEqual(held.tobytes(), bytes([37]) * 32)
        self.assertEqual(len(captures()), 5)
        self.assertEqual(log().count("free-video"), 3)
        self.assertEqual(log().count("free-audio"), 1)
        self.assertLessEqual(max(int(line.split(":")[-1]) for line in captures()), 100)

    async def test_cancel_with_frame_in_flight(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "arrival:hold-video"
        async with ndi.AsyncReceiver(runtime=self.runtime) as rx:
            task = asyncio.create_task(rx.capture_any(timeout=30))
            try:
                await asyncio.to_thread(await_gate, "entered")
                task.cancel()
                try:
                    await task
                except asyncio.CancelledError:
                    pass
            finally:
                Path("release").touch()
            self.assertTrue(task.cancelled())
        # The attempted native capture may still deliver its frame. It must
        # release the guard without retaining the receiver for thirty seconds.
        await observed("receiver-destroy")
        self.assertEqual(log().count("free-video"), 1)
        self.assertEqual(len(captures()), 1)
        self.assertIn("capture:hold-video:111:", captures()[0])
        self.assertLessEqual(int(captures()[0].split(":")[-1]), 100)

    async def test_watch_delivery(self):
        os.environ["GRAFTON_FAKE_FINDER_CASE"] = "broadcast"
        async with ndi.AsyncFinder(runtime=self.runtime) as finder:
            self.assertEqual(len(await finder.find_sources(0)), 1)
            self.assertEqual(len(await finder.current_sources()), 1)
            self.assertIsNotNone(
                await finder.find_source_by_name("OTHER (Unrelated)", 0)
            )
            first, second = finder.watch(), finder.watch()
        async with first, second:
            self.assertNotIn("finder-destroy", log())
            self.assertEqual(len(await first.current_sources()), 1)
            abandoned = asyncio.create_task(first.wait_for_change(30))
            await observed("finder-wait-begin")
            with self.assertRaises(RuntimeError):
                await first.current_sources()
            abandoned.cancel()
            with self.assertRaises(asyncio.CancelledError):
                await abandoned
            publish()
            self.assertTrue(await asyncio.wait_for(first.wait_for_change(2), 3))
            self.assertTrue(await second.wait_for_change(0))
            self.assertFalse(await first.wait_for_change(0))
            self.assertEqual(len(await second.current_sources()), 2)
            # Drop after the Rust result has arrived but before the coroutine
            # resumes. The acknowledgement must remain with this Python task.
            publish()
            operation = first.wait_for_change(1)
            try:
                result = operation.send(None)
                async with asyncio.timeout(3):
                    while not result.done():
                        await asyncio.sleep(0)
                self.assertTrue(result.result()[1])
            finally:
                operation.close()
            # Discard the undelivered cursor carried by the completed future.
            del result
            self.assertTrue(await first.wait_for_change(0))
            self.assertTrue(await second.wait_for_change(0))
            self.assertFalse(await second.wait_for_change(0))
        await observed("finder-destroy")

    async def test_discovery_close(self):
        os.environ["GRAFTON_FAKE_FINDER_CASE"] = "broadcast"
        async with ndi.AsyncFinder(runtime=self.runtime) as finder:
            task = asyncio.create_task(finder.find_source_by_name("missing", 30))
            await observed("finder-wait-begin")
            await finder.aclose()
            with self.assertRaises(ndi.ClosedError):
                await task
        await observed("finder-destroy")
        self.assertTrue(
            all(
                int(line.split(":")[-1]) <= 100
                for line in log()
                if line.startswith("finder-wait-timeout:")
            )
        )

    async def test_consumer_backpressure(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = (
            "pull:none,video,status,metadata,unknown,bad-video,error"
        )
        async with ndi.AsyncReceiver(runtime=self.runtime) as rx:
            stream = rx.items(timeout=0)
            self.assertIsNone(await anext(stream))
            frame = await anext(stream)
            self.assertIsInstance(frame, ndi.VideoFrame)
            # Leave the loop free while processing an earlier item.
            await asyncio.sleep(0.03)
            self.assertEqual(len(captures()), 2)
            async for item in rx:
                self.assertIsInstance(item, ndi.StatusChanged)
                break
            self.assertEqual(len(captures()), 3)
            self.assertEqual((await rx.capture_metadata(0)).text, "<metadata/>")
            self.assertEqual((await rx.next_event()).code, 987)
            with self.assertRaises(ndi.MalformedMediaError):
                await rx.capture_any(0)
            with self.assertRaises(ndi.ConnectionLostError):
                await rx.capture_video(0)
            with self.assertRaises(ndi.InvalidTimeoutError):
                await rx.next_event(-1)
        with self.assertRaises(StopAsyncIteration):
            await anext(stream)
        self.assertEqual(len(captures()), 7)

    async def test_reconnect_close(self):
        target = ndi.Source("Blocked")
        async with ndi.AsyncReceiver(target, runtime=self.runtime) as rx:
            self.assertEqual(await rx.connection_target(), target)
            await rx.disconnect()
            task = asyncio.create_task(rx.reconnect())
            try:
                await asyncio.to_thread(await_gate, "entered")
                await asyncio.wait_for(rx.aclose(), 2)
                before_release = log()
            finally:
                Path("release").touch()
            with self.assertRaises(ndi.ClosedError):
                await task
            self.assertNotIn("receiver-destroy", before_release)
        await observed("receiver-destroy")

    async def test_close_and_task_cancel(self):
        os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = "close:hold"
        rx = await ndi.AsyncReceiver(runtime=self.runtime).open()
        task = asyncio.create_task(rx.capture_any(30))
        try:
            await asyncio.to_thread(await_gate, "entered")
            task.cancel()
            await rx.aclose()
        finally:
            Path("release").touch()
        with self.assertRaises(asyncio.CancelledError):
            await task
        with self.assertRaises(ndi.ClosedError):
            await rx.capture_video(0)
        await observed("receiver-destroy")
        self.assertEqual(len(captures()), 1)


class RepeatedLoops(unittest.TestCase):
    def test_plan_outside_loop_and_release_on_close(self):
        async def use(plan):
            async with plan as receiver:
                self.assertEqual((await receiver.connection_stats()).connections, 0)
                return weakref.ref(asyncio.get_running_loop())

        with runtime() as rt:
            plan = ndi.AsyncReceiver(runtime=rt)
            loop = asyncio.run(use(plan))
            gc.collect()
            self.assertTrue(plan.closed)
            self.assertIsNone(loop())

    def test_reused_runtime(self):
        async def read():
            async with ndi.AsyncReceiver() as rx:
                await rx.connect_to(ndi.Source("Camera"))
                self.assertEqual((await rx.connection_stats()).connections, 0)
                self.assertEqual(
                    (await rx.wait_for_source_name_change()).name, "Camera"
                )
                self.assertIsInstance(await rx.capture_video(0), ndi.VideoFrame)

        with runtime():
            for i in range(4):
                os.environ["GRAFTON_FAKE_CAPTURE_SCRIPT"] = f"{i}:video"
                os.environ["GRAFTON_FAKE_SOURCE_NAME_SCRIPT"] = f"{i}:Camera"
                asyncio.run(read())
        self.assertEqual(log().count("receiver-destroy"), 4)
        self.assertEqual(log().count("free-video"), 4)
        self.assertEqual(log()[-1], "destroy")
