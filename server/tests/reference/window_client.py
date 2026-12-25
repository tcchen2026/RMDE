# SPDX-License-Identifier: Apache-2.0
"""Client-side owned window caches and the desktop composed from them.

Canonical RGB332 or RGB565[/A8] bytes are immutable with respect to composition; XOR
never references the desktop or the expanded BGRA image. No font/GDI engine.
"""
import struct
from . import look, scene_wire as S

def palette_pixels(data, pixels, step, compressed, codec):
    if not data or not 1 <= data[0] <= 16 or len(data) < 1+data[0]*step:
        raise ValueError('invalid tile palette')
    count = data[0]
    colors = [data[1+i*step:1+(i+1)*step] for i in range(count)]
    data = data[1+count*step:]
    if count == 1:
        if compressed or data:
            raise ValueError('invalid solid tile')
        return colors[0]*pixels
    bits = 1 if count <= 2 else 2 if count <= 4 else 4
    size = (pixels*bits+7)//8
    if compressed:
        data = codec.decompress(data, size)
    if len(data) != size:
        raise ValueError('invalid palette length')
    raw = bytearray()
    for pos in range(0, pixels*bits, bits):
        index = data[pos//8] >> (8-bits-pos%8) & ((1<<bits)-1)
        if index >= count:
            raise ValueError('invalid palette index')
        raw.extend(colors[index])
    return bytes(raw)

def patch_header(encoded, width, height, step, codec):
    if len(encoded) < 5 or not 0 < width <= 1024 or not 0 < height <= 512:
        raise ValueError('invalid patch dimensions')
    size = int.from_bytes(encoded[:4], 'big')
    data = codec.decompress(encoded[4:], size, 131072)
    count = data[0]
    cols = (width+63)//64
    cells = cols*((height+31)//32)
    header = 1+count*step+(cells+7)//8
    if not 1 <= count <= 128 or len(data) < header:
        raise ValueError('invalid patch header')
    colors = [data[1+i*step:1+(i+1)*step] for i in range(count)]
    bitmap = int.from_bytes(data[1+count*step:header], 'little')
    if not bitmap or bitmap >> cells:
        raise ValueError('invalid patch bitmap')
    return colors, bitmap, memoryview(data)[header:]

def patch_rects(width, height, bitmap):
    cols = (width+63)//64
    for i in range(cols*((height+31)//32)):
        if bitmap & (1 << i):
            x, y = i%cols*64, i//cols*32
            yield x, y, min(64, width-x), min(32, height-y)

def mask_pixels(data, width, height, count):
    pixels = bytearray(width*height)
    indexed = count > 4
    for index in range(1, 2 if indexed else count):
        if len(data) < 2:
            raise ValueError('short patch mask')
        bands = int.from_bytes(data[:2], 'big')
        data = data[2:]
        bottom = 0
        for _ in range(bands):
            if len(data) < 7:
                raise ValueError('short patch band')
            x, y, w, h = struct.unpack_from('!HHHB', data)
            data = data[7:]
            n = (h+7)//8
            if not w or x+w > width or y < bottom or not 1 <= h <= 16 or y+h > height or n*w > len(data):
                raise ValueError('invalid patch band')
            bottom = y+h
            columns, data = data[:n*w], data[n*w:]
            for dx in range(w):
                bits = int.from_bytes(columns[n*dx:n*(dx+1)], 'little')
                if bits >> h:
                    raise ValueError('invalid patch padding')
                while bits:
                    row = y+(bits & -bits).bit_length()-1
                    if indexed:
                        if not data or not 0 < data[0] < count:
                            raise ValueError('invalid patch colour')
                        pixels[row*width+x+dx] = data[0]
                        data = data[1:]
                    else:
                        pixels[row*width+x+dx] = index
                    bits &= bits-1
    if data:
        raise ValueError('trailing patch data')
    return pixels

def pattern_pixels(data, width, height, colors, step, window):
    def take(size):
        nonlocal data
        if len(data) < size:
            raise ValueError('short pattern data')
        part, data = data[:size], data[size:]
        return part

    count = int.from_bytes(take(2), 'big')
    if not 1 <= count <= 256:
        raise ValueError('invalid pattern count')
    palette = {color: i for i, color in enumerate(colors)}
    shapes = []
    for _ in range(count):
        size, kind = take(2)
        w, h = 1+(size >> 4), 1+(size & 15)
        if kind == 0:
            indices = take(w*h)
            if max(indices) >= len(colors):
                raise ValueError('invalid pattern colour')
        elif kind == 1:
            x, y = struct.unpack('!HH', take(4))
            if x+w > window['w'] or y+h > window['h']:
                raise ValueError('invalid pattern source bounds')
            indices = bytearray()
            for row in range(y, y+h):
                for col in range(x, x+w):
                    if (col//64*64, row//32*32) not in window['seen']:
                        raise ValueError('unseen pattern source')
                    at = (row*window['w']+col)*step
                    pixel = bytes(window['raw'][at:at+step])
                    if pixel not in palette:
                        raise ValueError('pattern source outside palette')
                    indices.append(palette[pixel])
        else:
            raise ValueError('invalid pattern kind')
        shapes.append((w, h, indices))
    pixels = bytearray(width*height)
    bottom = 0
    while data:
        y, h, n = struct.unpack('!HBH', take(5))
        if y < bottom or not 1 <= h <= 16 or y+h > height or not 1 <= n <= width:
            raise ValueError('invalid pattern band')
        bottom, right = y+h, 0
        for _ in range(n):
            gap, ident = struct.unpack('!HB', take(3))
            if ident >= len(shapes):
                raise ValueError('invalid pattern index')
            w, sh, indices = shapes[ident]
            x, top = right+(gap >> 4), y+(gap & 15)
            if x+w > width or top+sh > bottom:
                raise ValueError('invalid pattern placement')
            for row in range(sh):
                start = (top+row)*width+x
                pixels[start:start+w] = indices[row*w:(row+1)*w]
            right = x+w
    if not bottom:
        raise ValueError('missing pattern bands')
    return pixels

def patch_cells(encoded, width, height, step, codec, source=None):
    colors, bitmap, data = patch_header(encoded, width, height, step, codec)
    if source is None:
        pixels = mask_pixels(data, width, height, len(colors))
    else:
        pixels = pattern_pixels(data, width, height, colors, step, source)
    for x, y, w, h in patch_rects(width, height, bitmap):
        indices = b''.join(pixels[j*width+x:j*width+x+w] for j in range(y, y+h))
        yield x, y, w, h, b''.join(colors[c] for c in indices)

class WindowCanvas:
    def __init__(self, width, height, codec, cache_limit=S.DEFAULT_CACHE, pixel_format='RGB332'):
        S.color_bytes(pixel_format)
        self.pixel_format, self.codec, self.limit = pixel_format, codec, cache_limit
        self.windows, self.order, self.revision = {}, [], 0
        self.resize(width, height)

    def resize(self, width, height):
        """A new desktop over the same window caches (resize-v1)."""
        self.width, self.height, self.dirty = width, height, True

    def apply_scene(self, raw):
        revision, entries = S.decode_scene(raw, self.limit, self.pixel_format)
        if revision != self.revision+1:
            raise ValueError('scene revision')
        shape = lambda w, h, flags: (w, h, flags & (S.ALPHA | S.DEEP))
        # Validate every entry before changing anything.
        for ident, epoch, x, y, w, h, flags in entries:
            old = self.windows.get(ident)
            if old and (epoch < old['epoch'] or epoch == old['epoch'] and shape(w, h, flags) != old['shape']):
                raise ValueError('window epoch')
        windows = {}
        for ident, epoch, x, y, w, h, flags in entries:
            window = self.windows.get(ident)
            if window is None or window['epoch'] != epoch:
                alpha = flags & S.ALPHA
                form = 'RGB565' if flags & S.DEEP else self.pixel_format
                step = S.color_bytes(form)+alpha
                # An opaque window waits in grey, a translucent one unseen.
                waiting = bytes(4) if alpha else bytes((224, 224, 224, 255))
                window = dict(id=ident, epoch=epoch, w=w, h=h, alpha=alpha, shape=shape(w, h, flags),
                              format=form, step=step, raw=bytearray(w*h*step), bgra=bytearray(waiting*(w*h)), seen=set())
            glass = {S.LIGHT: 'light', S.DARK: 'dark'}.get(flags & S.GLASS)
            window.update(x=x, y=y, flags=flags, glass=glass)
            windows[ident] = window
        self.windows, self.order = windows, [entry[0] for entry in entries]
        self.revision, self.dirty = revision, True

    def layers(self):
        """The windows from the bottom up with (outline, active, lowest) of the floating ones: a window's outline
        takes in the frame entries just below it, and its lowest entry casts the shadow."""
        out, below = [], []
        for ident in self.order:
            window = self.windows[ident]
            below.append(window)
            if window['flags'] & S.FRAME:
                continue
            chrome = None
            if window['flags'] & S.FLOATING:
                outline = (min(w['x'] for w in below), min(w['y'] for w in below),
                           max(w['x']+w['w'] for w in below), max(w['y']+w['h'] for w in below))
                chrome = outline, bool(window['flags'] & S.ACTIVE)
            out += [(w, chrome and (*chrome, i == 0)) for i, w in enumerate(below)]
            below = []
        return out

    def expand(self, window, x, y, w, h):
        """The BGRA of a rectangle, again from the canonical bytes."""
        step, stride = window['step'], window['w']*window['step']
        data = b''.join(window['raw'][(y+j)*stride+x*step:(y+j)*stride+(x+w)*step] for j in range(h))
        self.codec.window_expand(data, w, h, window['alpha'], window['bgra'], window['w'], window['h'], x, y, window['format'])
        self.dirty = True

    def apply_tile(self, raw):
        if len(raw) < S.TILE_HEAD.size:
            raise ValueError('short window tile')
        ident, epoch, x, y, w, h, fmt = S.TILE_HEAD.unpack_from(raw)
        v = self.windows.get(ident)
        if not v or epoch != v['epoch']:
            raise ValueError('unknown window/epoch')
        step = v['step']
        if fmt in (8, 9):
            if (x%64 or y%32 or x+w > v['w'] or y+h > v['h']
                    or w%64 and x+w != v['w'] or h%32 and y+h != v['h']):
                raise ValueError('invalid patch bounds')
            source = v if fmt == 9 else None
            for dx, dy, cw, ch, pixels in patch_cells(raw[S.TILE_HEAD.size:], w, h, step, self.codec, source):
                self.apply_tile(S.TILE_HEAD.pack(ident, epoch, x+dx, y+dy, cw, ch, 0) + pixels)
            return
        if (fmt > 7 or x%S.TW or y%S.TH or not 0 <= x < v['w'] or not 0 <= y < v['h']
                or w != min(S.TW, v['w']-x) or h != min(S.TH, v['h']-y)):
            raise ValueError('window tile bounds')
        size, row, stride = w*h*step, w*step, v['w']*step
        if fmt&2 and (x, y) not in v['seen']:
            raise ValueError('missing window delta base')
        data = raw[S.TILE_HEAD.size:]
        if fmt&4:
            data = palette_pixels(data, w*h, step, fmt&1, self.codec)
        elif fmt&1:
            data = self.codec.decompress(data, size)
        if len(data) != size:
            raise ValueError('window tile length')
        starts = [(y+j)*stride+x*step for j in range(h)]
        if fmt&2:
            data = self.codec.xor(data, b''.join(v['raw'][at:at+row] for at in starts))
        for j, at in enumerate(starts):
            v['raw'][at:at+row] = data[j*row:(j+1)*row]
        self.expand(v, x, y, w, h)
        v['seen'].add((x, y))

    def compose(self):
        """Leaves the desktop's BGRA bytes in `desktop`."""
        if self.dirty:
            self.desktop, self.dirty = look.compose(self.width, self.height, self.layers()), False

    def image(self):
        from PIL import Image
        self.compose()
        return Image.frombytes('RGB', (self.width, self.height), bytes(self.desktop), 'raw', 'BGRX')
