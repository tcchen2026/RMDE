#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Reassemble W6 captures and independently decode every complete VP8 frame."""
import argparse
from itertools import groupby
import json
from pathlib import Path
import struct
import subprocess

from capture import streams, VP8_DATA, VP8_END


def pictures(packets, through):
    """Read the accepted prefix of a lane, including any warm-up keyframe."""
    region = None
    partial = bytearray()
    for _, kind, sequence, data in packets:
        if sequence > through:
            break
        if kind == VP8_END:
            assert region and struct.unpack('!III', data) == region[:3]
            region = None
            partial.clear()
        if kind != VP8_DATA:
            continue
        window, epoch, generation, number, x, y, w, h, cw, ch, length, offset = struct.unpack_from(
            '!IIIIHHHHHHII', data)
        current = (window, epoch, generation, x, y, w, h, cw, ch)
        if region is None:
            region = current
            expected = 1
        assert current == region and number == expected
        if not partial:
            total = length
        assert 0 < length == total <= 4 * 1024 * 1024
        assert offset == len(partial) and len(data) > 36
        partial.extend(data[36:])
        assert len(partial) <= length
        if len(partial) == length:
            assert number > 1 or partial[0] & 1 == 0, 'missing VP8 keyframe'
            yield region, bytes(partial)
            expected += 1
            partial.clear()
    # The final ACK can be for a non-final fragment. Never pad a partial frame.


def decode(region, frames):
    # IVF supplies boundaries and nominal timestamps only.
    ivf = bytearray(struct.pack('<4sHH4sHHIIII', b'DKIF', 0, 32, b'VP80',
                              *region[-2:], 24, 1, len(frames), 0))
    for index, frame in enumerate(frames):
        ivf.extend(struct.pack('<IQ', len(frame), index))
        ivf.extend(frame)
    result = subprocess.run(['ffmpeg', '-nostdin', '-v', 'error', '-xerror',
                             '-threads', '1', '-f', 'ivf', '-c:v', 'vp8', '-i', 'pipe:0',
                             '-f', 'framecrc', 'pipe:1'], input=ivf, stdout=subprocess.PIPE, check=True)
    assert sum(not line.startswith(b'#') for line in result.stdout.splitlines()) == len(frames)


def verify(path):
    run = json.loads(path.read_text())
    end = run['delivered']['end_sequences']
    count = 0
    seen = set()
    for lane, packets in streams(Path(run['capture'])).items():
        for region, items in groupby(pictures(packets, end.get(str(lane), 0)), key=lambda p: p[0]):
            assert region[2] not in seen, 'reused generation or changed lane'
            seen.add(region[2])
            frames = [data for _, data in items]
            decode(region, frames)
            count += len(frames)
            print(f'Lane {lane}, generation {region[2]}, window {region[0]}, '
                  f'{region[5]}x{region[6]} at ({region[3]}, {region[4]}), '
                  f'coded {region[7]}x{region[8]}, {len(frames)} frames')
    assert count and count >= run['delivered']['video_frames'], 'missing video frames'
    print(f'{path} decoded {count} VP8 frames including warm-up')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('results', nargs='+', type=Path, metavar='W6.json')
    for result in parser.parse_args().results:
        verify(result)
