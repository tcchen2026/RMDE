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

FIXTURES = Path(__file__).resolve().parents[3] / 'clients/apple/Tests/RDCoreTests/Fixtures'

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
        golden = Path(__file__).resolve().parents[3] / 'clients/desktop/core/tests/support/golden.bgra'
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

    def test_sparse_patch_updates_only_selected_cells_before_an_xor(self):
        codec = Codec()
        canvas = WindowCanvas(320, 200, codec)
        canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, 129, 32, 0)]))
        head = S.TILE_HEAD.pack(1, 1, 0, 0, 129, 32, 8)
        body = bytes([2, 1, 2, 5, 0, 1, 0, 128, 0, 3, 0, 1, 9, 1, 1])
        def packet(raw):
            out = C.create_string_buffer(128)
            n = codec.lz.LZ4_compress_default(raw, out, len(raw), len(out))
            return head + len(raw).to_bytes(4, 'big') + out.raw[:n]
        for bad in [body[:-1], body+b'!', body[:-1]+b'\x02']:
            with self.assertRaises(ValueError):
                canvas.apply_tile(packet(bad))
            self.assertEqual(canvas.windows[1]['seen'], set())
        canvas.apply_tile(packet(body))
        v = canvas.windows[1]
        self.assertEqual(v['seen'], {(0, 0), (128, 0)})
        self.assertEqual(v['raw'][:129], bytes([1])*64 + bytes(64) + b'\x01')
        canvas.apply_tile(S.TILE_HEAD.pack(1, 1, 128, 0, 1, 32, 2) + bytes([3])*32)
        self.assertEqual(v['raw'][128::129], bytes(1 if y in (3, 11) else 2 for y in range(32)))

    def test_shaded_patch_uses_column_order_and_checks_indices_before_writing(self):
        codec = Codec()
        canvas = WindowCanvas(320, 200, codec)
        canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, 3, 2, 0)]))
        head = S.TILE_HEAD.pack(1, 1, 0, 0, 3, 2, 8)
        body = bytes([5, 9, 10, 11, 12, 13, 1, 0, 1, 0, 0, 0, 0, 0, 3, 2, 3, 0, 3, 1, 2, 3, 4])
        def packet(raw):
            return head + len(raw).to_bytes(4, 'big') + bytes([240, len(raw)-15]) + raw
        for bad in [body[:-1], body[:-1]+b'\x00', body[:-1]+b'\x05', body+b'!']:
            with self.assertRaises(ValueError):
                canvas.apply_tile(packet(bad))
            self.assertFalse(canvas.windows[1]['seen'])
        canvas.apply_tile(packet(body))
        self.assertEqual(canvas.windows[1]['raw'], bytes([10, 9, 12, 11, 9, 13]))

    def test_pattern_references_are_read_before_their_sources_are_replaced(self):
        canvas = WindowCanvas(320, 200, Codec())
        canvas.apply_scene(S.encode_scene(1, [(1, 1, 0, 0, 128, 32, 0)]))
        canvas.apply_tile(S.TILE_HEAD.pack(1, 1, 0, 0, 64, 32, 4) + bytes([1, 7]))
        head = S.TILE_HEAD.pack(1, 1, 0, 0, 128, 32, 9)
        # Clear both cells, then place a borrowed 2x1 and a literal 1x1.
        body = bytes([2, 0, 7, 3, 0, 2, 16, 1, 0, 0, 0, 0, 0, 0, 1,
                      0, 0, 1, 0, 2, 4, 0, 0, 0, 16, 1])
        def packet(raw):
            return head + len(raw).to_bytes(4, 'big') + bytes([240, len(raw)-15]) + raw
        v = canvas.windows[1]
        before = bytes(v['raw'])
        for at, value in [(9, 63), (9, 127), (14, 2), (17, 0), (25, 2)]:
            invalid = bytearray(body)
            invalid[at] = value
            with self.assertRaises(ValueError):
                canvas.apply_tile(packet(invalid))
            self.assertEqual(v['raw'], before)
            self.assertEqual(v['seen'], {(0, 0)})
        canvas.apply_tile(packet(body))
        self.assertEqual(v['raw'][:68], bytes(64) + bytes([7, 7, 0, 7]))
        self.assertEqual(v['seen'], {(0, 0), (64, 0)})

if __name__ == '__main__':
    unittest.main()
