#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Reference framing, canonical storage and pixel decoding regressions."""
import base64
import ctypes as C
import json
import random
import unittest
from pathlib import Path
from reference import wire as W, scene_wire as S
from reference.codec import Codec
from reference.window_client import WindowCanvas

ROOT = Path(__file__).resolve().parents[3]
FIXTURES = ROOT / 'clients/apple/Tests/RDCoreTests/Fixtures'
CELLS = ROOT / 'proto/src/cells.hex'
# As proto/src/history.rs writes it.
SLOTS = bytes.fromhex('7db907bb10cd87324b')

def noise(x, y):
    return ((x * 0x9E3779B1 ^ y * 0x85EBCA77) * 0xC2B2AE3D & 0xffffffff) >> 7

def pixel(page, x, y, alpha):
    """A pixel of the pages that proto/src/cells.rs draws in its tests, as canonical bytes."""
    if x >= 70:
        color = x // 5 << 11 | (x+y+page) // 3 % 64 << 5 | noise(x, y) % 3
    else:
        letter = noise(x // 8 + page * 977, y // 14) % 20
        col, row = x % 8, y % 14
        color = 0xffff
        if letter >= 4 and col < 6 and row < 10:
            color = [0xffff]*4 + [0x8c51, 0x4a49, 0x18e3, 0x18e3]
            color = color[noise(col + letter * 8, row + letter) % 8]
    if alpha:
        return color & 0xff, x * 2 & 0xff if y < 9 else 200
    return color.to_bytes(2, 'little')

class Protocol(unittest.TestCase):
    def test_fragmentation_and_coalescing(self):
        rng = random.Random(908)
        expected = [(W.TILE, i + 1, rng.randbytes(rng.randrange(1, 2048))) for i in range(1000)]
        stream = b''.join(W.frame(kind, raw, seq) for kind, seq, raw in expected)
        parser, actual, pos = W.Parser(), [], 0
        while pos < len(stream):
            size = rng.randrange(1, 8192)
            actual.extend(parser.feed(stream[pos:pos + size]))
            pos += size
        self.assertEqual(actual, expected)

    def test_bad_header_and_size(self):
        for args in [(b'FAIL', 1, W.TILE, 0, 1, 0), (W.MAGIC, 2, W.TILE, 0, 1, 0),
                     (W.MAGIC, 1, 255, 0, 1, 0), (W.MAGIC, 1, W.TILE, 0, 1, W.MAX_PAYLOAD + 1),
                     (W.MAGIC, 1, W.TILE, 1, 1, 0)]:
            with self.assertRaises(ValueError): W.Parser().feed(W.HEADER.pack(*args))

    def test_json_object_only(self):
        for raw in [b'[]', b'false', b'1', b'null']:
            with self.assertRaises(ValueError): W.obj(raw)

    def test_lz4_fixtures_and_xor(self):
        codec = Codec()
        cases = json.loads((FIXTURES / 'lz4.json').read_text())
        self.assertEqual(len(cases), 1024)
        for case in cases:
            source = base64.b64decode(case['source'])
            decoded = codec.decompress(base64.b64decode(case['lz4']), len(source))
            self.assertEqual(decoded, source)
            self.assertEqual(codec.xor(codec.xor(source, decoded), source), decoded)
        with self.assertRaises(ValueError): codec.decompress(b'\xff', 4096)
        with self.assertRaises(ValueError): codec.decompress(b'', 4097)

    def test_golden_stream_and_canonical_bases(self):
        canvas = WindowCanvas(320, 200, Codec())
        seq = 0
        for kind, media_seq, data in W.Parser().feed((FIXTURES / 'golden.rdh').read_bytes()):
            if kind == W.WELCOME: continue
            self.assertEqual(media_seq, seq + 1)
            seq = media_seq
            if kind == W.SCENE: canvas.apply_scene(data)
            else: canvas.apply_tile(data)
        raw = {key: bytes(value['raw']) for key, value in canvas.windows.items()}
        canvas.compose()
        self.assertEqual(seq, 16)
        golden = ROOT / 'clients/desktop/core/tests/support/golden.bgra'
        self.assertEqual(canvas.desktop, golden.read_bytes())
        for key, value in canvas.windows.items():
            self.assertEqual(value['raw'], raw[key])
            self.assertEqual(raw[key], (FIXTURES / f'window{key}.raw').read_bytes())

    def test_scene_validation_and_missing_delta_base(self):
        canvas = WindowCanvas(320, 200, Codec())
        entry = (1, 1, 0, 0, 64, 32, 0)
        canvas.apply_scene(S.encode_scene(1, [entry]))
        with self.assertRaises(ValueError):
            canvas.apply_scene(S.encode_scene(2, [entry, entry]))
        self.assertEqual(canvas.revision, 1)
        self.assertEqual(list(canvas.windows), [1])
        with self.assertRaisesRegex(ValueError, 'missing window delta base'):
            canvas.apply_tile(S.TILE_HEAD.pack(1, 1, 0, 0, 64, 32, 2) + bytes(2048))

    def test_rgb565_alpha_max_cell_xor_and_composition_keep_exact_bases(self):
        codec = Codec()
        canvas = WindowCanvas(320, 200, codec, pixel_format='RGB565')
        canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, 64, 32, 1)]))
        raw = bytes((0xff, 0xff, 128))*2048
        compressed = C.create_string_buffer(len(raw)+64)
        codec.lz.LZ4_compress_default.argtypes = [C.c_void_p, C.c_void_p, C.c_int, C.c_int]
        size = codec.lz.LZ4_compress_default(raw, compressed, len(raw), len(compressed))
        self.assertGreater(size, 0)
        canvas.apply_tile(S.TILE_HEAD.pack(1, 1, 0, 0, 64, 32, 1) + compressed.raw[:size])
        self.assertEqual(canvas.windows[1]['raw'], raw)
        self.assertEqual(canvas.windows[1]['bgra'][:4], bytes((128, 128, 128, 128)))
        before = bytes(canvas.windows[1]['raw'])
        canvas.compose()
        self.assertEqual(canvas.windows[1]['raw'], before)
        delta = bytes((0xff, 0x07, 0x7f))*2048
        canvas.apply_tile(S.TILE_HEAD.pack(1, 1, 0, 0, 64, 32, 2) + delta)
        self.assertEqual(canvas.windows[1]['raw'], bytes((0, 0xf8, 255))*2048)
        self.assertEqual(canvas.windows[1]['bgra'][:4], bytes((0, 0, 255, 255)))
        with self.assertRaises(ValueError):
            canvas.apply_tile(S.TILE_HEAD.pack(1, 1, 0, 0, 64, 32, 0) + raw[:-1])
        self.assertEqual(canvas.windows[1]['raw'], bytes((0, 0xf8, 255))*2048)

    def test_rgb565_cache_admission_counts_both_colour_bytes(self):
        canvas = WindowCanvas(320, 200, Codec(), cache_limit=64*32*5, pixel_format='RGB565')
        with self.assertRaisesRegex(ValueError, 'cache limit'):
            canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, 64, 32, 0)]))
        self.assertEqual(canvas.windows, {})
        self.assertEqual(canvas.revision, 0)

    def test_palette_alpha_unaligned_rows_and_invalid_indices(self):
        canvas = WindowCanvas(320, 200, Codec(), pixel_format='RGB565')
        canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, 3, 2, 1)]))
        head = S.TILE_HEAD.pack(1, 1, 0, 0, 3, 2, 4)
        colors = bytes(range(9))
        tile = head + bytes([3]) + colors + bytes([0b00011010, 0b01000000])
        canvas.apply_tile(tile)
        expected = colors + colors[6:] + colors[3:6] + colors[:3]
        self.assertEqual(canvas.windows[1]['raw'], expected)
        for bad in [tile[:-1], tile + b'!', tile[:-1] + b'\xff', head + bytes([17])]:
            with self.assertRaises(ValueError):
                canvas.apply_tile(bad)
            self.assertEqual(canvas.windows[1]['raw'], expected)

    def test_joint_cells_of_the_host_mean_the_same_to_another_decoder(self):
        packets = [bytes.fromhex(line) for line in CELLS.read_text().split()]
        width, height = 131, 45
        places = {(x, y) for x in (0, 64, 128) for y in (0, 32)}
        head = S.TILE_HEAD.pack(1, 1, 0, 0, width, height, 8)
        for pixel_format, alpha in [('RGB565', 0), ('RGB332', 1)]:
            def viewer(packets):
                canvas = WindowCanvas(320, 200, Codec(), pixel_format=pixel_format)
                canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, width, height, alpha)]))
                for packet in packets:
                    canvas.apply_tile(head + packet)
                return canvas, canvas.windows[1]
            canvas, v = viewer([])
            applied = []
            for number in range(2):
                expected = bytes(b for y in range(height) for x in range(width) for b in pixel(number, x, y, alpha))
                while v['raw'] != expected:
                    packet = packets.pop(0)
                    # A packet can't go on from a slot with nothing in it.
                    empty = bytes([packet[0] ^ (0x20 if packet[0] & 8 else 8)]) + packet[1:]
                    for bad in [packet[:1], empty, packet + bytes([1]*6)]:
                        other, w = viewer(applied)
                        with self.assertRaisesRegex(ValueError, 'invalid joint cells'):
                            other.apply_tile(head + bad)
                        self.assertEqual((w['raw'], w['seen']), (v['raw'], v['seen']))
                    canvas.apply_tile(head + packet)
                    applied.append(packet)
                self.assertEqual(v['seen'], places)
        self.assertEqual(packets, [])

    def test_joint_cells_cover_whole_rows_and_learn_only_from_valid_cells(self):
        canvas = WindowCanvas(320, 200, Codec(), pixel_format='RGB565')
        canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, 131, 45, 0)]))
        first, second = [bytes.fromhex(line) for line in CELLS.read_text().split()[:2]]
        for x, y, w, h in [(0, 0, 128, 45), (64, 0, 67, 45), (0, 8, 131, 37), (0, 0, 131, 40), (0, 0, 131, 0), (0, 32, 131, 32)]:
            with self.assertRaisesRegex(ValueError, 'window tile bounds'):
                canvas.apply_tile(S.TILE_HEAD.pack(1, 1, x, y, w, h, 8) + first)
        head = S.TILE_HEAD.pack(1, 1, 0, 0, 131, 45, 8)
        with self.assertRaisesRegex(ValueError, 'invalid joint cells'):
            canvas.apply_tile(head + second)
        self.assertFalse(canvas.windows[1]['seen'])
        # The first packet's cells reach into both rows.
        with self.assertRaisesRegex(ValueError, 'invalid joint cells'):
            canvas.apply_tile(S.TILE_HEAD.pack(1, 1, 0, 0, 131, 32, 8) + first)
        canvas.apply_tile(head + first)
        canvas.apply_tile(head + second)

    def test_kept_cells_come_back_in_any_window_that_has_their_shape(self):
        canvas = WindowCanvas(320, 200, Codec())
        entries = [(1, 1, 0, 0, 70, 96, 0), (2, 1, 0, 0, 134, 96, 0), (3, 1, 0, 0, 70, 96, 1)]
        canvas.apply_scene(S.encode_scene(1, entries))
        colors = {(0, 0): 1, (64, 0): 2, (0, 32): 3, (0, 64): 3, (64, 64): 4}
        for (x, y), color in colors.items():
            canvas.apply_tile(S.TILE_HEAD.pack(1, 1, x, y, min(64, 70-x), 32, 4) + bytes([1, color]))
        head = lambda ident, encoding: S.TILE_HEAD.pack(ident, 1, 0, 0, 134 if ident == 2 else 70, 96, encoding)
        with self.assertRaisesRegex(ValueError, 'no such cell'):
            canvas.apply_tile(head(1, 10) + SLOTS)
        # Two equal cells share the slot 7.
        canvas.apply_tile(head(1, 9) + SLOTS)
        self.assertEqual(sorted(canvas.history), [0, 7, 8, 8191])
        for bad in [SLOTS[:1], SLOTS + bytes([1]*6), b'']:
            with self.assertRaisesRegex(ValueError, 'invalid list'):
                canvas.apply_tile(head(1, 9) + bad)
        canvas.windows[1]['seen'].remove((0, 32))
        with self.assertRaisesRegex(ValueError, 'no pixels'):
            canvas.apply_tile(head(1, 9) + SLOTS)
        # Another width or alpha is another kind of cell.
        for ident in (2, 3):
            with self.assertRaisesRegex(ValueError, 'no such cell'):
                canvas.apply_tile(head(ident, 10) + SLOTS)
        # The cells outlive their window.
        canvas.apply_scene(S.encode_scene(2, [(4, 1, 0, 0, 70, 96, 0)]))
        canvas.apply_tile(head(4, 10) + SLOTS)
        v = canvas.windows[4]
        self.assertEqual(v['seen'], set(colors))
        self.assertEqual(v['raw'], b''.join((bytes([a])*64 + bytes([b])*6)*32 for a, b in [(1, 2), (3, 0), (3, 4)]))

if __name__ == '__main__':
    unittest.main()
