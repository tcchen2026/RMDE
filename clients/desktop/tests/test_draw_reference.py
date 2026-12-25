# SPDX-License-Identifier: Apache-2.0
"""Checks of the reference painter, and the pictures it shares with the client's tests.

`test_draw_reference.py --write` writes those again after a change to the look."""
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest

import draw_reference
from draw_reference import BOLD, ITALIC, Strike, apply
from e2e_ssh import Codec, ROOT, WindowCanvas
from reference import scene_wire as S, wire as W

SUPPORT = ROOT/'clients/desktop/core/tests/support'
GOLDEN = ROOT/'clients/apple/Tests/RDCoreTests/Fixtures/golden.rdh'


def fill(x, y, w, h, color, alpha=255):
    return struct.pack('!BHHHH', 1, x, y, w, h) + color + bytes((alpha,))


def copy(x, y, w, h, dx, dy):
    return struct.pack('!BHHHHhh', 2, x, y, w, h, dx, dy)


def text(x, y, color, style, value):
    return struct.pack('!Bhh', 3, x, y) + color + struct.pack('!BH', style, len(value.encode())) + value.encode()


def rounded(x, y, w, h, radius, color, alpha):
    return struct.pack('!BHHHHB', 4, x, y, w, h, radius) + color + bytes((alpha,))


def icon(x, y, number, size, color):
    return struct.pack('!BhhBB', 5, x, y, number, size) + color


def draw(window, epoch, *ops, more=False):
    return struct.pack('!IIB', window, epoch, 2*more) + b''.join(ops)


def rgb565(r, g, b):
    return (r >> 3 << 11 | g >> 2 << 5 | b >> 3).to_bytes(2, 'little')


