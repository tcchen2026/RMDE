#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Build VibeOffice Mono, the one font of the host and the client (docs/NATIVE.md).

From Debian's fonts-droid packages, pinned below: Droid Sans Mono for Latin,
Greek and Cyrillic, and Droid Sans Fallback (the last with Hangul) for the
rest. Writes to build/fonts/:

  vibeoffice-mono.ttf      Droid Sans Mono, renamed; hinting kept
  vibeoffice-mono-cjk.ttf  Droid Sans Fallback without Droid Sans Mono's
                         characters, renamed; hinting kept; same family, so
                         fontconfig falls back to it within VibeOffice Mono
  vibeoffice-mono-14.rdf   the 14 px strike that the host draws with and the
                         client's TEXT command replays (format in draw/src/lib.rs)

  make fonts    (a venv under tmp/ with the pinned fontTools and freetype-py)
"""
import hashlib
import io
import os
import struct
import sys
import tarfile
import unicodedata
import urllib.request

import freetype
from fontTools import subset
from fontTools.ttLib import TTFont

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
CACHE = os.path.join(ROOT, 'tmp', 'fonts')
OUT = os.path.join(ROOT, 'build', 'fonts')
SNAPSHOT = 'https://snapshot.debian.org/archive/debian/'
PACKAGES = {
    'mono': ('20120329T041842Z/pool/main/f/fonts-droid/fonts-droid_20111207+git-1_all.deb',
             '55b30df3feb126ed9fa15cc4e1ba5c987b0613bbfcded2cd952a907d316401d4',
             'DroidSansMono.ttf',
             '12b552de765dc1265d64f9f5566649930dde4dba07da0251d9f92801e70a1047'),
    'fallback': ('20120130T101314Z/pool/main/f/fonts-droid/fonts-droid_20101110+git-3_all.deb',
                 'f55feb3461a606dbcaf0414ab60320ed4f1f6bf4f6b1de0d09df188680712dad',
                 'DroidSansFallback.ttf',
                 '730b5a43df486ddfca711cdf54a87836ca0913e2930f7e52d646beeb8efc5dc8'),
}
FAMILY = 'VibeOffice Mono'
PX = 14


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def fetch(path, digest):
    os.makedirs(CACHE, exist_ok=True)
    local = os.path.join(CACHE, os.path.basename(path))
    if not os.path.exists(local):
        with urllib.request.urlopen(SNAPSHOT + path) as r:
            data = r.read()
        with open(local + '.part', 'wb') as f:
            f.write(data)
        os.replace(local + '.part', local)
    data = open(local, 'rb').read()
    if sha256(data) != digest:
        sys.exit(f'{local}: SHA-256 mismatch')
    return data


def member(deb, name, digest):
    """One file from a .deb: an ar archive whose data.tar.* holds the files."""
    assert deb[:8] == b'!<arch>\n'
    pos = 8
    while pos < len(deb):
        header = deb[pos:pos + 60]
        size = int(header[48:58])
        body = deb[pos + 60:pos + 60 + size]
        pos += 60 + size + (size & 1)
        if header[:16].strip().startswith(b'data.tar'):
            with tarfile.open(fileobj=io.BytesIO(body)) as tar:
                for info in tar:
                    if info.name.endswith('/' + name):
                        data = tar.extractfile(info).read()
                        if sha256(data) != digest:
                            sys.exit(f'{name}: SHA-256 mismatch')
                        return data
    sys.exit(f'{name} not found')


def rename(font, made_from):
    """Section 4 of the licence: a changed file says so. Droid is Google's trademark."""
    name = font['name']
    name.names = [n for n in name.names if n.nameID in (0, 7, 8, 9, 11, 12)]
    style = 'Regular'
    for pid, eid, lang in ((3, 1, 0x409), (1, 0, 0)):
        name.setName(FAMILY, 1, pid, eid, lang)
        name.setName(style, 2, pid, eid, lang)
        name.setName(f'{FAMILY} {style} 1.0', 3, pid, eid, lang)
        name.setName(FAMILY, 4, pid, eid, lang)
        name.setName('Version 1.0', 5, pid, eid, lang)
        name.setName('VibeOfficeMono-Regular', 6, pid, eid, lang)
        name.setName(f'{made_from}, renamed for RemoteDE. Licensed under the Apache License 2.0.', 10, pid, eid, lang)
        name.setName('Licensed under the Apache License, Version 2.0', 13, pid, eid, lang)
        name.setName('http://www.apache.org/licenses/LICENSE-2.0', 14, pid, eid, lang)
    font['OS/2'].usWeightClass = 400
    return font


