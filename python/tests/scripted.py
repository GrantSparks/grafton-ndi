"""Compile the existing SDK stand-in once and run each case in a fresh process."""

import os
import subprocess
import sys
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

import grafton_ndi as ndi


def await_gate(file: str) -> None:
    deadline = time.monotonic() + 5
    while not Path(file).exists():
        if time.monotonic() >= deadline:
            raise TimeoutError(f"native call did not reach {file}")
        time.sleep(0.001)


def log() -> list[str]:
    path = Path("calls.log")
    return path.read_text().splitlines() if path.exists() else []


def runtime() -> ndi.Runtime:
    return ndi.Runtime(library_path=Path(os.environ["GRAFTON_TEST_RUNTIME"]))


class Discovery(unittest.TestCase):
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


def run_isolated() -> None:
    root = Path(__file__).resolve().parents[2]
    with TemporaryDirectory() as directory:
        library = Path(directory) / "test-runtime.so"
        subprocess.run(
            [
                "rustc",
                "--edition=2021",
                "--crate-type=cdylib",
                "-Cpanic=abort",
                "-Dwarnings",
                "--cfg",
                "fake_objects",
                "--cfg",
                "fake_finder",
                "--cfg",
                "fake_capture",
                "--cfg",
                "fake_blocking_connect",
                "--cfg",
                "fake_source_name",
                "tests/support/fake_runtime.rs",
                "-o",
                library,
            ],
            cwd=root,
            check=True,
        )
        for suite in unittest.defaultTestLoader.loadTestsFromModule(
            sys.modules[__name__]
        ):
            for case in suite:
                path = Path(directory) / case.id()
                path.mkdir()
                env = dict(
                    os.environ,
                    GRAFTON_TEST_RUNTIME=str(library),
                    GRAFTON_FAKE_NDI_LOG=str(path / "calls.log"),
                    GRAFTON_FAKE_FINDER_CASE="deadline",
                    GRAFTON_FAKE_FINDER_GATE=str(path),
                )
                subprocess.run(
                    [
                        sys.executable,
                        "-I",
                        __file__,
                        "-v",
                        case.id().removeprefix("__main__."),
                    ],
                    env=env,
                    cwd=path,
                    timeout=30,
                    check=True,
                )


if __name__ == "__main__":
    if len(sys.argv) == 1:
        run_isolated()
    else:
        unittest.main()
