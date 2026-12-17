# SPDX-License-Identifier: Apache-2.0
"""Replay independent accepted lane prefixes, including reordered delivery."""
import json
from pathlib import Path
import struct
import tempfile
import unittest

from e2e_ssh import ROOT, replay
from verify_vp8 import pictures


def frame(kind, seq, payload):
    return b'RDH1' + bytes((1, kind, 0, 0)) + struct.pack('!II', seq, len(payload)) + payload


def write_stream(directory, lane, packets, partial=b''):
    wire = bytearray()
    index = []
    for at, packet in packets:
        wire.extend(packet)
        index.append(json.dumps(dict(time=at, end=len(wire))) + '\n')
    (directory/f'stream-{lane}.rdh').write_bytes(wire + partial)
    (directory/f'stream-{lane}.jsonl').write_text(''.join(index))


class Captures(unittest.TestCase):
    def test_video_extraction_skips_cancelled_and_unaccepted_fragments(self):
        def fragment(seq, generation, number, offset, data):
            header = struct.pack('!IIIIHHHHHHII', 7, 1, generation, number,
                                 64, 32, 320, 192, 160, 96, 4, offset)
            return (seq, 22, seq, header + data)
        packets = [
            fragment(1, 1, 1, 0, b'\x10a'),
            (2, 23, 2, struct.pack('!III', 7, 1, 1)),
            fragment(3, 2, 1, 0, b'\x10b'),
            fragment(4, 2, 1, 2, b'cd'),
            fragment(5, 2, 2, 0, b'\x11efg'),
            fragment(6, 2, 3, 0, b'\x11h'),
            fragment(7, 2, 3, 2, b'ij'),
        ]
        region = (7, 1, 2, 64, 32, 320, 192, 160, 96)
        self.assertEqual(list(pictures(packets, 6)),
                         [(region, b'\x10bcd'), (region, b'\x11efg')])
        with self.assertRaises(AssertionError):
            list(pictures(packets[:3] + packets[4:], 6))

    def test_draw_is_media_and_becomes_the_next_tiles_xor_base(self):
        for pixel_format, red, green in [('RGB332', b'\xe0', b'\x1c'),
                                          ('RGB565', b'\x00\xf8', b'\xe0\x07')]:
            welcome = frame(2, 0, json.dumps(dict(generation=7, width=320, height=200,
                window_cache_bytes=67108864, pixel_format=pixel_format)).encode())
            scene = frame(12, 1, struct.pack('!II', 1, 1) + struct.pack('!IIiiHHB', 7, 1, 0, 0, 64, 32, 0))
            draw = lambda seq, color: frame(18, seq, struct.pack('!IIHBHHHH', 7, 1, 1, 1, 0, 0, 64, 32) + color + b'\xff')
            delta = frame(13, 3, struct.pack('!IIHHHHB', 7, 1, 0, 0, 64, 32, 2)
                          + bytes(a ^ b for a, b in zip(red, green))*2048)
            with self.subTest(pixel_format=pixel_format), tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='nv-capture-') as tmp:
                directory = Path(tmp)
                write_stream(directory, 0, [(1, welcome), (2, scene), (3, draw(2, red)),
                                            (4, delta), (5, draw(4, b'\xff'*len(red)))])
                canvas = replay(directory, 3, (320, 200), {'0':3})
                self.assertEqual(canvas.windows[7]['raw'], green*2048)
                self.assertEqual(canvas.stats['draw_messages'], 1)

    def test_screen_draw_waits_for_scene_and_is_replaced_after_lane_closure(self):
        for pixel_format, red, green in [('RGB332', b'\xe0', b'\x1c'),
                                          ('RGB565', b'\x00\xf8', b'\xe0\x07')]:
            welcome = frame(2, 0, json.dumps(dict(generation=7, width=320, height=200,
                window_cache_bytes=67108864, pixel_format=pixel_format)).encode())
            scene = frame(12, 1, struct.pack('!II', 1, 1) + struct.pack('!IIiiHHB', 7, 1, 0, 0, 64, 32, 0))
            draw = frame(18, 1, struct.pack('!IIHBHHHH', 7, 1, 1, 1, 0, 0, 64, 32) + red + b'\xff')
            replacement = frame(13, 2, struct.pack('!IIHHHHB', 7, 1, 0, 0, 64, 32, 0) + green*2048)
            with self.subTest(pixel_format=pixel_format), tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='nv-capture-') as tmp:
                directory = Path(tmp)
                write_stream(directory, 0, [(1, welcome), (4, scene),
                                            (5, frame(20, 0, b'{"closed":1}')), (6, replacement)])
                write_stream(directory, 1, [(2, frame(2, 0, b'{"generation":7,"lane":1}')), (3, draw)])
                before = replay(directory, 2, (320, 200), {'0':1, '1':1})
                self.assertEqual(before.windows[7]['raw'], red*2048)
                after = replay(directory, 3, (320, 200), {'0':2, '1':1})
                self.assertEqual(after.windows[7]['raw'], green*2048)

    def test_switch_replay_excludes_unaccepted_old_frames_and_orders_accepted_replacements(self):
        golden = (ROOT/'clients/apple/Tests/RDCoreTests/Fixtures/golden.rdh').read_bytes()
        length = struct.unpack_from('!I', golden, 12)[0]
        welcome = golden[:16+length]
        scene = frame(12, 1, struct.pack('!II', 1, 1) + struct.pack('!IIiiHHB', 7, 1, 0, 0, 64, 32, 0))
        tile = lambda seq, value: frame(13, seq, struct.pack('!IIHHHHB', 7, 1, 0, 0, 64, 32, 0) + bytes([value])*2048)
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='t2-capture-') as tmp:
            directory = Path(tmp)
            write_stream(directory, 0, [(1, welcome), (5, scene)])
            # The old lane is read later by the wrapper, but accepted before the switch.
            write_stream(directory, 1, [(2, frame(2, 0, b'{"generation":7,"lane":1}')),
                         (4, tile(1, 0xe0)), (4.5, tile(2, 0xff))], partial=tile(3, 0xff)[:9])
            write_stream(directory, 2, [(3, frame(2, 0, b'{"generation":7,"lane":2}')), (3.5, tile(1, 0x1c))])
            before = replay(directory, 2, (320, 200), {'0':1, '1':1, '2':0})
            self.assertEqual(before.windows[7]['raw'], bytes([0xe0])*2048)
            after = replay(directory, 3, (320, 200), {'0':1, '1':1, '2':1})
            self.assertEqual(after.windows[7]['raw'], bytes([0x1c])*2048)
            with self.assertRaises(AssertionError):
                replay(directory, 5, (320, 200), {'0':1, '1':3, '2':1})

    def test_lane_closed_replays_the_closed_lanes_accepted_frames_first(self):
        golden = (ROOT/'clients/apple/Tests/RDCoreTests/Fixtures/golden.rdh').read_bytes()
        length = struct.unpack_from('!I', golden, 12)[0]
        welcome = golden[:16+length]
        scene = frame(12, 1, struct.pack('!II', 1, 1) + struct.pack('!IIiiHHB', 7, 1, 0, 0, 64, 32, 0))
        tile = lambda seq, value: frame(13, seq, struct.pack('!IIHHHHB', 7, 1, 0, 0, 64, 32, 0) + bytes([value])*2048)
        with tempfile.TemporaryDirectory(dir=ROOT/'tmp', prefix='t2-capture-') as tmp:
            directory = Path(tmp)
            # LANE and a control replacement were captured before the lane's
            # frame, which the client still accepted (and so applied first).
            write_stream(directory, 0, [(1, welcome), (2, scene),
                         (4, frame(20, 0, b'{"closed":1}')), (4.1, tile(2, 0x1c))])
            write_stream(directory, 1, [(3, frame(2, 0, b'{"generation":7,"lane":1}')), (5, tile(1, 0xe0))])
            canvas = replay(directory, 3, (320, 200), {'0':2, '1':1})
            self.assertEqual(canvas.windows[7]['raw'], bytes([0x1c])*2048)


if __name__ == '__main__':
    unittest.main()