def fonts():
    mono = TTFont(io.BytesIO(member(fetch(*PACKAGES['mono'][:2]), *PACKAGES['mono'][2:])))
    fallback = TTFont(io.BytesIO(member(fetch(*PACKAGES['fallback'][:2]), *PACKAGES['fallback'][2:])))
    rename(mono, 'Droid Sans Mono (Google)')
    options = subset.Options()
    options.hinting = True
    options.layout_features = ['*']
    options.name_IDs = ['*']
    options.name_languages = ['*']
    options.notdef_outline = True
    options.glyph_names = True
    options.drop_tables += ['vhea', 'vmtx', 'VORG']
    subsetter = subset.Subsetter(options)
    subsetter.populate(unicodes=sorted(set(fallback.getBestCmap()) - set(mono.getBestCmap())))
    subsetter.subset(fallback)
    rename(fallback, 'Droid Sans Fallback (Google), without the characters of Droid Sans Mono')
    paths = []
    for font, file in ((mono, 'vibeoffice-mono.ttf'), (fallback, 'vibeoffice-mono-cjk.ttf')):
        path = os.path.join(OUT, file)
        font.save(path)
        paths.append(path)
    return paths


def cells(c):
    return 2 if unicodedata.east_asian_width(chr(c)) in 'WF' else 1


