# SPDX-License-Identifier: Apache-2.0
"""Independent draw-v1 replay into the reference decoder's canonical windows."""
from bisect import bisect_right
from functools import lru_cache
import json
import os
from pathlib import Path
import struct

import numpy as np

ROOT = Path(__file__).resolve().parents[3]
BOLD, ITALIC = 1, 2
HEADER = 9
MAX_BODY = 65536


class Strike:
    """RDF2: 4 bits of coverage per pixel for some glyphs, 2 for the others."""

    def __init__(self, path):
        data = Path(path).read_bytes()
        magic, self.width, self.height, _, _, count, wide = struct.unpack_from('<4sHHHHII', data)
        assert magic == b'RDF2'
        self.index = {}
        for i in range(count):
            key, offset = struct.unpack_from('<II', data, 20 + 8*i)
            self.index[key & 0xffffff] = ((key >> 24) & 15) + 1, 4 if key >> 28 & 1 else 2, offset
        self.ranges = [struct.unpack_from('<II', data, 20 + 8*(count+i)) for i in range(wide)]
        self.starts = [first for first, _ in self.ranges]
        self.bitmaps = data[20 + 8*(count+wide):]
        self.masks = {}

    def cells(self, char):
        point = ord(char)
        index = bisect_right(self.starts, point) - 1
        return 2 if index >= 0 and point <= self.ranges[index][1] else 1

    def mask(self, char, style):
        """The coverage from 0 to 255 of a character's cells."""
        if (char, style) not in self.masks:
            self.masks[char, style] = self.draw(char, style)
        return self.masks[char, style]

    def draw(self, char, style):
        width = self.cells(char)*self.width
        out = np.zeros((self.height, width), np.int64)
        if ord(char) not in self.index:
            # A hollow box, one pixel in from the sides and two from the ends.
            out[2:self.height-2, 1:width-1] = 255
            out[3:self.height-3, 2:width-2] = 0
            return out
        cells, bits, offset = self.index[ord(char)]
        across = cells*self.width
        rows = np.frombuffer(self.bitmaps, np.uint8, across*bits//8*self.height, offset).reshape(self.height, -1)
        values = np.stack([rows >> shift & (1 << bits)-1 for shift in range(8-bits, -1, -bits)], axis=-1)
        glyph = values.reshape(self.height, across).astype(np.int64)*(17 if bits == 4 else 85)

        def shifted(row, by):
            moved = np.zeros_like(row)
            if abs(by) < across:
                moved[max(by, 0):across+min(by, 0)] = row[max(-by, 0):across-max(by, 0)]
            return moved
        if style & ITALIC:
            for y in range(self.height):
                whole, part = divmod((9-y)*3, 16)
                glyph[y] = (shifted(glyph[y], whole)*(16-part) + shifted(glyph[y], whole+1)*part + 8)//16
        if style & BOLD:
            left = np.stack([shifted(row, 1) for row in glyph])
            glyph = np.minimum(glyph + (left*9 + 8)//16, 255)
        shown = min(across, width)
        out[:, :shown] = glyph[:, :shown]
        return out


@lru_cache(maxsize=1)
def strike():
    return Strike(os.environ.get('RDE_STRIKE', ROOT/'build/fonts/rmde-mono-14.rdf'))


@lru_cache(maxsize=1)
def icons():
    """By size and number: each part's own colour, or None, and its coverage from 0 to 255."""
    sizes = json.loads((ROOT/'build/icons.json').read_text())

    def mask(text, size):
        return np.array([int(c, 16)*17 for c in text], np.int64).reshape(size, size)
    return {int(size): [[(ink, mask(text, int(size))) for ink, text in parts] for parts in icons]
            for size, icons in sizes.items()}


def corner(radius, x, y):
    """How much of 255 of the pixel at (x, y) from its corner a quarter disc covers."""
    if x >= radius or y >= radius:
        return 255
    hits = sum(((radius-x)*16-2*i-1)**2 + ((radius-y)*16-2*j-1)**2 <= (radius*16)**2 for i in range(8) for j in range(8))
    return (hits*255 + 32)//64


def decode(payload, codec, color_bytes=1):
    if len(payload) <= HEADER:
        raise ValueError('short DRAW')
    window, epoch, flags = struct.unpack_from('!IIB', payload)
    if not window or not epoch or flags > 3:
        raise ValueError('invalid DRAW header')
    body = payload[HEADER:]
    if flags & 1:
        body = codec.decompress(body[4:], int.from_bytes(body[:4], 'big'), MAX_BODY)
    offset, ops = 0, []

    def take(form):
        nonlocal offset
        fields = struct.unpack_from('!'+form, body, offset)
        offset += struct.calcsize('!'+form)
        return fields

    def colour():
        nonlocal offset
        if offset+color_bytes > len(body):
            raise ValueError('short DRAW colour')
        offset += color_bytes
        return int.from_bytes(body[offset-color_bytes:offset], 'little')

    while offset < len(body):
        kind, = take('B')
        if kind == 1:
            fields = *take('HHHH'), colour(), *take('B')
        elif kind == 2:
            fields = take('HHHHhh')
        elif kind == 3:
            place, color = take('hh'), colour()
            style, size = take('BH')
            if style > BOLD+ITALIC or not 1 <= size <= 4096 or offset+size > len(body):
                raise ValueError('invalid TEXT')
            fields = *place, color, style, body[offset:offset+size].decode('utf-8')
            offset += size
        elif kind == 4:
            fields = *take('HHHHB'), colour(), *take('B')
        elif kind == 5:
            fields = *take('hhBB'), colour()
        else:
            raise ValueError('unknown drawing operation')
        if kind in (1, 2, 4) and not (fields[2] and fields[3]):
            raise ValueError('empty drawing rectangle')
        ops.append((kind, fields))
    return window, epoch, ops


class Painter:
    """Draws into an array [y, x, bytes] over a window's canonical bytes."""

    def __init__(self, window, color_bytes):
        self.color_bytes, self.alpha = color_bytes, window['alpha']
        self.width, self.height = window['w'], window['h']
        self.raw = np.frombuffer(window['raw'], np.uint8).reshape(self.height, self.width, window['step'])

    def clip(self, x, y, w, h):
        left, top, right, bottom = max(0, x), max(0, y), min(self.width, x+w), min(self.height, y+h)
        return (left, top, right, bottom) if left < right and top < bottom else None

    def fill(self, x, y, w, h, color, alpha):
        rect = self.clip(x, y, w, h)
        if rect:
            left, top, right, bottom = rect
            pixel = color.to_bytes(self.color_bytes, 'little') + bytes((alpha,))*self.alpha
            self.raw[top:bottom, left:right] = np.frombuffer(pixel, np.uint8)
        return rect

    def copy(self, x, y, w, h, dx, dy):
        source = self.clip(x, y, w, h)
        rect = source and self.clip(source[0]+dx, source[1]+dy, source[2]-source[0], source[3]-source[1])
        if rect:
            left, top, right, bottom = rect
            self.raw[top:bottom, left:right] = self.raw[top-dy:bottom-dy, left-dx:right-dx].copy()
        return rect

    def blend(self, x, y, cover, color):
        """Lays `color` over the pixels at `cover`, an array of 0 to 255 whose corner is at (x, y)."""
        rect = self.clip(x, y, cover.shape[1], cover.shape[0])
        if not rect:
            return None
        left, top, right, bottom = rect
        cover = cover[top-y:bottom-y, left-x:right-x]
        pixels = self.raw[top:bottom, left:right]
        if self.color_bytes == 1:
            # RGB332 has no shades to blend with.
            pixels[cover >= 128] = [color, 255][:1+self.alpha]
            return rect

        def mix(old, new):
            return (old*(255-cover) + new*cover + 127)//255
        old = pixels[..., 0].astype(np.int64) | pixels[..., 1].astype(np.int64) << 8
        new = mix(old >> 11, color >> 11) << 11 | mix(old >> 5 & 63, color >> 5 & 63) << 5 | mix(old & 31, color & 31)
        pixels[..., 0], pixels[..., 1] = new & 255, new >> 8
        if self.alpha:
            pixels[..., 2] = mix(pixels[..., 2].astype(np.int64), 255)
        return rect

    def text(self, x, y, color, style, text, font):
        return self.blend(x, y, np.concatenate([font.mask(c, style) for c in text], axis=1), color)

    def round(self, x, y, w, h, radius, color, alpha):
        radius = min(radius, w//2, h//2)
        cover = np.full((h, w), 255, np.int64)
        for j in range(radius):
            for i in range(radius):
                for row in (j, h-1-j):
                    for column in (i, w-1-i):
                        cover[row, column] = corner(radius, i, j)
        return self.blend(x, y, (cover*alpha + 127)//255, color)

    def icon(self, x, y, number, size, color):
        rect = None
        if size in icons() and number < len(icons()[size]):
            for ink, mask in icons()[size][number]:
                rect = self.blend(x, y, mask, color if ink is None else ink)
        return rect


def apply(canvas, payload, font=None):
    window = canvas.windows[struct.unpack_from('!I', payload)[0]]
    color_bytes = window['step']-window['alpha']
    _, epoch, ops = decode(payload, canvas.codec, color_bytes)
    if window['epoch'] != epoch:
        raise ValueError('unknown DRAW epoch')
    painter = Painter(window, color_bytes)
    for kind, fields in ops:
        if kind == 3:
            rect = painter.text(*fields, font or strike())
        else:
            rect = {1: painter.fill, 2: painter.copy, 4: painter.round, 5: painter.icon}[kind](*fields)
        if not rect:
            continue
        left, top, right, bottom = rect
        canvas.expand(window, left, top, right-left, bottom-top)
        for y in range(((top+31)//32)*32, bottom, 32):
            for x in range(((left+63)//64)*64, right, 64):
                if min(y+32, window['h']) <= bottom and min(x+64, window['w']) <= right:
                    window['seen'].add((x, y))
