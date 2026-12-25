"""Compile the existing SDK stand-in once and run each case in a fresh process."""

import os
import subprocess
import sys
import time
import unittest
from collections.abc import Callable
from pathlib import Path
from tempfile import TemporaryDirectory

import grafton_ndi as ndi


def await_gate(gate: str | Callable[[], bool]) -> None:
    ready = Path(gate).exists if isinstance(gate, str) else gate
    deadline = time.monotonic() + 5
    while not ready():
        if time.monotonic() >= deadline:
            raise TimeoutError(f"native call did not reach {gate}")
        time.sleep(0.001)


def log() -> list[str]:
    path = Path("calls.log")
    return path.read_text().splitlines() if path.exists() else []


INVALID_WAITS = (
    (False, TypeError),
    (True, TypeError),
    (10**400, ndi.InvalidTimeoutError),
    (-(10**400), ndi.InvalidTimeoutError),
)


def runtime() -> ndi.Runtime:
    return ndi.Runtime(library_path=Path(os.environ["GRAFTON_TEST_RUNTIME"]))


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
                "--cfg",
                "fake_changes",
                "tests/support/fake_runtime.rs",
                "-o",
                library,
            ],
            cwd=root,
            check=True,
        )
        loader = unittest.defaultTestLoader
        tests = loader.discover(str(root / "python" / "tests"), "scripted_*.py")
        if loader.errors or not tests.countTestCases():
            raise RuntimeError(f"scripted test discovery failed {loader.errors}")
        for module in tests:
            for suite in module:
                for case in suite:
                    path = Path(directory) / case.id()
                    path.mkdir()
                    env = dict(
                        os.environ,
                        GRAFTON_TEST_RUNTIME=str(library),
                        GRAFTON_FAKE_NDI_LOG=str(path / "calls.log"),
                        GRAFTON_FAKE_FINDER_CASE="deadline",
                        GRAFTON_FAKE_FINDER_GATE=str(path),
                        GRAFTON_FAKE_CAPTURE_GATE=str(path),
                        GRAFTON_FAKE_CONNECT_GATE=str(path),
                        TOKIO_WORKER_THREADS="2",
                    )
                    if case.id().endswith(".test_queued"):
                        env["GRAFTON_NDI_ASYNC_WORKERS"] = "1"
                    subprocess.run(
                        [sys.executable, "-I", __file__, "-v", case.id()],
                        env=env,
                        cwd=path,
                        timeout=30,
                        check=True,
                    )


if __name__ == "__main__":
    if len(sys.argv) == 1:
        run_isolated()
    else:
        # Import just the test modules. Never add the checkout package to sys.path.
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        unittest.main(module=None)