class Box:
    """Box drawing and block elements, drawn into the cell so lines join."""

    def __init__(self, w, h):
        self.w, self.h = w, h
        self.cx, self.cy = (w - 1) // 2, (h - 1) // 2

    def grid(self):
        return [[0] * self.w for _ in range(self.h)]

    def rect(self, g, x0, y0, x1, y1):
        for y in range(max(0, y0), min(self.h, y1)):
            for x in range(max(0, x0), min(self.w, x1)):
                g[y][x] = 1

    def segment(self, g, side, weight, gaps=0):
        cx, cy, w, h = self.cx, self.cy, self.w, self.h
        offsets = {1: [0], 2: [0, 1], 3: [-1, 1]}[weight]
        for o in offsets:
            if side in ('LEFT', 'RIGHT'):
                x0, x1 = (0, cx + 2) if side == 'LEFT' else (cx, w)
                self.rect(g, x0, cy + o, x1, cy + o + 1)
            else:
                y0, y1 = (0, cy + 2) if side == 'UP' else (cy, h)
                self.rect(g, cx + o, y0, cx + o + 1, y1)
        if gaps:
            horizontal = side in ('LEFT', 'RIGHT')
            span = w if horizontal else h
            for i in range(span):
                if (i * gaps * 2 // span) % 2 == 1:
                    for o in offsets:
                        x, y = (i, cy + o) if horizontal else (cx + o, i)
                        if 0 <= x < w and 0 <= y < h:
                            g[y][x] = 0

    def glyph(self, c):
        name = unicodedata.name(chr(c), '')
        g = self.grid()
        if 0x2580 <= c <= 0x259F:
            return self.block(c, g)
        words = name.replace('BOX DRAWINGS ', '').split()
        if 'DIAGONAL' in words:
            for i in range(max(self.w, self.h) * 4):
                t = i / (max(self.w, self.h) * 4 - 1)
                y = round(t * (self.h - 1))
                if 'UPPER' in words and 'RIGHT' in words[words.index('UPPER'):words.index('UPPER') + 2] or 'CROSS' in words:
                    g[y][round((1 - t) * (self.w - 1))] = 1
                if ('UPPER' in words and 'LEFT' in words[words.index('UPPER'):words.index('UPPER') + 2]) or 'CROSS' in words:
                    g[y][round(t * (self.w - 1))] = 1
            return g
        weights = {'LIGHT': 1, 'SINGLE': 1, 'HEAVY': 2, 'DOUBLE': 3}
        sides = {'UP': ['UP'], 'DOWN': ['DOWN'], 'LEFT': ['LEFT'], 'RIGHT': ['RIGHT'],
                 'HORIZONTAL': ['LEFT', 'RIGHT'], 'VERTICAL': ['UP', 'DOWN']}
        gaps = 0
        if 'DASH' in words:
            i = words.index('DASH')
            gaps = {'DOUBLE': 2, 'TRIPLE': 3, 'QUADRUPLE': 4}[words[i - 1]]
            words = words[:i - 1] + words[i + 1:]
        pending, prefix = [], None
        for word in words:
            if word in sides:
                if prefix:
                    for s in sides[word]:
                        self.segment(g, s, prefix, gaps)
                else:
                    pending += sides[word]
            elif word in weights:
                if pending:
                    for s in pending:
                        self.segment(g, s, weights[word], gaps)
                    pending = []
                else:
                    prefix = weights[word]
        return g

    def block(self, c, g):
        w, h = self.w, self.h
        eighth = {0x2581: 1, 0x2582: 2, 0x2583: 3, 0x2584: 4, 0x2585: 5, 0x2586: 6, 0x2587: 7, 0x2588: 8}
        left = {0x2589: 7, 0x258A: 6, 0x258B: 5, 0x258C: 4, 0x258D: 3, 0x258E: 2, 0x258F: 1}
        if c == 0x2580:
            self.rect(g, 0, 0, w, h // 2)
        elif c in eighth:
            self.rect(g, 0, h - round(h * eighth[c] / 8), w, h)
        elif c in left:
            self.rect(g, 0, 0, round(w * left[c] / 8), h)
        elif c == 0x2590:
            self.rect(g, w // 2, 0, w, h)
        elif c in (0x2591, 0x2592, 0x2593):
            for y in range(h):
                for x in range(w):
                    g[y][x] = {0x2591: (x + 2 * y) % 4 == 0, 0x2592: (x + y) % 2 == 0,
                               0x2593: (x + 2 * y) % 4 != 0}[c]
        elif c == 0x2594:
            self.rect(g, 0, 0, w, max(1, h // 8))
        elif c == 0x2595:
            self.rect(g, w - max(1, w // 8), 0, w, h)
        else:
            name = unicodedata.name(chr(c))
            for part in name.replace('QUADRANT ', '').split(' AND '):
                upper = 'UPPER' in part
                lft = 'LEFT' in part
                self.rect(g, 0 if lft else w // 2, 0 if upper else h // 2,
                          w // 2 if lft else w, h // 2 if upper else h)
        return [[int(bool(v)) for v in row] for row in g]


def strike(paths):
    mono, cjk = (freetype.Face(p) for p in paths)
    for face in (mono, cjk):
        face.set_pixel_sizes(0, PX)
    mono.load_char('M')
    cw = mono.glyph.advance.x >> 6
    asc = mono.size.ascender >> 6
    ch = asc - (mono.size.descender >> 6)
    box = Box(cw, ch)
    own = {c for c, _ in mono.get_chars()}
    chars = sorted(own | {c for c, _ in cjk.get_chars()} | set(range(0x2500, 0x25A0)))
    flags = freetype.FT_LOAD_RENDER | freetype.FT_LOAD_TARGET_MONO
    index, bitmaps = [], bytearray()
    for c in chars:
        if c < 0x20 or 0x7F <= c < 0xA0:
            continue
        n = cells(c)
        w = n * cw
        if 0x2500 <= c < 0x25A0:
            g = box.glyph(c)
        else:
            face = mono if c in own else cjk
            face.set_transform(freetype.Matrix(0x10000, 0, 0, 0x10000), freetype.Vector(0, 0))
            face.load_char(chr(c), freetype.FT_LOAD_NO_BITMAP)
            advance = face.glyph.advance.x >> 6
            if advance > w:
                # A narrow character from the CJK font: squeeze it into its cell.
                face.set_transform(freetype.Matrix(0x10000 * w // advance, 0, 0, 0x10000), freetype.Vector(0, 0))
                advance = w
            face.load_char(chr(c), flags)
            bm = face.glyph.bitmap
            ox = face.glyph.bitmap_left + (w - advance) // 2
            oy = asc - face.glyph.bitmap_top
            g = [[0] * w for _ in range(ch)]
            for y in range(bm.rows):
                for x in range(bm.width):
                    if bm.buffer[y * bm.pitch + x // 8] & (0x80 >> (x % 8)):
                        if 0 <= ox + x < w and 0 <= oy + y < ch:
                            g[oy + y][ox + x] = 1
        index.append((c | (n - 1) << 24, len(bitmaps)))
        for row in g:
            for b in range(0, w, 8):
                byte = 0
                for x in range(b, min(b + 8, w)):
                    byte |= row[x] << (7 - (x - b))
                bitmaps.append(byte)
    # Wide characters the strike lacks still take two cells.
    wide = []
    for c in range(0x110000):
        if cells(c) == 2:
            if wide and wide[-1][1] == c - 1:
                wide[-1][1] = c
            else:
                wide.append([c, c])
    header = struct.pack('<4sHHHHII', b'RDF1', cw, ch, asc, PX, len(index), len(wide))
    body = b''.join(struct.pack('<II', key, offset) for key, offset in index)
    ranges = b''.join(struct.pack('<II', a, b) for a, b in wide)
    path = os.path.join(OUT, f'vibeoffice-mono-{PX}.rdf')
    with open(path, 'wb') as f:
        f.write(header + body + ranges + bytes(bitmaps))
    return path, cw, ch, len(index)


def main():
    os.makedirs(OUT, exist_ok=True)
    paths = fonts()
    path, cw, ch, count = strike(paths)
    # The repository's LICENSE is the Apache License 2.0 text the font is under.
    licence = os.path.join(ROOT, 'LICENSE')
    with open(licence, 'rb') as src, open(os.path.join(OUT, 'LICENSE-Apache-2.0.txt'), 'wb') as dst:
        dst.write(src.read())
    for p in paths + [path]:
        print(f'{os.path.relpath(p, ROOT)}: {os.path.getsize(p):,} bytes')
    print(f'strike: {count} characters, cell {cw}x{ch}, SHA-256 {sha256(open(path, "rb").read())}')


if __name__ == '__main__':
    main()
