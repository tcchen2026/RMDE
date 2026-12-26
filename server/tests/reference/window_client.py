# SPDX-License-Identifier: Apache-2.0
"""Client-side owned window caches and the desktop composed from them.

Canonical RGB332 or RGB565[/A8] bytes are immutable with respect to composition; XOR
never references the desktop or the expanded BGRA image. No font/GDI engine.
"""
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

class WindowCanvas:
    def __init__(self, width, height, codec, cache_limit=S.DEFAULT_CACHE, pixel_format='RGB332'):
        S.color_bytes(pixel_format)
        self.pixel_format, self.codec, self.limit = pixel_format, codec, cache_limit
        self.windows, self.order, self.revision = {}, [], 0
        self.history = {}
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

    def kept(self, v, pairs, keep):
        """Copies cells to slots, or slots to cells, whose places it returns."""
        step, stride, cols = v['step'], v['w']*v['step'], -(-v['w']//S.TW)
        copies = []
        for cell, slot in pairs:
            x, y = cell%cols*S.TW, cell//cols*S.TH
            w, h = min(S.TW, v['w']-x), min(S.TH, v['h']-y)
            rows = [(slice((y+j)*stride+x*step, (y+j)*stride+(x+w)*step), slice(j*w*step, (j+1)*w*step)) for j in range(h)]
            copies.append((slot, (x, y), (w, h, v['format'], v['alpha']), rows))
        if keep:
            if any(place not in v['seen'] for _, place, _, _ in copies):
                raise ValueError('a cell to keep has no pixels')
            for slot, _, kind, rows in copies:
                self.history[slot] = kind, b''.join(v['raw'][there] for there, _ in rows)
            return []
        if any(self.history.get(slot, [None])[0] != kind for slot, _, kind, _ in copies):
            raise ValueError('no such cell was kept')
        for slot, _, _, rows in copies:
            for there, here in rows:
                v['raw'][there] = self.history[slot][1][here]
        return [place for _, place, _, _ in copies]

    def apply_tile(self, raw):
        if len(raw) < S.TILE_HEAD.size:
            raise ValueError('short window tile')
        ident, epoch, x, y, w, h, fmt = S.TILE_HEAD.unpack_from(raw)
        v = self.windows.get(ident)
        if not v or epoch != v['epoch']:
            raise ValueError('unknown window/epoch')
        step, cols = v['step'], -(-v['w']//S.TW)
        if fmt in (8, 9, 10):
            if x or w != v['w'] or y%S.TH or not h or y+h > v['h'] or h%S.TH and y+h != v['h']:
                raise ValueError('window tile bounds')
            body = raw[S.TILE_HEAD.size:]
            if fmt == 8:
                places = self.codec.cells(body, v, y, h)
            else:
                places = self.kept(v, self.codec.slots(body, y//S.TH*cols, -(-(y+h)//S.TH)*cols), fmt == 9)
            for x, y in places:
                self.expand(v, x, y, min(S.TW, v['w']-x), min(S.TH, v['h']-y))
                v['seen'].add((x, y))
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
