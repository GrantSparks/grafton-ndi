"""Run against the installed wheel without NumPy or NDI."""

import asyncio
import pickle
import sys
import unittest
from array import array
from copy import copy, deepcopy
from dataclasses import asdict, dataclass
from importlib.metadata import version
from importlib.util import find_spec
from pathlib import Path

import grafton_ndi as ndi

OPTION_TYPES = (
    ndi.PixelFormat,
    ndi.PlanePacking,
    ndi.ScanType,
    ndi.ColorFormat,
    ndi.Bandwidth,
    ndi.MetadataStatus,
)


def round_trips(value):
    yield copy(value)
    yield deepcopy(value)
    for protocol in range(2, pickle.HIGHEST_PROTOCOL + 1):
        yield pickle.loads(pickle.dumps(value, protocol=protocol))


class Offline(unittest.TestCase):
    def test_source_round_trips(self):
        for source in (
            ndi.Source("Studio (Übertragung)", "ndi://example.test:5912/x"),
            ndi.Source("Camera"),
            ndi.Source("Camera", ""),
            ndi.Source("", "opaque://例.test/path"),
            ndi.Source("", ""),
        ):
            with self.subTest(source=source):
                for restored in round_trips(source):
                    self.assertEqual(restored, source)
                    self.assertEqual(restored.name, source.name)
                    self.assertEqual(restored.address, source.address)
                    self.assertEqual(restored.port, source.port)
                    self.assertEqual(hash(restored), hash(source))

        @dataclass(frozen=True)
        class Plan:
            source: ndi.Source
            color: ndi.ColorFormat

        plan = Plan(ndi.Source("Studio"), ndi.ColorFormat.BEST)
        self.assertEqual(asdict(plan), {"source": plan.source, "color": plan.color})
        self.assertEqual(deepcopy(plan), plan)

    def test_symbolic_option_round_trips(self):
        for cls in OPTION_TYPES:
            members = {
                name: member
                for name, member in vars(cls).items()
                if isinstance(member, cls)
            }
            self.assertTrue(members)
            for name, member in members.items():
                with self.subTest(cls=cls, name=name):
                    self.assertEqual(member.name, name)
                    for restored in round_trips(member):
                        self.assertIs(restored, member)
                        self.assertEqual(hash(restored), hash(member))

    def test_process_local_values(self):
        video = ndi.VideoFrame.from_buffer(
            bytes(32), width=4, height=2, pixel_format=ndi.PixelFormat.BGRA
        )
        audio = ndi.AudioFrame.from_buffer(
            array("f", range(4)), sample_rate=48_000, channels=2, samples_per_channel=2
        )
        for value in (
            video,
            video.planes[0],
            memoryview(video),
            audio,
            audio.channel(0),
            ndi.AsyncReceiver(),
            ndi.AsyncFinder(),
        ):
            with self.subTest(value=value), self.assertRaises(TypeError):
                pickle.dumps(value)

    def test_output_only_types(self):
        for cls in (
            *OPTION_TYPES,
            ndi.ConnectionStats,
            ndi.StatusChanged,
            ndi.SourceChanged,
            ndi.UnknownEvent,
            ndi.SourceNameChange,
            ndi.VideoFrame,
            ndi.VideoPlane,
            ndi.AudioFrame,
        ):
            with self.subTest(cls=cls), self.assertRaises(TypeError):
                cls()

    def test_installed(self):
        self.assertEqual(ndi.__version__, version("grafton-ndi"))
        self.assertRegex(ndi.__rust_version__, r"^\d+\.\d+\.\d+$")
        self.assertTrue(Path(ndi.__file__).is_relative_to(sys.prefix))
        self.assertTrue(Path(ndi.__file__).with_name("py.typed").is_file())
        self.assertIsNone(find_spec("numpy"))
        self.assertTrue(all(hasattr(ndi, name) for name in ndi.__all__))

    def test_source_identity(self):
        name = "Studio (Übertragung)"
        first = ndi.Source(name, "ndi://example.test:5912/x")
        copy = ndi.Source(first.name, first.address)
        second = ndi.Source(name, "ndi://example.test:5913/x")
        self.assertEqual(first.port, 5912)
        self.assertIsNone(ndi.Source(name).address)
        self.assertEqual(len({first, copy, second}), 2)
        with self.assertRaises(AttributeError):
            first.name = "Other"
        for args in [("bad\0",), (name, "bad\0")]:
            with self.assertRaises(ValueError):
                ndi.Source(*args)

    def test_arguments_before_selection(self):
        with self.assertRaises(ValueError):
            ndi.Runtime(library_path="untrusted-relative-name")
        with self.assertRaises(ValueError):
            ndi.Runtime(edition="other")
        with self.assertRaisesRegex(ndi.RuntimeLoadError, "NDI_RUNTIME_DIR_V6"):
            ndi.Runtime(library_path=Path.cwd() / "no-such-ndi-library")
        for timeout in (
            10**400,
            -(10**400),
            -0.1,
            float("nan"),
            float("inf"),
            float("-inf"),
            4_294_967.295,
            1e200,
        ):
            with (
                self.subTest(timeout=timeout),
                self.assertRaises(ndi.InvalidTimeoutError),
            ):
                ndi.find_sources(timeout=timeout)
        for flag in (True, False):
            with self.assertRaises(TypeError):
                ndi.find_sources(flag)

    def test_empty_targets_before_runtime_selection(self):
        for target in (ndi.Source(""), ndi.Source("", "")):
            with self.subTest(target=target):
                with self.assertRaisesRegex(ValueError, "None"):
                    ndi.Receiver(target)
                plan = ndi.AsyncReceiver(target)
                with self.assertRaisesRegex(ValueError, "None"):
                    asyncio.run(plan.open())
                self.assertTrue(plan.closed)

    def test_optional_numpy(self):
        frame = ndi.VideoFrame.from_buffer(
            bytes(32), width=4, height=2, pixel_format=ndi.PixelFormat.BGRA
        )
        self.assertNotIn("numpy", sys.modules)
        with self.assertRaises(ModuleNotFoundError):
            frame.to_numpy()
        self.assertEqual(memoryview(frame).nbytes, 32)

    def test_no_installed_runtime(self):
        with self.assertRaisesRegex(ndi.RuntimeLoadError, "NDI_RUNTIME_DIR_V6"):
            ndi.Runtime()
