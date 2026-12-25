"""Installed-wheel ownership probes using only the CPython standard library."""

import ctypes as c
import gc
import unittest
from array import array
from contextlib import contextmanager
from fractions import Fraction

import grafton_ndi as ndi


# The complete Py_buffer structure is in the stable ABI from CPython 3.11.
# See https://docs.python.org/3/c-api/buffer.html for fields and flag semantics.
class PyBuffer(c.Structure):
    _fields_ = [
        ("buf", c.c_void_p),
        ("obj", c.c_void_p),
        ("len", c.c_ssize_t),
        ("itemsize", c.c_ssize_t),
        ("readonly", c.c_int),
        ("ndim", c.c_int),
        ("format", c.c_char_p),
        ("shape", c.POINTER(c.c_ssize_t)),
        ("strides", c.POINTER(c.c_ssize_t)),
        ("suboffsets", c.POINTER(c.c_ssize_t)),
        ("internal", c.c_void_p),
    ]


get_buffer = c.pythonapi.PyObject_GetBuffer
get_buffer.argtypes = [c.py_object, c.POINTER(PyBuffer), c.c_int]
get_buffer.restype = c.c_int
release_buffer = c.pythonapi.PyBuffer_Release
release_buffer.argtypes = [c.POINTER(PyBuffer)]
release_buffer.restype = None

WRITABLE, FORMAT, ND = 1, 4, 8
STRIDES = ND | 0x10
C_CONTIGUOUS = STRIDES | 0x20
F_CONTIGUOUS = STRIDES | 0x40
ANY_CONTIGUOUS = STRIDES | 0x80
FULL_RO = STRIDES | 0x100 | FORMAT


@contextmanager
def export(frame, flags=FULL_RO):
    result = PyBuffer()
    get_buffer(frame, c.byref(result), flags)
    try:
        yield result
    finally:
        release_buffer(c.byref(result))


def video(data, **overrides):
    options = {"width": 4, "height": 2, "pixel_format": ndi.PixelFormat.BGRA}
    return ndi.VideoFrame.from_buffer(data, **(options | overrides))


def audio(data, **overrides):
    options = {"sample_rate": 48_000, "channels": 2, "samples_per_channel": 2}
    return ndi.AudioFrame.from_buffer(data, **(options | overrides))