def look_stream():
    """Windows of every kind over each other in a low profile: RGB332 and deep, framed, frosted, moved and partly redrawn."""
    welcome = dict(generation=7, width=320, height=200, render_mode='windows-v1', pixel_format='RGB332',
                   window_tile=[64, 32], window_cache_bytes=96 << 20, max_bps=128000, session_id='look', profile='low',
                   extensions=['profiles-v1', 'draw-v1', S.CHROME, S.GLASS_EXTENSION])
    packets = [W.message(W.WELCOME, welcome)]

    def add(kind, payload):
        packets.append(W.frame(kind, payload, len(packets)))
    white, ink, blue = rgb565(255, 255, 255), rgb565(24, 28, 36), rgb565(49, 109, 239)
    glass = S.ALPHA | S.DEEP
    app = (1, 1, 14, 12, 170, 110, S.FLOATING)
    frame = (2, 1, 90, 40, 160, 32, glass | S.FRAME | S.LIGHT)
    content = (3, 1, 90, 72, 160, 80, S.FLOATING | S.ACTIVE)
    bar = (4, 1, 0, 154, 320, 46, glass | S.DARK)
    menu = (5, 1, 206, 96, 100, 84, glass | S.FLOATING | S.LIGHT)
    add(W.SCENE, S.encode_scene(1, [app, frame, content, bar, menu]))
    # Stripes and squares under the glass.
    add(W.DRAW, draw(1, 1, fill(0, 0, 170, 110, b'\xfc'), *(fill(10*i, 0, 5, 110, bytes((i*13 % 256,))) for i in range(17)),
                 rounded(20, 20, 90, 60, 14, b'\xe0', 255), rounded(60, 40, 90, 60, 255, b'\x1f', 120)))
    add(W.DRAW, draw(2, 1, fill(0, 0, 160, 32, ink, 0), icon(10, 8, 0, 16, ink), icon(130, 6, 3, 20, ink),
                 rounded(40, 6, 60, 20, 6, ink, 30)))
    add(W.DRAW, draw(3, 1, fill(0, 0, 160, 80, b'\xff'), fill(0, 40, 80, 40, b'\x03'), copy(0, 0, 100, 60, 37, 9)))
    parts = [icon(6+38*(i % 8), 4+19*(i//8), i, 32 if i % 3 else 24, white) for i in range(16)]
    add(W.DRAW, draw(4, 1, fill(0, 0, 320, 46, ink, 0), *parts[:8], more=True))
    add(W.DRAW, draw(4, 1, *parts[8:], rounded(150, 4, 100, 38, 7, white, 60)))
    add(W.DRAW, draw(5, 1, fill(0, 0, 100, 84, white, 0), rounded(4, 6, 92, 30, 5, blue, 200), icon(-4, 44, 20, 32, blue),
                 icon(80, 60, 21, 32, ink)))
    # Only part of what lies under the glass changes.
    add(W.DRAW, draw(3, 1, fill(100, 30, 33, 22, b'\xe0')))
    # The framed window hangs over the corner, and loses the focus.
    moved = [(*frame[:2], -30, -12, *frame[4:]), (*content[:2], -30, 20, *content[4:6], S.FLOATING)]
    add(W.SCENE, S.encode_scene(2, [app, bar, *moved, (*menu[:6], menu[6] | S.ACTIVE)]))
    add(W.SCENE, S.encode_scene(3, [*moved, bar, app]))
    return packets


def replay(packets):
    """The canvas after each media frame."""
    canvas = None
    for packet in packets:
        for kind, _, payload in W.Parser().feed(packet):
            if kind == W.WELCOME:
                hello = W.obj(payload)
                canvas = WindowCanvas(hello['width'], hello['height'], Codec(), pixel_format=hello['pixel_format'])
                continue
            {W.SCENE: canvas.apply_scene, W.WINDOW_TILE: canvas.apply_tile, W.DRAW: lambda p: apply(canvas, p)}[kind](payload)
            canvas.compose()
            yield canvas


def fnv(data):
    value = 0xcbf29ce484222325
    for byte in data:
        value = (value ^ byte)*0x100000001b3 & 0xffffffffffffffff
    return value


def pictures():
    """The files the client's tests compare with: the golden stream's picture, and one hash per frame of the look."""
    golden = None
    for golden in replay([GOLDEN.read_bytes()]):
        pass
    look = ''.join(f'{fnv(canvas.desktop):016x}\n' for canvas in replay(look_stream()))
    return {'golden.bgra': bytes(golden.desktop), 'look.rdh': b''.join(look_stream()), 'look.txt': look.encode()}


class DrawReference(unittest.TestCase):
    def canvas(self, pixel_format='RGB332', width=16, height=8, flags=S.ALPHA):
        canvas = WindowCanvas(320, 200, Codec(), pixel_format=pixel_format)
        canvas.apply_scene(S.encode_scene(1, [(7, 1, 0, 0, width, height, flags)]))
        return canvas

    def strike(self):
        """A tiny strike, so what is expected doesn't come from a font: A, and a wide character of 4 bits."""
        data = struct.pack('<4sHHHHII', b'RDF2', 4, 3, 2, 3, 2, 1)
        data += struct.pack('<IIIIII', ord('A'), 0, 1 << 28 | 1 << 24 | ord('中'), 3, ord('中'), ord('中'))
        data += bytes((0b00110000, 0b11011100, 0b11001100)) + bytes.fromhex('ffffffff 80000008 0123cdef')
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='nv-strike-') as tmp:
            path = Path(tmp)/'test.rdf'
            path.write_bytes(data)
            return Strike(path)

    def test_the_clients_pictures_are_current(self):
        for name, data in pictures().items():
            self.assertEqual((SUPPORT/name).read_bytes(), data, f'{name}: see --write')

    def test_text_blends_clips_and_boxes_missing_characters(self):
        font = self.strike()
        self.assertEqual(font.mask('A', 0).tolist(), [[0, 255, 0, 0], [255, 85, 255, 0], [255, 0, 255, 0]])
        self.assertEqual(font.mask('A', BOLD)[0].tolist(), [0, 255, 143, 0])
        self.assertEqual(font.mask('中', 0)[2].tolist(), [0, 17, 34, 51, 204, 221, 238, 255])
        # (9-y)*3/16 of a pixel to the right: one whole and 11, 8, 5 parts.
        self.assertEqual(font.mask('A', ITALIC)[0].tolist(), [0, 0, 80, 175])
        canvas = self.canvas('RGB565', 12, 3)
        black, white = bytes(2), b'\xff\xff'
        apply(canvas, draw(7, 1, fill(0, 0, 12, 3, black, 0), text(-1, 1, white, 0, 'A中')), font)
        raw = canvas.windows[7]['raw']
        shown = [[raw[(y*12+x)*3+2] for x in range(12)] for y in range(3)]
        self.assertEqual(shown, [[0]*12, [255, 0, 0] + [255]*8 + [0], [85, 255, 0, 136] + [0]*6 + [136, 0]])
        self.assertEqual(raw[24*3:25*3], b'\xaa\x52\x55')
        # RGB332 has no shades: a pixel takes the colour from half of it on.
        low = self.canvas('RGB332', 12, 3)
        apply(low, draw(7, 1, fill(0, 0, 12, 3, b'\x00', 0), text(-1, 1, b'\xe0', 0, 'A中')), font)
        raw = low.windows[7]['raw']
        self.assertEqual([raw[(24+x)*2:(24+x)*2+2] for x in (0, 1, 3)], [b'\0\0', b'\xe0\xff', b'\xe0\xff'])

    def test_rounds_icons_and_copies(self):
        canvas = self.canvas('RGB565', 40, 40)
        white = b'\xff\xff'
        apply(canvas, draw(7, 1, fill(0, 0, 40, 40, bytes(2), 0), rounded(2, 3, 30, 20, 6, white, 255)))
        raw = canvas.windows[7]['raw']
        alpha = lambda x, y: raw[(y*40+x)*3+2]
        self.assertEqual([alpha(2, 3), alpha(7, 3), alpha(31, 22)], [0, alpha(3+4-0, 3), 0])
        self.assertEqual({alpha(12, 3), alpha(2, 12), alpha(31, 12)}, {255})
        # Each corner is the same, mirrored.
        for x, y in [(3, 4), (4, 3), (5, 4)]:
            self.assertEqual({alpha(x, y), alpha(33-x, y), alpha(x, 25-y), alpha(33-x, 25-y)}, {alpha(y-1, x+1)})
        before = bytes(raw)
        apply(canvas, draw(7, 1, copy(0, 0, 40, 30, 1, 2)))
        self.assertEqual(raw[(2*40+1)*3:(3*40)*3], before[:39*3])
        ink, mask = draw_reference.icons()[16][0][0]
        self.assertIsNone(ink)
        apply(canvas, draw(7, 1, fill(0, 0, 40, 40, bytes(2), 0), icon(-3, 20, 0, 16, white), icon(0, 0, 200, 16, white),
                           icon(0, 0, 0, 17, white)))
        self.assertEqual([[alpha(x, y) for x in range(13)] for y in range(20, 36)], mask[:, 3:].tolist())
        self.assertEqual(sum(raw[:20*40*3]), 0, 'unknown icons and sizes draw nothing')

    def test_bad_input_changes_nothing(self):
        for pixel_format, color in [('RGB332', b'\xe0'), ('RGB565', b'\x34\x12')]:
            canvas = self.canvas(pixel_format)
            window, before = canvas.windows[7], bytes(canvas.windows[7]['raw'])
            ops = [fill(0, 0, 16, 8, color), rounded(1, 1, 5, 5, 2, color, 9), text(1, 1, color, 0, 'x')]
            packed = draw(7, 1, *ops)
            ends = [9+sum(map(len, ops[:i])) for i in range(4)]
            for end in range(len(packed)):
                if end in ends[1:]:
                    continue
                with self.subTest(end=end), self.assertRaises((ValueError, struct.error)):
                    apply(canvas, packed[:end])
            for bad in [draw(7, 1, ops[0], b'\xff'), draw(7, 2, ops[0]), draw(7, 1, fill(0, 0, 0, 1, color)),
                        packed[:8] + b'\x04' + packed[9:], draw(7, 1, text(0, 0, color, 4, 'x'))]:
                with self.assertRaises((ValueError, struct.error)):
                    apply(canvas, bad)
            self.assertEqual(window['raw'], before)
            apply(canvas, packed, self.strike())
            self.assertNotEqual(window['raw'], before)

    def test_a_packed_draw_is_the_xor_base_of_the_next_tile(self):
        canvas = self.canvas('RGB565')
        fills = fill(0, 0, 16, 8, b'\x34\x12', 128)
        # LZ4 literals only: 15 in the token, then the rest.
        packed = bytes((0xf0, len(fills)*2-15)) + fills*2
        apply(canvas, struct.pack('!IIBI', 7, 1, 1, len(fills)*2) + packed)
        self.assertEqual(canvas.windows[7]['raw'], b'\x34\x12\x80'*128)
        delta = bytes((0xff, 0, 0))*128
        canvas.apply_tile(S.TILE_HEAD.pack(7, 1, 0, 0, 16, 8, 2) + delta)
        self.assertEqual(canvas.windows[7]['raw'], b'\xcb\x12\x80'*128)


if __name__ == '__main__':
    if '--write' in sys.argv:
        for name, data in pictures().items():
            (SUPPORT/name).write_bytes(data)
    else:
        unittest.main()
