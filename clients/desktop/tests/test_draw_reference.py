# SPDX-License-Identifier: Apache-2.0
"""DRAW oracle checks independent of the Rust painter and decoder."""
from pathlib import Path
import struct
import tempfile
import unittest
from types import SimpleNamespace

from draw_reference import Strike, apply
from e2e_ssh import Codec, ROOT, WindowCanvas


class DrawReference(unittest.TestCase):
    def canvas(self):
        canvas = WindowCanvas(320, 200, Codec(), 67108864)
        canvas.apply_scene(struct.pack('!II', 1, 1) + struct.pack('!IIiiHHB', 7, 1, 0, 0, 16, 8, 1))
        return canvas

    def test_clipped_ascii_wide_and_missing_glyphs_preserve_alpha(self):
        # A tiny strike makes the expected ink locations independent of font rasterization.
        data = struct.pack('<4sHHHHII', b'RDF1', 4, 6, 5, 6, 2, 1)
        data += struct.pack('<IIIIII', ord('A'), 0, 0x1000000 | ord('中'), 6, ord('中'), ord('中'))
        data += bytes((0x60, 0x90, 0xf0, 0x90, 0x90, 0, 0xfe, 0x92, 0x92, 0xfe, 0x10, 0x10))
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='nv-strike-') as tmp:
            path = Path(tmp)/'test.rdf'
            path.write_bytes(data)
            font = Strike(path)
        canvas = self.canvas()
        fill = struct.pack('!BHHHHBB', 1, 0, 0, 16, 8, 0, 255)
        text = 'A中?'.encode()
        draw = struct.pack('!BhhBBH', 3, -2, -1, 0xe0, 128, len(text)) + text
        apply(canvas, struct.pack('!IIH', 7, 1, 2) + fill + draw, font)
        ink = [(1, 2, 5, 8), (0, 1, 2, 5, 8, 11, 12), tuple(range(1, 9)) + (11, 12), (1, 5), (5,), (), (), ()]
        expected = bytearray(bytes((0, 255))*128)
        for y, columns in enumerate(ink):
            for x in columns:
                expected[(y*16+x)*2:(y*16+x)*2+2] = bytes((0xe0, 128))
        self.assertEqual(canvas.windows[7]['raw'], expected)
        self.assertEqual(canvas.windows[7]['bgra'][4:8], bytes((0, 0, 128, 128)))

        copy = struct.pack('!BHHHHhh', 2, 0, 0, 14, 5, 1, 1)
        before = bytes(expected)
        for y in range(1, 6):
            expected[(y*16+1)*2:(y*16+15)*2] = before[((y-1)*16)*2:((y-1)*16+14)*2]
        apply(canvas, struct.pack('!IIH', 7, 1, 1) + copy, font)
        self.assertEqual(canvas.windows[7]['raw'], expected)

    def test_bad_second_command_does_not_apply_the_first(self):
        canvas = self.canvas()
        before = bytes(canvas.windows[7]['raw'])
        fill = struct.pack('!BHHHHBB', 1, 0, 0, 16, 8, 0xe0, 255)
        with self.assertRaises(ValueError):
            apply(canvas, struct.pack('!IIH', 7, 1, 2) + fill + b'\xff')
        self.assertEqual(canvas.windows[7]['raw'], before)

    def test_rgb565_draw_then_xor_preserves_colour_and_alpha(self):
        canvas = WindowCanvas(320, 200, Codec(), pixel_format='RGB565')
        canvas.apply_scene(struct.pack('!II', 1, 1) + struct.pack('!IIiiHHB', 7, 1, 0, 0, 16, 8, 1))
        fill = struct.pack('!BHHHH', 1, 0, 0, 16, 8) + bytes((0x34, 0x12, 128))
        text = struct.pack('!Bhh', 3, 1, 1) + bytes((0, 0xf8, 200, 0, 1)) + b'X'
        font = SimpleNamespace(width=2, height=2, cells=lambda c: 1,
                               glyphs={ord('X'): (1, bytes((0x80, 0x40)))})
        payload = struct.pack('!IIH', 7, 1, 2) + fill + text
        before = bytes(canvas.windows[7]['raw'])
        for end in range(len(payload)):
            with self.subTest(end=end), self.assertRaises((ValueError, IndexError, struct.error)):
                apply(canvas, payload[:end], font)
            self.assertEqual(canvas.windows[7]['raw'], before)
        apply(canvas, payload, font)
        expected = bytearray(bytes((0x34, 0x12, 128))*128)
        for x, y in [(1, 1), (2, 2)]:
            expected[(y*16+x)*3:(y*16+x)*3+3] = bytes((0, 0xf8, 200))
        self.assertEqual(canvas.windows[7]['raw'], expected)
        self.assertEqual(canvas.windows[7]['bgra'][68:72], bytes((0, 0, 200, 200)))
        delta = bytes((0xff, 0, 0))*128
        canvas.apply_tile(struct.pack('!IIHHHHB', 7, 1, 0, 0, 16, 8, 2) + delta)
        self.assertEqual(canvas.windows[7]['raw'], bytes(a ^ b for a, b in zip(expected, delta)))


if __name__ == '__main__':
    unittest.main()
