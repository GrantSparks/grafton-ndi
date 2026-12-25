"""The identical wheel, with the optional NumPy dependency installed."""

import gc
import sys
import unittest

import numpy as np

import grafton_ndi as ndi
from test_buffers import audio, export, video


class Numpy(unittest.TestCase):
    def test_only_active_pixels_and_independent_copy(self):
        source = np.arange(40, dtype=np.uint8)
        frame = video(source, line_stride_bytes=20)
        view, writable = frame.to_numpy(copy=False), frame.to_numpy(copy=True)
        with export(frame) as raw:
            self.assertEqual(view.ctypes.data, raw.buf)
        source[:] = 99
        self.assertEqual(
            (view.dtype, view.shape, view.strides), (np.uint8, (2, 4, 4), (16, 4, 1))
        )
        self.assertTrue(np.shares_memory(view, np.asarray(memoryview(frame))))
        self.assertTrue(np.shares_memory(view, frame.planes[0].to_numpy()))
        self.assertFalse(np.shares_memory(writable, view))
        self.assertFalse(view.flags.writeable)
        with self.assertRaises(ValueError):
            view.flags.writeable = True
        np.testing.assert_array_equal(view, writable)
        writable[:] = 0
        part = view[:, -1, :]
        del frame, view
        gc.collect()
        np.testing.assert_array_equal(part, [[12, 13, 14, 15], [32, 33, 34, 35]])

    def test_planar_words(self):
        inputs = np.arange(16, dtype=np.uint16)
        frame = video(inputs.view(np.uint8), pixel_format=ndi.PixelFormat.P216)
        y, chroma = [p.to_numpy() for p in frame.planes]
        self.assertEqual(y.dtype, np.uint16)
        self.assertEqual(chroma.strides, (8, 4, 2))
        np.testing.assert_array_equal(chroma[:, :, 1], [[9, 11], [13, 15]])
        self.assertFalse(chroma.flags.writeable)

    def test_interleaved_requires_copy(self):
        source = np.array([[1, 2, 3], [-1, -2, -3]], dtype=np.float32)
        frame = audio(source, samples_per_channel=3)
        source[:] = 0
        planar = frame.to_numpy()
        self.assertEqual(planar.dtype, np.float32)
        self.assertEqual(planar.strides, (12, 4))
        self.assertFalse(planar.flags.writeable)
        with export(frame) as raw:
            self.assertEqual(planar.ctypes.data, raw.buf)
        with self.assertRaises(ValueError):
            frame.to_numpy(interleaved=True)
        copy = frame.to_numpy(copy=True, interleaved=True)
        self.assertTrue(copy.flags.c_contiguous)
        self.assertFalse(np.shares_memory(copy, planar))
        np.testing.assert_array_equal(copy, [[1, -1], [2, -2], [3, -3]])
        copy[:] = 0
        right = planar[1]
        del frame, planar
        gc.collect()
        np.testing.assert_array_equal(right, [-1, -2, -3])

    def test_layout_rejection(self):
        pixels = np.arange(32, dtype=np.uint8).reshape(2, 4, 4)
        frame = video(pixels)
        np.testing.assert_array_equal(pixels, frame.to_numpy())
        with self.assertRaises(ValueError):
            video(pixels.reshape(4, 2, 4))
        for data in (
            pixels[:, ::-1],
            pixels.T,
            np.broadcast_to(pixels[:1], pixels.shape),
            pixels.view(np.uint16),
        ):
            with self.assertRaises(BufferError):
                video(data)
        floats = np.arange(4, dtype=np.float32).reshape(2, 2)
        foreign = ">f4" if sys.byteorder == "little" else "<f4"
        for data in (
            floats.T,
            floats[::-1],
            floats.astype(foreign),
            floats.astype(np.int32),
        ):
            with self.assertRaises(BufferError):
                audio(data)
        with self.assertRaises(ValueError):
            audio(floats.reshape(1, 4))
