# SPDX-License-Identifier: Apache-2.0
"""Independent draw-v1 replay into the reference decoder's canonical windows."""
from bisect import bisect_right
from functools import lru_cache
import os
from pathlib import Path
import struct


class Strike:
    def __init__(self, path):
        data = Path(path).read_bytes()
        magic, self.width, self.height, _, _, count, wide = struct.unpack_from('<4sHHHHII', data)
        assert magic == b'RDF1'
        index = [struct.unpack_from('<II', data, 20 + 8*i) for i in range(count)]
        self.ranges = [struct.unpack_from('<II', data, 20 + 8*(count+i)) for i in range(wide)]
        self.starts = [first for first, _ in self.ranges]
        bits = data[20 + 8*(count+wide):]
        self.glyphs = {}
        for key, offset in index:
            cells = (key >> 24) + 1
            size = ((cells*self.width + 7)//8)*self.height
            self.glyphs[key & 0xffffff] = cells, bits[offset:offset+size]
            assert len(self.glyphs[key & 0xffffff][1]) == size

    def cells(self, char):
        point = ord(char)
        index = bisect_right(self.starts, point) - 1
        return 2 if index >= 0 and point <= self.ranges[index][1] else 1


@lru_cache(maxsize=1)
def strike():
    root = Path(__file__).resolve().parents[3]
    return Strike(os.environ.get('RDE_STRIKE', root/'build/fonts/vibeoffice-mono-14.rdf'))


def decode(payload, color_bytes=1):
    window, epoch, count = struct.unpack_from('!IIH', payload)
    if not window or not epoch or not 1 <= count <= 1024:
        raise ValueError('invalid DRAW header')
    offset, ops = 10, []
    def colour(at):
        if at+color_bytes > len(payload):
            raise ValueError('short DRAW colour')
        return int.from_bytes(payload[at:at+color_bytes], 'little')
    for _ in range(count):
        kind = payload[offset]
        offset += 1
        if kind == 1:
            x, y, w, h = struct.unpack_from('!HHHH', payload, offset)
            fields = x, y, w, h, colour(offset+8), payload[offset+8+color_bytes]
            offset += 9+color_bytes
            if not w or not h:
                raise ValueError('empty drawing rectangle')
        elif kind == 2:
            fields = struct.unpack_from('!HHHHhh', payload, offset)
            offset += 12
            if not fields[2] or not fields[3]:
                raise ValueError('empty drawing rectangle')
        elif kind == 3:
            x, y = struct.unpack_from('!hh', payload, offset)
            color = colour(offset+4)
            alpha, size = struct.unpack_from('!BH', payload, offset+4+color_bytes)
            offset += 7+color_bytes
            if not 1 <= size <= 4096 or offset+size > len(payload):
                raise ValueError('invalid TEXT length')
            fields = x, y, color, alpha, payload[offset:offset+size].decode('utf-8')
            offset += size
        else:
            raise ValueError('unknown drawing operation')
        ops.append((kind, fields))
    if offset != len(payload):
        raise ValueError('trailing DRAW bytes')
    return window, epoch, ops


def apply(canvas, payload, font=None):
    ident, epoch, ops = decode(payload, canvas.color_bytes)
    window = canvas.windows[ident]
    if window['epoch'] != epoch:
        raise ValueError('unknown DRAW epoch')
    width, height = window['w'], window['h']
    step = canvas.color_bytes + window['alpha']
    raw = window['raw']

    def clip(x, y, w, h):
        left, top = max(0, x), max(0, y)
        right, bottom = min(width, x+w), min(height, y+h)
        return (left, top, right, bottom) if left < right and top < bottom else None

    def put(x, y, color, alpha):
        at = (y*width+x)*step
        raw[at:at+step] = (color.to_bytes(canvas.color_bytes, 'little') + bytes((alpha,)))[:step]

    changed = []
    for kind, fields in ops:
        if kind == 1:
            x, y, w, h, color, alpha = fields
            rect = clip(x, y, w, h)
            if rect:
                left, top, right, bottom = rect
                row = (color.to_bytes(canvas.color_bytes, 'little') + bytes((alpha,)))[:step]*(right-left)
                for py in range(top, bottom):
                    at = (py*width+left)*step
                    raw[at:at+len(row)] = row
        elif kind == 2:
            x, y, w, h, dx, dy = fields
            source = clip(x, y, w, h)
            rect = None if source is None else clip(source[0]+dx, source[1]+dy,
                                                    source[2]-source[0], source[3]-source[1])
            if rect:
                left, top, right, bottom = rect
                rows = [bytes(raw[((py-dy)*width+left-dx)*step:
                                  ((py-dy)*width+right-dx)*step]) for py in range(top, bottom)]
                for py, row in zip(range(top, bottom), rows):
                    at = (py*width+left)*step
                    raw[at:at+len(row)] = row
        else:
            x, y, color, alpha, text = fields
            font = font or strike()
            rect = clip(x, y, sum(font.cells(c) for c in text)*font.width, font.height)
            for char in text:
                cells = font.cells(char)
                glyph = font.glyphs.get(ord(char))
                visible = clip(x, y, cells*font.width, font.height)
                if visible:
                    left, top, right, bottom = visible
                    for py in range(top, bottom):
                        for px in range(left, right):
                            gx, gy = px-x, py-y
                            if glyph:
                                n, bits = glyph
                                stride = (n*font.width+7)//8
                                ink = gx < n*font.width and bits[gy*stride+gx//8] & (0x80 >> (gx % 8))
                            else:
                                ink = (1 <= gx < cells*font.width-1 and 2 <= gy < font.height-2
                                       and (gx in (1, cells*font.width-2) or gy in (2, font.height-3)))
                            if ink:
                                put(px, py, color, alpha)
                x += cells*font.width
        if rect:
            changed.append(rect)

    for left, top, right, bottom in changed:
        pixels = b''.join(raw[(y*width+left)*step:(y*width+right)*step] for y in range(top, bottom))
        canvas.codec.window_expand(pixels, right-left, bottom-top, window['alpha'],
                                   window['bgra'], width, height, left, top, canvas.pixel_format)
        for y in range(((top+31)//32)*32, bottom, 32):
            for x in range(((left+63)//64)*64, right, 64):
                if min(y+32, height) <= bottom and min(x+64, width) <= right:
                    window['seen'].add((x, y))
        canvas.damage((window['x']+left, window['y']+top, right-left, bottom-top))
    canvas.stats['draw_messages'] = canvas.stats.get('draw_messages', 0) + 1
