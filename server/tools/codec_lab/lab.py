#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Codec lab: bytes each candidate encoding needs for the captured corpus.

    server/tools/codec_lab/lab.py [scenario ...]

A scenario (tmp/codec-lab/corpus/<name>.npz, from capture.py) is a list of
RGB565 frames of one window. Each candidate sends the first frame whole and
then every change, and the table gives its mean bytes per step, by the
step's label. `v1` models the November baseline before scroll copies,
palettes and pattern reuse. `v2` runs the archived Python prototype.
Use the Rust host to measure the production windows-v1 encoder.
"""
import argparse
import ctypes
import json
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np
import zstandard

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(Path(__file__).resolve().parent))
CORPUS = ROOT / 'tmp/codec-lab/corpus'
CW, CH = 64, 32
_lz4 = ctypes.CDLL('liblz4.so.1')


def lz4(data):
    bound = _lz4.LZ4_compressBound(len(data))
    out = ctypes.create_string_buffer(bound)
    return _lz4.LZ4_compress_default(data, out, len(data), bound)


def load(name):
    d = np.load(CORPUS / f'{name}.npz')
    return d['frames'], json.loads(str(d['labels']))


def changed_cells(old, new):
    """(y, x, h, w) of each 64x32 cell that differs; every cell when old is None."""
    h, w = new.shape
    out = []
    for y in range(0, h, CH):
        for x in range(0, w, CW):
            a = new[y:y + CH, x:x + CW]
            if old is None or not np.array_equal(a, old[y:y + CH, x:x + CW]):
                out.append((y, x, a.shape[0], a.shape[1]))
    return out


def raw(a):
    return np.ascontiguousarray(a, '<u2').tobytes()


# --- historical cell baseline -------------------------------------------

def v1(old, new, state):
    """windows-v1: a message per cell, LZ4, the smaller of XOR and replacement."""
    total = 0
    for y, x, h, w in changed_cells(old, new):
        cell = raw(new[y:y + h, x:x + w])
        best = min(len(cell), lz4(cell))
        if old is not None:
            delta = raw(new[y:y + h, x:x + w] ^ old[y:y + h, x:x + w])
            best = min(best, lz4(delta))
        total += 33 + best
    return total


# --- general-purpose back ends -------------------------------------------

class Stream:
    """One zstd context for the attachment, flushed after each update."""

    def __init__(self, level, window=None):
        params = zstandard.ZstdCompressionParameters.from_level(level, **({'window_log': window} if window else {}))
        self.obj = zstandard.ZstdCompressor(compression_params=params).compressobj()

    def send(self, data):
        return len(self.obj.compress(data)) + len(self.obj.flush(zstandard.COMPRESSOBJ_FLUSH_BLOCK))


def packed(cell):
    """A cell as a fill, a palette with packed indices, or raw pixels."""
    colours, index = np.unique(cell, return_inverse=True)
    n = len(colours)
    if n == 1:
        return b'\x00' + raw(colours)
    if n > 16:
        return b'\x05' + raw(cell)
    bits = 1 if n == 2 else 2 if n <= 4 else 4
    index = index.reshape(cell.shape).astype(np.uint8)
    pad = (-cell.shape[1] * bits) % 8 // bits
    if pad:
        index = np.pad(index, ((0, 0), (0, pad)))
    planes = np.unpackbits(index[..., None], axis=2)[..., 8 - bits:]
    return bytes([bits, n]) + raw(colours) + np.packbits(planes.reshape(cell.shape[0], -1), axis=1).tobytes()


def cells(level=3, copy=True, window=23):
    """The simplest redesign: v1's cells, packed, in one message per update
    and one zstd stream, after codec2's scroll detection."""
    import codec2

    def encode(old, new, state):
        s = state.setdefault('stream', Stream(level, window))
        ops = bytearray()
        base = old
        if copy and old is not None:
            base = old.copy()
            for x, y, w, h, dy in codec2.scrolls(old, new):
                base[y:y + h, x:x + w] = base[y - dy:y - dy + h, x:x + w].copy()
                ops += bytes(13)
        for y, x, h, w in changed_cells(base, new):
            ops += bytes(5) + packed(new[y:y + h, x:x + w])
        return 16 + 10 + s.send(bytes(ops)) if ops else 0
    return encode


# --- windows-v2, the reference encoder ------------------------------------

def v2(**options):
    """codec2's real bytes, decoded again and compared with the frame."""
    import codec2
    stream = options.get('stream', 'zstd3w23l')

    def encode(old, new, state):
        if 'encoder' not in state:
            state['encoder'], state['decoder'] = codec2.Encoder(**options), codec2.Decoder(stream)
            state['encoder'].scene(1, *new.shape)
            state['decoder'].scene(1, *new.shape)
            state['stats'] = state['encoder'].stats
        total = 0
        for payload in state['encoder'].update(1, new):
            state['decoder'].update(payload)
            total += 16 + len(payload)
        exact = ~state['decoder'].approximate[1]
        assert np.array_equal(state['decoder'].windows[1][exact], new[exact]), 'the decoded window differs'
        state['stats']['approximate pixels'] = int((~exact).sum())
        return total
    return encode


CANDIDATES = {
    'v1': v1,
    'cells, one zstd stream': cells(),
    'v2': v2(),
    'v2, photos q60': v2(photo=60),
    'v2, photos q50 at half size': v2(photo=50, scale=2),
    'v2 without shapes': v2(shapes=False),
    'v2 without coloured shapes': v2(coloured=False),
    'v2, zstd 1': v2(stream='zstd1w23l'),
    'v2, zstd 1, 1 MiB window': v2(stream='zstd1w20l'),
    'v2 without long matching': v2(stream='zstd3w23'),
    'v2, deflate': v2(stream='deflate6'),
    'v2, no stream': v2(stream='none'),
}
DEFAULT = ['v1', 'cells, one zstd stream', 'v2', 'v2, photos q60']


def run(name, chosen):
    frames, labels = load(name)
    totals = {c: defaultdict(list) for c in chosen}
    states = {c: {} for c in chosen}
    for i, new in enumerate(frames):
        old = frames[i - 1] if i else None
        if old is not None and np.array_equal(old, new):
            continue
        for c in chosen:
            totals[c]['first' if old is None else labels[i]].append(CANDIDATES[c](old, new, states[c]))
    return totals, states


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('scenarios', nargs='*', default=sorted(p.stem for p in CORPUS.glob('*.npz')))
    parser.add_argument('--all', action='store_true', help='every candidate, not only the main four')
    parser.add_argument('--only', help='candidate names, separated by semicolons')
    args = parser.parse_args()
    chosen = args.only.split(';') if args.only else list(CANDIDATES) if args.all else DEFAULT
    for name in args.scenarios:
        totals, states = run(name, chosen)
        steps = list(totals[chosen[0]])
        print(f'\n## {name}\n')
        print('| Candidate | ' + ' | '.join(f'{s} ({len(totals[chosen[0]][s])})' for s in steps) + ' | total |')
        print('| --- |' + ' ---: |' * (len(steps) + 1))
        for c in chosen:
            means = [f'{np.mean(totals[c][s]):,.0f}' for s in steps]
            print(f'| {c} | ' + ' | '.join(means) + f' | {sum(sum(v) for v in totals[c].values()):,.0f} |')
        for c in chosen:
            if 'stats' in states[c]:
                print(f'\n{c}: ' + ', '.join(f'{k} {v:,}' for k, v in states[c]['stats'].items()))
        sys.stdout.flush()


if __name__ == '__main__':
    main()
