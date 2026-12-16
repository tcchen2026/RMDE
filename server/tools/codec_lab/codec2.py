#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""windows-v2 pixels: a reference encoder and decoder for UPDATE, as
server/docs/WINDOW_PROTOCOL_V2.md specifies it. Slow and plain: the lab
measures with it, and the Rust implementations are checked against it.
Windows with alpha are not in it yet.

A window is an array of RGB565 pixels. An UPDATE is a list of operations
that rebuild part of it from what the viewer already has:

    FILL    a rectangle of one colour
    COPY    a rectangle from elsewhere in the window (a scroll)
    SHAPE   teaches the viewer a small shape: a 1-bit mask, alone or with
            a colour for each of its pixels
    STAMP   draws known shapes; a bare mask takes the run's colour
    PIXELS  a rectangle of pixels, through a palette when it has few colours
    PHOTO   a rectangle as a JPEG, approximate until something replaces it

Every UPDATE of a lane passes through that lane's one zstd stream.

The decoder is the specification's. The encoder is one way to choose
operations; any list that rebuilds the window is as valid. Run this file
for a self-check, or with `--golden FILE` to write a stream that other
decoders are checked against.
"""
import hashlib
import io
import zlib
from collections import defaultdict

import cv2
import numpy as np
import zstandard
from PIL import Image

FILL, COPY, SHAPE, STAMP, PIXELS, PHOTO = 1, 2, 3, 4, 5, 6
GREY = 0xDEFB               # a window's pixels before anything is drawn
SHAPES = 8192               # numbers in a lane's table
SHAPE_MAX = 64              # a shape's longest side
SHAPE_AREA = 1024           # and its width times its height
PIXELS_MAX = 16384          # pixels in one PIXELS
PHOTO_MAX = 1 << 20         # pixels one PHOTO covers,
PHOTO_BYTES = 65536         # and the bytes of its image
UPDATE_MAX = 131072         # an UPDATE's bytes once decoded; the host stops at 130000
AREA = 8                    # an UPDATE's rectangles cover at most this many times its window
JPEG = 1

# The encoder's own choices.
CW, CH = 64, 32             # the host's cells
GROUND_REACH = 24           # how far a flat pixel's colour counts as the ground
RULE = 24                   # a run of ink this long is a FILL, not part of a shape
SPLIT = 20                  # a component wider than this is cut at its thinnest columns
TALL = 48                   # a taller component goes as pixels (20 x 48 is within a shape's area)
PHOTO_COLOURS = 96          # a cell with more colours is photo-like,
PHOTO_FLAT = 0.25           # unless this much of it is flat ground
PHOTO_TILE = 512, 128       # a PHOTO's largest width and height
BUDGET = 65536              # an UPDATE's operations, before compression


# --- bytes ----------------------------------------------------------------

def uv(n):
    """An unsigned LEB128 integer."""
    out = bytearray()
    while True:
        out.append(n & 0x7f | (0x80 if n > 0x7f else 0))
        n >>= 7
        if not n:
            return bytes(out)


def sv(n):
    """A signed integer, zigzag: 0, -1, 1, -2 are 0, 1, 2, 3."""
    return uv(n << 1 if n >= 0 else (-n << 1) - 1)


class Reader:
    def __init__(self, data):
        self.data, self.at = data, 0

    def more(self):
        return self.at < len(self.data)

    def take(self, n):
        if self.at + n > len(self.data):
            raise ValueError('short UPDATE')
        self.at += n
        return self.data[self.at - n:self.at]

    def u8(self):
        return self.take(1)[0]

    def colour(self):
        return int.from_bytes(self.take(2), 'little')

    def uv(self):
        n = shift = 0
        while True:
            b = self.u8()
            n |= (b & 0x7f) << shift
            shift += 7
            if not b & 0x80:
                if n >> 32:
                    raise ValueError('integer above 2^32 - 1')
                return n
            if shift > 28:
                raise ValueError('long integer')

    def sv(self):
        n = self.uv()
        return n >> 1 if not n & 1 else -(n + 1 >> 1)


def colours(a):
    return np.ascontiguousarray(a, '<u2').tobytes()


def pack(index, bits):
    """Rows of `bits`-bit numbers, most significant first, each row padded to a byte."""
    planes = np.unpackbits(index.astype(np.uint8)[..., None], axis=2)[..., 8 - bits:]
    return np.packbits(planes.reshape(index.shape[0], -1), axis=1).tobytes()


def unpack(data, h, w, bits):
    row = (w * bits + 7) // 8
    planes = np.unpackbits(np.frombuffer(data, np.uint8).reshape(h, row), axis=1)[:, :w * bits].reshape(h, w, bits)
    return np.packbits(np.pad(planes, ((0, 0), (0, 0), (8 - bits, 0))), axis=2)[..., 0]


def depth(n):
    """Bits for an index into a palette of n colours."""
    return 1 if n <= 2 else 2 if n <= 4 else 4 if n <= 16 else 8


def pixel_bytes(block):
    """n - 1, n colours and packed indices; or 255 and the pixels, for more than 255 colours."""
    palette, index = np.unique(block, return_inverse=True)
    if len(palette) > 255:
        return b'\xff' + colours(block)
    return bytes([len(palette) - 1]) + colours(palette) + pack(index.reshape(block.shape), depth(len(palette)))


def read_pixels(r, h, w):
    n = r.u8()
    if n == 255:
        return np.frombuffer(r.take(h * w * 2), '<u2').reshape(h, w)
    palette = np.frombuffer(r.take((n + 1) * 2), '<u2')
    bits = depth(n + 1)
    index = unpack(r.take((w * bits + 7) // 8 * h), h, w, bits)
    if index.max() > n:
        raise ValueError('index beyond the palette')
    return palette[index]


def to565(rgb):
    """Each channel to its nearest level, as the host's capture rounds."""
    r, g, b = (rgb[..., i].astype(np.uint32) for i in range(3))
    return ((((r * 31 + 127) // 255) << 11) | (((g * 63 + 127) // 255) << 5) | ((b * 31 + 127) // 255)).astype(np.uint16)


def to888(p):
    r, g, b = p >> 11, p >> 5 & 63, p & 31
    return np.stack([r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2], -1).astype(np.uint8)


def resized(pixels, h, w, fill=GREY):
    """A window's pixels at a new size: kept from the top left, grey beyond."""
    out = np.full((h, w), fill, pixels.dtype)
    keep = pixels[:h, :w]
    out[:keep.shape[0], :keep.shape[1]] = keep
    return out


class Stream:
    """A lane's compressor or decompressor: one context, flushed after each message.
    `zstd3w23l` is zstd level 3 with a window of 2^23 bytes and long-distance
    matching, which finds a page again megabytes later. The others are for comparison."""

    def __init__(self, kind='zstd3w23l', decode=False):
        self.kind = kind
        if kind.startswith('zstd'):
            level, _, window = kind[4:].partition('w')
            long = window.endswith('l')
            params = zstandard.ZstdCompressionParameters.from_level(int(level), window_log=int(window.rstrip('l') or 23),
                                                                    enable_ldm=long)
            self.obj = (zstandard.ZstdDecompressor(max_window_size=1 << 23).decompressobj() if decode else
                        zstandard.ZstdCompressor(compression_params=params).compressobj())
        elif kind.startswith('deflate'):
            self.obj = zlib.decompressobj(-15) if decode else zlib.compressobj(int(kind[7:]), zlib.DEFLATED, -15)
        else:
            self.obj = None

    def send(self, data):
        if self.obj is None:
            return data
        if self.kind.startswith('zstd'):
            return self.obj.compress(data) + self.obj.flush(zstandard.COMPRESSOBJ_FLUSH_BLOCK)
        return self.obj.compress(data) + self.obj.flush(zlib.Z_SYNC_FLUSH)

    def receive(self, data):
        # A viewer must stop at UPDATE_MAX + 1 bytes. python-zstandard can't,
        # so this reference inflates first and checks after.
        if self.obj is None:
            return data
        if self.kind.startswith('zstd'):
            return self.obj.decompress(data)
        return self.obj.decompress(data, UPDATE_MAX + 1)


# --- decoder --------------------------------------------------------------

class Decoder:
    """One lane's viewer side: its stream, its shapes, and the windows it draws into."""

    def __init__(self, stream='zstd3w23l'):
        self.stream = Stream(stream, decode=True)
        self.shapes = {}
        self.windows = {}
        self.epochs = {}
        self.approximate = {}   # for tests; a viewer needn't know

    def scene(self, window, h, w):
        """A SCENE that gives the window this size: new, or a new epoch."""
        self.windows[window] = resized(self.windows.get(window, np.zeros((0, 0), np.uint16)), h, w)
        self.approximate[window] = resized(self.approximate.get(window, np.zeros((0, 0), bool)), h, w, False)
        self.epochs[window] = self.epochs.get(window, 0) + 1

    def update(self, payload):
        data = self.stream.receive(payload)
        if len(data) > UPDATE_MAX:
            raise ValueError('UPDATE too large')
        r = Reader(data)
        if r.uv() != len(data) - r.at:
            raise ValueError('the piece is not one whole UPDATE')
        window, epoch, flags = r.uv(), r.uv(), r.u8()
        if flags:
            raise ValueError('alpha is not in the reference')
        # A window that is gone, or an older epoch, takes nothing, but the
        # lane keeps the shapes. (A viewer holds an UPDATE that is ahead of
        # its SCENE; this reference is always given the SCENE first.)
        live = self.epochs.get(window) == epoch
        canvas, rough = (self.windows[window], self.approximate[window]) if live else (None, None)
        H, W = canvas.shape if live else (0, 0)
        room = AREA * H * W

        def rect():
            nonlocal room
            x, y, w, h = r.uv(), r.uv(), r.uv(), r.uv()
            if live:
                if not (w and h and x + w <= W and y + h <= H):
                    raise ValueError('rectangle outside the window')
                room -= w * h
                if room < 0:
                    raise ValueError('the rectangles cover too much')
            return x, y, w, h
        while r.more():
            op = r.u8()
            if op == FILL:
                x, y, w, h = rect()
                colour = r.colour()
                if live:
                    canvas[y:y + h, x:x + w] = colour
                    rough[y:y + h, x:x + w] = False
            elif op == COPY:
                x, y, w, h = rect()
                sx, sy = r.uv(), r.uv()
                if live:
                    if sx + w > W or sy + h > H:
                        raise ValueError('COPY source outside the window')
                    canvas[y:y + h, x:x + w] = canvas[sy:sy + h, sx:sx + w].copy()
                    rough[y:y + h, x:x + w] = rough[sy:sy + h, sx:sx + w].copy()
            elif op == SHAPE:
                number, w, h, kind = r.uv(), r.u8(), r.u8(), r.u8()
                if not (number < SHAPES and 0 < w <= SHAPE_MAX and 0 < h <= SHAPE_MAX and w * h <= SHAPE_AREA and kind < 2):
                    raise ValueError('bad SHAPE')
                mask = unpack(r.take((w + 7) // 8 * h), h, w, 1).astype(bool)
                if not mask.any():
                    raise ValueError('an empty SHAPE')
                pixels = None
                if kind:
                    pixels = np.zeros((h, w), np.uint16)
                    pixels[mask] = read_pixels(r, 1, int(mask.sum()))[0]
                self.shapes[number] = (mask, pixels)
            elif op == STAMP:
                x, y, colour, count = r.uv(), r.uv(), r.colour(), r.uv()
                for _ in range(count):
                    number = r.uv()
                    x += r.sv()
                    bottom = y + r.sv()
                    if number not in self.shapes:
                        raise ValueError('STAMP of an unknown shape')
                    mask, pixels = self.shapes[number]
                    h, w = mask.shape
                    if live:
                        if not (0 <= x and x + w <= W and h <= bottom <= H):
                            raise ValueError('STAMP outside the window')
                        view = canvas[bottom - h:bottom, x:x + w]
                        view[mask] = colour if pixels is None else pixels[mask]
                        rough[bottom - h:bottom, x:x + w][mask] = False
                    x += w
            elif op == PIXELS:
                x, y, w, h = rect()
                if w * h > PIXELS_MAX:
                    raise ValueError('PIXELS too large')
                pixels = read_pixels(r, h, w)
                if live:
                    canvas[y:y + h, x:x + w] = pixels
                    rough[y:y + h, x:x + w] = False
            elif op == PHOTO:
                x, y, w, h = rect()
                scale, codec = r.u8(), r.u8()
                data = r.take(r.uv())
                if scale not in (1, 2, 4) or codec != JPEG or w * h > PHOTO_MAX or len(data) > PHOTO_BYTES:
                    raise ValueError('bad PHOTO')
                if live:
                    # Checked from the image's header, before any decoding.
                    image = Image.open(io.BytesIO(data))
                    if (image.format != 'JPEG' or image.info.get('progressive') or image.mode not in ('L', 'RGB')
                            or image.size != (-(-w // scale), -(-h // scale))):
                        raise ValueError('PHOTO is not a baseline JPEG of its size')
                    image = image.convert('RGB').resize((w, h), Image.BILINEAR)
                    canvas[y:y + h, x:x + w] = to565(np.asarray(image))
                    rough[y:y + h, x:x + w] = True
            else:
                raise ValueError(f'unknown operation {op}')


# --- encoder --------------------------------------------------------------

def row_hashes(a):
    weights = np.arange(a.shape[1], dtype=np.uint64) * np.uint64(0x9E3779B97F4A7C15) + np.uint64(0x632BE59BD9B4E019)
    return (a.astype(np.uint64) * weights).sum(axis=1, dtype=np.uint64)


def scrolls(old, new):
    """Rectangles (x, y, w, h, dy) whose pixels are old's from dy rows up:
    one vertical shift, voted by the changed rows of each 64-pixel band."""
    h, w = new.shape
    diff = old != new
    votes, bands = defaultdict(int), {}
    for x in range(0, w, CW):
        if not diff[:, x:x + CW].any():
            continue
        ho, hn = row_hashes(old[:, x:x + CW]), row_hashes(new[:, x:x + CW])
        plain = (new[:, x:x + CW] == new[:, x:x + 1]).all(axis=1)
        where = defaultdict(list)
        for y in range(h):
            where[int(ho[y])].append(y)
        for y in np.flatnonzero(~plain & (ho != hn)):
            for source in where.get(int(hn[y]), ())[:8]:
                votes[int(y) - source] += 1
        bands[x] = ho, hn
    votes.pop(0, None)
    if not votes:
        return []
    dy = max(votes, key=votes.get)
    ys = np.arange(max(0, dy), min(h, h + dy))
    # A scroll fixes much of what changed; less is a chance likeness, and
    # its copies would only cut the rest into pieces.
    changed = sum(int((ho != hn).sum()) for ho, hn in bands.values())
    fixes = sum(int(((hn[ys] == ho[ys - dy]) & (hn[ys] != ho[ys])).sum()) for ho, hn in bands.values())
    if votes[dy] < 8 or fixes * 3 < changed:
        return []
    runs = []
    for x, (ho, hn) in bands.items():
        # Rows the shift gets right, in runs that fix at least 8 changed rows.
        same = hn[ys] == ho[ys - dy]
        fixed = same & (hn[ys] != ho[ys])
        edges = np.flatnonzero(np.diff(np.concatenate(([0], same.view(np.int8), [0]))))
        for a, b in zip(edges[::2], edges[1::2]):
            rows = np.flatnonzero(fixed[a:b])
            if len(rows) >= 8:
                runs.append((int(ys[a + rows[0]]), int(ys[a + rows[-1]]) + 1, x))
    out = []
    for y0, y1, x in sorted(runs):
        width = min(CW, w - x)
        if out and out[-1][1] == y0 and out[-1][3] == y1 - y0 and out[-1][0] + out[-1][2] == x:
            out[-1] = (out[-1][0], y0, out[-1][2] + width, y1 - y0, dy)
        else:
            out.append((x, y0, width, y1 - y0, dy))
    # Each copy reads rows that no earlier one has written.
    return sorted(out, key=lambda c: c[1], reverse=dy > 0)


def run_lengths(a):
    """For each pixel, the length of the run of equal pixels in its row."""
    change = np.ones(a.shape, bool)
    change[:, 1:] = a[:, 1:] != a[:, :-1]
    runs = np.cumsum(change.ravel()) - 1
    return np.bincount(runs)[runs].reshape(a.shape)


def bands(lo, hi):
    """Runs (start, end, colour) along an axis whose lines each hold one
    colour (lo == hi) or none (lo > hi); None if a line holds two."""
    if (lo < hi).any():
        return None
    out = []
    for i, (a, b) in enumerate(zip(lo, hi)):
        colour = int(a) if a == b else None
        if out and (colour is None or out[-1][2] in (None, colour)):
            out[-1] = (out[-1][0], i + 1, out[-1][2] if colour is None else colour)
        else:
            out.append((i, i + 1, colour))
    return out


def ground_rects(block, ink):
    """FILLs (x, y, w, h, colour) that paint the block's ground; what they
    put under the ink doesn't matter. None if rows and columns can't split it."""
    lo, hi = np.where(ink, 0xffff, block), np.where(ink, 0, block)
    rows = bands(lo.min(axis=1), hi.max(axis=1))
    if rows is not None:
        return [(0, a, block.shape[1], b - a, c) for a, b, c in rows if c is not None]
    # Rows of two colours: split the block where its rows change, then by columns.
    out = []
    mixed = lo.min(axis=1) < hi.max(axis=1)
    edges = np.flatnonzero(np.diff(np.concatenate(([0], mixed.view(np.int8), [0]))))
    cuts = sorted({0, block.shape[0], *edges.tolist()})
    for a, b in zip(cuts, cuts[1:]):
        if mixed[a]:
            columns = bands(lo[a:b].min(axis=0), hi[a:b].max(axis=0))
            if columns is None:
                return None
            out += [(c0, a, c1 - c0, b - a, c) for c0, c1, c in columns if c is not None]
        else:
            rows = bands(lo[a:b].min(axis=1), hi[a:b].max(axis=1))
            out += [(0, a + r0, block.shape[1], r1 - r0, c) for r0, r1, c in rows if c is not None]
    return out


def merge(rects):
    """(x, y, w, h, key) rectangles with equal keys, joined along rows and then down."""
    rows = []
    for x, y, w, h, key in sorted(rects, key=lambda r: (r[1], r[3], r[0])):
        if rows and rows[-1][1] == y and rows[-1][3] == h and rows[-1][4] == key and rows[-1][0] + rows[-1][2] == x:
            rows[-1][2] += w
        else:
            rows.append([x, y, w, h, key])
    out = []
    for x, y, w, h, key in sorted(rows, key=lambda r: (r[0], r[2], r[1])):
        if out and out[-1][0] == x and out[-1][2] == w and out[-1][4] == key and out[-1][1] + out[-1][3] == y:
            out[-1][3] += h
        else:
            out.append([x, y, w, h, key])
    return sorted(out, key=lambda r: (r[1], r[0]))


class Encoder:
    """One lane's host side. `photo` is a JPEG quality, or None to send exact
    pixels only; `scale` shrinks photos by 1, 2 or 4."""

    def __init__(self, stream='zstd3w23l', photo=None, scale=1, shapes=True, coloured=True, budget=BUDGET):
        self.stream = Stream(stream)
        self.photo, self.scale, self.use_shapes, self.coloured, self.budget = photo, scale, shapes, coloured, budget
        self.table = {}                     # shape -> number
        self.numbers = [None] * SHAPES      # number -> shape
        self.next = 0
        self.windows = {}                   # window -> [what the viewer has, where it is approximate, epoch]
        self.stats = defaultdict(int)

    def scene(self, window, h, w):
        """A SCENE that gives the window this size: new, or a new epoch."""
        pixels, rough, epoch = self.windows.get(window, (np.zeros((0, 0), np.uint16), np.zeros((0, 0), bool), 0))
        self.windows[window] = [resized(pixels, h, w), resized(rough, h, w, False), epoch + 1]

    def number(self, key, busy):
        """The shape's number, and whether the viewer must be taught it. The
        table is a ring: a new shape takes the oldest number that no stamp
        of this update still needs (`busy`)."""
        number = self.table.get(key)
        if number is None:
            while self.next in busy:
                self.next = (self.next + 1) % SHAPES
            number = self.next
            self.next = (self.next + 1) % SHAPES
            self.table.pop(self.numbers[number], None)
            self.numbers[number] = key
            self.table[key] = number
            busy.add(number)
            return number, True
        busy.add(number)
        return number, False

    def update(self, window, new, refine=False):
        """The UPDATE payloads that turn the viewer's window into `new`. With
        `refine`, approximate pixels are replaced by exact ones as well."""
        mirror, rough, epoch = self.windows[window]
        H, W = new.shape
        ops = []
        for x, y, w, h, dy in scrolls(mirror, new):
            ops.append(bytes([COPY]) + uv(x) + uv(y) + uv(w) + uv(h) + uv(x) + uv(y - dy))
            mirror[y:y + h, x:x + w] = mirror[y - dy:y - dy + h, x:x + w].copy()
            rough[y:y + h, x:x + w] = rough[y - dy:y - dy + h, x:x + w].copy()
            self.stats['copies'] += 1
        wrong = (mirror != new) | (rough if refine else False)
        # Work rectangles: a small change as its own box, otherwise the whole
        # cell, so that neighbours join into larger FILLs.
        work = []
        counts = np.add.reduceat(np.add.reduceat(wrong.astype(np.int32), np.arange(0, H, CH), axis=0),
                                 np.arange(0, W, CW), axis=1)
        cells = counts > 0
        for cy, cx in zip(*np.nonzero(cells)):
            d = wrong[cy * CH:(cy + 1) * CH, cx * CW:(cx + 1) * CW]
            rows, cols = np.flatnonzero(d.any(axis=1)), np.flatnonzero(d.any(axis=0))
            w, h = int(cols[-1] - cols[0]) + 1, int(rows[-1] - rows[0]) + 1
            if w * h * 2 <= d.size:
                work.append((int(cx * CW + cols[0]), int(cy * CH + rows[0]), w, h))
            else:
                work.append((int(cx * CW), int(cy * CH), d.shape[1], d.shape[0]))
        if not work:
            return self.messages(window, epoch, ops)
        # Ground and ink. A pixel in a 3x3 block of one colour is flat; every
        # pixel's ground is the colour of the nearest flat pixel, and ink is
        # whatever differs from its ground. Cells next to changed ones join
        # in, so that shapes come out whole.
        near = cv2.dilate(cells.view(np.uint8), np.ones((3, 3), np.uint8)).astype(bool)
        region = np.repeat(np.repeat(near, CH, axis=0), CW, axis=1)[:H, :W]
        box3 = np.ones((3, 3), np.uint8)
        flat = region & (cv2.erode(new, box3) == cv2.dilate(new, box3))
        ink = region.copy()
        if flat.any():
            distance, nearest = cv2.distanceTransformWithLabels((~flat).view(np.uint8), cv2.DIST_L1, 3,
                                                                labelType=cv2.DIST_LABEL_PIXEL)
            colour_of = np.zeros(int(nearest.max()) + 1, np.uint16)
            colour_of[nearest[flat]] = new[flat]
            ink &= (distance > GROUND_REACH) | (new != colour_of[nearest])
        # Rules: ink in a long run of one colour (a border, an underline) is
        # a FILL, so that it doesn't chain the shapes beside it together.
        across = ink & (run_lengths(new) >= RULE)
        down = ink & ~across & (run_lengths(new.T).T >= RULE)
        ink &= ~(across | down)
        n, labels, boxes, _ = cv2.connectedComponentsWithStats(ink.view(np.uint8), connectivity=8)
        usable = (boxes[:, 3] <= TALL) & self.use_shapes
        if not self.coloured:
            which, value = labels[ink], new[ink].astype(np.float64)
            area = np.bincount(which, minlength=n).astype(np.float64)
            total = np.bincount(which, weights=value, minlength=n)
            usable &= np.bincount(which, weights=value * value, minlength=n) * area == total * total
        usable[0] = True
        bad = ink & ~usable[labels]
        fills, pixel_rects, drawn = [], [], np.zeros(new.shape, bool)
        for x, y, w, h in work:
            parts = None if bad[y:y + h, x:x + w].any() else ground_rects(new[y:y + h, x:x + w], ink[y:y + h, x:x + w])
            if parts is None:
                pixel_rects.append((x, y, w, h))
                continue
            fills += [(x + px, y + py, pw, ph, colour) for px, py, pw, ph, colour in parts]
            drawn[y:y + h, x:x + w] = True
            rough[y:y + h, x:x + w] = False
        for mask, turn in ((across & drawn, False), ((down & drawn).T, True)):
            # Runs of rule pixels along each row (each column, for `down`),
            # cut where the rule's colour changes.
            edges = np.flatnonzero(np.diff(np.pad(mask, ((0, 0), (1, 1))).view(np.int8).ravel()))
            for a, b in zip(edges[::2], edges[1::2]):
                line, start = divmod(int(a), mask.shape[1] + 2)
                x, y, w, h = (line, start, 1, int(b - a)) if turn else (start, line, int(b - a), 1)
                values = new[y:y + h, x:x + w].ravel()
                cuts = [0, *(np.flatnonzero(values[1:] != values[:-1]) + 1).tolist(), len(values)]
                for c0, c1 in zip(cuts, cuts[1:]):
                    fills.append((x, y + c0, 1, c1 - c0, int(values[c0])) if turn else
                                 (x + c0, y, c1 - c0, 1, int(values[c0])))
        # The ink on the filled rectangles, as pieces to stamp.
        pieces = []
        for label in np.flatnonzero(np.bincount(labels[ink & drawn], minlength=n)):
            x0, y0, w0, h0 = (int(v) for v in boxes[label, :4])
            whole = labels[y0:y0 + h0, x0:x0 + w0] == label
            # A wide component (letters that touch) is cut at its thinnest columns.
            cuts, weight = [0], whole.sum(axis=0)
            while w0 - cuts[-1] > SPLIT:
                cuts.append(cuts[-1] + 4 + int(weight[cuts[-1] + 4:cuts[-1] + SPLIT + 1].argmin()))
            for c0, c1 in zip(cuts, cuts[1:] + [w0]):
                rows = np.flatnonzero(whole[:, c0:c1].any(axis=1))
                if not len(rows):
                    continue
                x, y, w, h = x0 + c0, y0 + int(rows[0]), c1 - c0, int(rows[-1] - rows[0]) + 1
                mask = whole[y - y0:y - y0 + h, c0:c1]
                bits = np.packbits(mask, axis=1).tobytes()
                pixels = new[y:y + h, x:x + w][mask]
                if (pixels != pixels[0]).any():
                    pieces.append((x, y, w, h, (w, h, bits, pixels.tobytes()), 0, b'\x01' + bits + pixel_bytes(pixels[None, :])))
                else:
                    pieces.append((x, y, w, h, (w, h, bits), int(pixels[0]), b'\x00' + bits))
        # Stamps go out after all numbers are chosen, so one update can't
        # use more shapes than the table has numbers (a halftone would):
        # pixels instead.
        if len({p[4] for p in pieces}) > SHAPES:
            fills, pieces, pixel_rects = [], [], work
        busy = {self.table[p[4]] for p in pieces if p[4] in self.table}
        for x, y, w, h, colour in merge(fills):
            ops.append(bytes([FILL]) + uv(x) + uv(y) + uv(w) + uv(h) + colour.to_bytes(2, 'little'))
            self.stats['fills'] += 1
        # Stamps come before pixels: text first.
        items, teach = [], {}
        for x, y, w, h, key, colour, body in pieces:
            number, fresh = self.number(key, busy)
            if fresh:
                teach[number] = bytes([SHAPE]) + uv(number) + bytes([w, h]) + body
                self.stats['shapes'] += 1
            items.append((y + h, x, number, w, colour, len(key) == 4))
            rough[y:y + h, x:x + w][unpack(key[2], h, w, 1).astype(bool)] = False
            self.stats['stamps'] += 1
        # Stamps run along lines of text: shapes whose bottoms are within 8 rows.
        items.sort()
        lines, line = [], []
        for item in items:
            if line and item[0] - line[0][0] > 8:
                lines.append(line)
                line = []
            line.append(item)
        for line in lines + [line] * bool(line):
            bottoms = [i[0] for i in line]
            rest = max(set(bottoms), key=bottoms.count)
            line.sort(key=lambda i: i[1])
            # A run ends where the colour of its bare masks changes; shapes
            # with their own colours fit in any run.
            runs = [[None, []]]
            for item in line:
                if not item[5]:
                    if runs[-1][0] not in (None, item[4]):
                        runs.append([None, []])
                    runs[-1][0] = item[4]
                runs[-1][1].append(item)
            for colour, run in runs:
                at = run[0][1]
                op = bytearray(bytes([STAMP]) + uv(at) + uv(rest) + (colour or 0).to_bytes(2, 'little') + uv(len(run)))
                for bottom, x, number, w, _, _ in run:
                    op += uv(number) + sv(x - at) + sv(bottom - rest)
                    at = x + w
                # Each new shape is taught just before the first run that stamps it.
                ops.append(b''.join(teach.pop(i[2], b'') for i in run) + bytes(op))
        # Then pixels: photo-like cells as JPEGs when allowed, the rest exact.
        photos = []
        for x, y, w, h in pixel_rects:
            block = new[y:y + h, x:x + w]
            # A photograph has many colours and little flat ground. With flat
            # ground in it, the rectangle may hold text too: that stays exact.
            if (self.photo and not refine and w * h >= 1024 and len(np.unique(block)) > PHOTO_COLOURS
                    and flat[y:y + h, x:x + w].mean() < PHOTO_FLAT):
                photos.append((x, y, w, h, 0))
                continue
            ops.append(bytes([PIXELS]) + uv(x) + uv(y) + uv(w) + uv(h) + pixel_bytes(block))
            rough[y:y + h, x:x + w] = False
            self.stats['pixel rects'] += 1
        tiles = [(x0, y0, min(PHOTO_TILE[0], x + w - x0), min(PHOTO_TILE[1], y + h - y0))
                 for x, y, w, h, _ in merge(photos)
                 for y0 in range(y, y + h, PHOTO_TILE[1]) for x0 in range(x, x + w, PHOTO_TILE[0])]
        while tiles:
            x, y, w, h = tiles.pop(0)
            image = Image.fromarray(to888(new[y:y + h, x:x + w]))
            if self.scale > 1:
                image = image.resize((-(-w // self.scale), -(-h // self.scale)), Image.BOX)
            out = io.BytesIO()
            image.save(out, 'JPEG', quality=self.photo, subsampling=0)
            if out.tell() > min(PHOTO_BYTES, self.budget) and w > 16:
                # Too many bytes for one operation: two halves.
                tiles[:0] = [(x, y, w // 2, h), (x + w // 2, y, w - w // 2, h)]
                continue
            ops.append(bytes([PHOTO]) + uv(x) + uv(y) + uv(w) + uv(h) + bytes([self.scale, JPEG])
                       + uv(out.tell()) + out.getvalue())
            rough[y:y + h, x:x + w] = True
            self.stats['photos'] += 1
        self.windows[window][0] = new.copy()
        return self.messages(window, epoch, ops)

    def messages(self, window, epoch, ops):
        """The operations in UPDATEs of at most the budget, each through the stream."""
        out, head = [], uv(window) + uv(epoch) + b'\x00'
        body = bytearray()
        for op in ops + [None]:
            if body and (op is None or len(body) + len(op) > self.budget):
                out.append(self.stream.send(uv(len(head) + len(body)) + head + bytes(body)))
                body = bytearray()
            if op:
                body += op
        return out


def sample_frames():
    """A small window's life: lines of text that scroll, a page with a rule
    and two inks, noise where a photograph would be, then a larger size."""
    rng = np.random.default_rng(1)
    glyphs = [rng.random((11, 7)) < 0.4 for _ in range(40)]
    for g in glyphs:
        g[0], g[:, 0] = False, False
    lines = [np.random.default_rng(100 + i).integers(40, size=40) for i in range(60)]

    def text(h, w, first):
        a = np.full((h, w), 0xFFFF, np.uint16)
        for i, row in enumerate(range(10, h - 12, 14)):
            for j, col in enumerate(range(8, 320, 8)):
                a[row:row + 11, col:col + 7][glyphs[int(lines[first + i][j])]] = 0
        return a

    def page(h, w, seed):
        r = np.random.default_rng(seed)
        a = np.full((h, w), 0xFFFF, np.uint16)
        a[:20] = 0x1E3A
        a[19] = 0x8410
        for row in range(30, h - 12, 14):
            for col in range(8, w - 8, 8):
                a[row:row + 11, col:col + 7][glyphs[int(r.integers(40))]] = 0x0000 if col < w // 2 else 0xF800
        return a
    noise = page(300, 400, 7)
    noise[100:260, 64:320] = to565(rng.integers(0, 255, (160, 256, 3), dtype=np.uint8))
    return [text(300, 400, 0), text(300, 400, 1), text(300, 400, 3), page(300, 400, 7), noise, noise, page(360, 520, 9)]


def golden(path):
    """Writes a stream for other decoders to be checked against: records of
    b'S', window (u32), height, width (u16): a SCENE of that size;
    b'U', length (u32), an UPDATE's payload;
    b'P', window (u32), then the SHA-256 of the window's pixels now (two
    bytes each, least significant first, row by row).
    Integers are big-endian. No PHOTO: every pixel is exact."""
    encoder, out = Encoder(), bytearray()
    frames = sample_frames()
    for i, frame in enumerate(frames):
        if i == 0 or frame.shape != frames[i - 1].shape:
            encoder.scene(1, *frame.shape)
            out += b'S' + (1).to_bytes(4, 'big') + frame.shape[0].to_bytes(2, 'big') + frame.shape[1].to_bytes(2, 'big')
        for payload in encoder.update(1, frame):
            out += b'U' + len(payload).to_bytes(4, 'big') + payload
        out += b'P' + (1).to_bytes(4, 'big') + hashlib.sha256(colours(frame)).digest()
    with open(path, 'wb') as f:
        f.write(out)
    print(f'{path}: {len(out)} bytes, {dict(encoder.stats)}')


def selfcheck():
    """Synthetic windows through every operation, both ways."""
    encoder, decoder = Encoder(photo=60, scale=2), Decoder()
    frames = sample_frames()
    sent = defaultdict(int)
    for i, frame in enumerate(frames):
        if i == 0 or frame.shape != frames[i - 1].shape:
            encoder.scene(1, *frame.shape)
            decoder.scene(1, *frame.shape)
        for payload in encoder.update(1, frame, refine=i == 5):
            decoder.update(payload)
            sent[i] += len(payload)
        exact = ~decoder.approximate[1]
        assert np.array_equal(decoder.windows[1][exact], frame[exact]), i
        assert np.array_equal(exact, ~encoder.windows[1][1]), i
        assert exact.all() == (i != 4), i
    assert encoder.stats['copies'] and encoder.stats['photos'] and encoder.stats['stamps'] > encoder.stats['shapes']
    assert sent[1] * 3 < sent[0] and sent[2] * 3 < sent[0], dict(sent)
    # An UPDATE for an epoch that is gone still teaches its shapes.
    stale = Encoder()
    stale.scene(1, 300, 400)
    late = stale.update(1, frames[3])
    viewer = Decoder()
    viewer.scene(1, 300, 400)
    viewer.scene(1, 300, 400)
    for payload in late:
        viewer.update(payload)
    assert viewer.shapes and (viewer.windows[1] == GREY).all()
    fill = bytes([FILL, 0, 0]) + uv(400) + uv(300) + b'\x00\x00'
    for bad in (b'\x07',                                                  # no such operation
                bytes([FILL, 0, 0]) + uv(500) + b'\x01\x00\x00',           # wider than the window
                bytes([STAMP, 0, 20, 0, 0, 1, 99, 0, 0]),                  # a shape never taught
                fill * (AREA + 1),                                         # covers too much
                bytes([PIXELS, 0, 0]) + uv(200) + uv(100) + b'\x00\x00\x00' + bytes(25 * 100),  # too many pixels
                bytes([SHAPE, 0, 40, 40, 0]) + bytes(200)):                # too large a shape
        for length in (len(bad) + 3, len(bad) + 4):
            fresh = Decoder('none')
            fresh.scene(1, 300, 400)
            try:
                fresh.update(uv(length) + b'\x01\x01\x00' + bad)
            except ValueError:
                continue
            raise AssertionError(f'accepted {bad[:12]!r}')
    fresh.update(uv(3 + len(fill) * AREA) + b'\x01\x01\x00' + fill * AREA)
    # The table's ring never gives away a number that a stamp still needs.
    ring = Encoder()
    ring.next = 5
    busy = {5, 6}
    assert ring.number('a', busy) == (7, True) and ring.number('a', busy) == (7, False) and busy == {5, 6, 7}
    print(f'ok: {dict(encoder.stats)}, bytes per frame {list(sent.values())}')


if __name__ == '__main__':
    import sys
    if sys.argv[1:2] == ['--golden']:
        golden(sys.argv[2])
    else:
        selfcheck()