class Buffers(unittest.TestCase):
    def test_explicit_timecodes(self):
        for factory, data in (
            (video, bytes(32)),
            (audio, array("f", range(4))),
            (ndi.MetadataFrame, "<m/>"),
        ):
            with self.subTest(factory=factory):
                self.assertIsNone(factory(data).timecode)
                self.assertIsNone(factory(data, timecode=None).timecode)
                for ticks in (-(2**63), -1, 0, 2**63 - 2):
                    self.assertEqual(factory(data, timecode=ticks).timecode, ticks)
                with self.assertRaisesRegex(ValueError, "None"):
                    factory(data, timecode=2**63 - 1)
                for ticks in (-(2**63) - 1, 2**63):
                    with self.assertRaises(OverflowError):
                        factory(data, timecode=ticks)
                with self.assertRaises(TypeError):
                    factory(data, timecode=False)

    def test_numeric_arguments_reject_flags(self):
        for key in (
            "width",
            "height",
            "picture_aspect_ratio",
            "line_stride_bytes",
            "frame_rate",
        ):
            with self.subTest(key=key), self.assertRaises(TypeError):
                video(bytes(32), **{key: True})
        samples = array("f", range(4))
        for key in (
            "sample_rate",
            "channels",
            "samples_per_channel",
            "channel_stride_bytes",
        ):
            with self.subTest(key=key), self.assertRaises(TypeError):
                audio(samples, **{key: True})
        with self.assertRaises(TypeError):
            audio(samples).channel(False)

    def test_frame_rate_components(self):
        class Broken:
            @property
            def numerator(self):
                raise LookupError("reading numerator")

        class BadFraction:
            numerator = 1
            denominator = True

        with self.assertRaisesRegex(LookupError, "reading numerator"):
            video(bytes(32), frame_rate=Broken())
        with self.assertRaises(TypeError):
            video(bytes(32), frame_rate=BadFraction())
        for rate in (25, Fraction(60_000, 1001)):
            self.assertEqual(video(bytes(32), frame_rate=rate).frame_rate, rate)

    def test_read_only_flags_and_shared_storage(self):
        frame = video(bytes(range(32)))
        (plane,) = frame.planes
        for owner in (frame, plane, audio(array("f", range(4)))):
            view = memoryview(owner)
            with self.subTest(owner=owner), export(owner) as full:
                self.assertEqual(full.obj, id(owner))
                self.assertEqual(full.readonly, 1)
                self.assertIsNone(full.internal)
                self.assertFalse(full.suboffsets)
                self.assertEqual(full.shape[: full.ndim], list(view.shape))
                self.assertEqual(full.strides[: full.ndim], list(view.strides))
                self.assertEqual(full.format, view.format.encode())
                for flags in (0, FORMAT, ND, STRIDES, C_CONTIGUOUS, ANY_CONTIGUOUS):
                    with self.subTest(flags=flags), export(owner, flags) as other:
                        self.assertEqual(other.buf, full.buf)
                        self.assertEqual(other.len, view.nbytes)
                        self.assertEqual(other.itemsize, view.itemsize)
                        self.assertEqual(other.ndim, view.ndim if flags & ND else 1)
                        self.assertEqual(bool(other.format), bool(flags & FORMAT))
                        self.assertEqual(bool(other.shape), bool(flags & ND))
                        self.assertEqual(
                            bool(other.strides), flags & STRIDES == STRIDES
                        )
                    self.assertIsNone(other.obj)
                for flags in (WRITABLE, FULL_RO | WRITABLE, F_CONTIGUOUS):
                    failed = PyBuffer()
                    with self.assertRaises(BufferError):
                        get_buffer(owner, c.byref(failed), flags)
                    self.assertIsNone(failed.obj)
                self.assertEqual(c.string_at(full.buf, full.len), view.tobytes())
        with export(plane) as part, export(frame) as complete:
            self.assertEqual(part.buf, complete.buf)
        with export(audio(array("f", [1, 2]), channels=1), F_CONTIGUOUS) as mono:
            self.assertEqual(mono.shape[:2], [1, 2])

    def test_active_rows_survive_last_frame_reference(self):
        data = bytearray(range(40))
        expected = bytes(data[:16] + data[20:36])
        frame = video(
            data,
            line_stride_bytes=20,
            frame_rate=Fraction(30000, 1001),
            picture_aspect_ratio=1.5,
            scan=ndi.ScanType.INTERLACED,
            timecode=-99,
            metadata="🎥",
        )
        data[:] = b"\xff" * 40
        self.assertEqual(frame.line_stride_bytes, 16)
        self.assertEqual(frame.frame_rate, Fraction(30000, 1001))
        self.assertEqual(frame.scan, ndi.ScanType.INTERLACED)
        self.assertEqual(frame.picture_aspect_ratio, 1.5)
        self.assertEqual(frame.timecode, -99)
        self.assertIsNone(frame.timestamp)
        self.assertEqual(frame.metadata_status, ndi.MetadataStatus.TEXT)
        self.assertEqual(frame.metadata, "🎥")
        first = memoryview(frame)
        second = memoryview(frame)[1:]
        self.assertEqual(first.shape, (2, 4, 4))
        self.assertEqual(first.strides, (16, 4, 1))
        self.assertEqual(first.nbytes, 32)
        self.assertTrue(first.readonly)
        self.assertEqual(first.tobytes(), expected)
        with self.assertRaises(TypeError):
            first[0, 0, 0] = 1
        del frame
        first.release()
        gc.collect()
        self.assertEqual(second.tobytes(), expected[16:])
        self.assertEqual(second[0, 3, 3], 35)

    def test_actual_four_slot_layouts(self):
        for name, alpha in (
            ("BGRX", False),
            ("BGRA", True),
            ("RGBA", True),
            ("RGBX", False),
        ):
            fmt = getattr(ndi.PixelFormat, name)
            frame = video(bytes(range(32)), pixel_format=fmt)
            self.assertEqual(frame.pixel_format, fmt)
            self.assertEqual(fmt.has_alpha, alpha)
            self.assertEqual(frame.planes[0].packing, getattr(ndi.PlanePacking, name))
            self.assertEqual(memoryview(frame)[1, 3, 3], 31)
            self.assertIsNone(frame.timecode)
            self.assertIsNone(frame.metadata)
            self.assertEqual(frame.metadata_status, ndi.MetadataStatus.ABSENT)

    def test_padded_chroma_order(self):
        data = bytes(range(48))
        frame = video(
            data, height=4, pixel_format=ndi.PixelFormat.I420, line_stride_bytes=8
        )
        with self.assertRaises(ndi.UnsupportedLayoutError):
            memoryview(frame)
        with self.assertRaises(ndi.UnsupportedLayoutError):
            frame.to_numpy()
        y, cb, cr = frame.planes
        self.assertEqual(
            [p.packing for p in (y, cb, cr)],
            [ndi.PlanePacking.LUMA, ndi.PlanePacking.CB, ndi.PlanePacking.CR],
        )
        self.assertEqual(
            (cb.active_row_bytes, cb.row_stride_bytes, cb.row_count), (2, 2, 2)
        )
        self.assertEqual(
            memoryview(y).tobytes(), b"".join(data[i : i + 4] for i in range(0, 32, 8))
        )
        left, right = memoryview(cb), memoryview(cr)
        del frame, y, cb, cr
        gc.collect()
        self.assertEqual(left.tobytes(), bytes([32, 33, 36, 37]))
        self.assertEqual(right.tobytes(), bytes([40, 41, 44, 45]))

    def test_grouped_and_word_samples(self):
        for fmt, size, shapes in [
            (ndi.PixelFormat.UYVY, 16, [(2, 2, 4)]),
            (ndi.PixelFormat.UYVA, 24, [(2, 2, 4), (2, 4)]),
            (ndi.PixelFormat.YV12, 12, [(2, 4), (1, 2), (1, 2)]),
            (ndi.PixelFormat.NA48, 24, [(2, 4)] * 3),
            (ndi.PixelFormat.NA4G, 48, [(2, 4)] * 3),
            (ndi.PixelFormat.NB48, 32, [(2, 4)] * 4),
            (ndi.PixelFormat.NB4G, 64, [(2, 4)] * 4),
            (ndi.PixelFormat.NV12, 12, [(2, 4), (1, 2, 2)]),
            (ndi.PixelFormat.P216, 32, [(2, 4), (2, 2, 2)]),
            (ndi.PixelFormat.PA16, 48, [(2, 4), (2, 2, 2), (2, 4)]),
        ]:
            with self.subTest(fmt=fmt):
                data = bytes(range(size))
                frame = video(data, pixel_format=fmt)
                self.assertEqual(fmt.plane_count, len(shapes))
                views = [memoryview(p) for p in frame.planes]
                self.assertEqual([v.shape for v in views], shapes)
                self.assertEqual(b"".join(v.tobytes() for v in views), data)
                for p, v in zip(frame.planes, views, strict=True):
                    self.assertEqual(p.sample_bits, fmt.sample_bits)
                    self.assertEqual(v.format, "B" if p.sample_bits == 8 else "H")
                    self.assertEqual(p.groups_per_row, v.shape[1])
                    self.assertEqual(v.strides[0], p.active_row_bytes)

    def test_planar_samples(self):
        data = array("f", [0.25, 0.5, 99, -0.25, -0.5])
        frame = audio(data, channel_stride_bytes=12, metadata="", timecode=-1)
        data[0] = 1
        self.assertEqual(frame.sample_rate, 48_000)
        self.assertEqual(frame.channel_stride_bytes, 8)
        self.assertEqual(frame.metadata_status, ndi.MetadataStatus.TEXT)
        self.assertEqual(frame.metadata, "")
        self.assertEqual(frame.timecode, -1)
        self.assertIsNone(frame.timestamp)
        full = memoryview(frame)
        self.assertEqual((full.shape, full.strides, full.format), ((2, 2), (8, 4), "f"))
        with self.assertRaises(IndexError):
            frame.channel(2)
        left, right = frame.channel(0), frame.channel(1)
        del frame
        gc.collect()
        self.assertTrue(left.readonly)
        self.assertEqual(left.tolist(), [0.25, 0.5])
        self.assertEqual(right.tolist(), [-0.25, -0.5])
        self.assertEqual(full.tolist(), [left.tolist(), right.tolist()])
        del left, full
        gc.collect()
        self.assertEqual(right[0], -0.25)

    def test_bad_video(self):
        for options in (
            {"width": 0},
            {"width": 3},
            {"width": 2**32 - 1},
            {"height": 0},
            {"line_stride_bytes": 15},
            {"line_stride_bytes": 2**63},
            {"frame_rate": 0},
            {"picture_aspect_ratio": float("nan")},
        ):
            with self.subTest(options=options), self.assertRaises(ValueError):
                video(bytes(32), **options)
        for size in (39, 41):
            with self.assertRaises(ValueError):
                video(bytes(size), line_stride_bytes=20)
        with self.assertRaises(TypeError):
            video(bytes(32), frame_rate=29.97)
        with self.assertRaises(OverflowError):
            video(bytes(32), width=-1)
        with self.assertRaises(BufferError):
            video(array("b", range(32)))
        with self.assertRaises(BufferError):
            video(memoryview(bytes(64))[::2])

    def test_bad_audio(self):
        for options in (
            {"sample_rate": 0},
            {"channels": 0},
            {"samples_per_channel": 0},
            {"channel_stride_bytes": 4},
            {"channel_stride_bytes": 9},
            {"channel_stride_bytes": 12},
            {"channels": 2**32 - 1},
        ):
            with self.subTest(options=options), self.assertRaises(ValueError):
                audio(array("f", range(4)), **options)
        for data in (
            array("d", range(4)),
            bytes(16),
            memoryview(bytearray(17))[1:].cast("f"),
        ):
            with self.assertRaises(BufferError):
                audio(data)

    def test_metadata(self):
        for text in ("", "<tag>é🎧</tag>"):
            frame = ndi.MetadataFrame(text, timecode=-4321)
            self.assertEqual((frame.text, frame.timecode), (text, -4321))
        for text in ("one\0two", "x" * (4 * 1024 * 1024)):
            with self.assertRaises(ValueError):
                ndi.MetadataFrame(text)
            with self.assertRaises(ValueError):
                video(bytes(32), metadata=text)
            with self.assertRaises(ValueError):
                audio(array("f", range(4)), metadata=text)
