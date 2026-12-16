# SPDX-License-Identifier: Apache-2.0
"""Client-side owned window caches and incremental software composition.

Canonical RGB332 or RGB565[/A8] bytes are immutable with respect to composition; XOR
never references the desktop or the expanded BGRA image. No font/GDI engine.
"""
import ctypes as C
import struct
from pathlib import Path
from . import scene_wire as S

class Rect(C.Structure):_fields_=[(n,C.c_int32) for n in ('x','y','w','h')]
class Layer(C.Structure):
    _fields_=[('pixels',C.POINTER(C.c_uint8))]+[(n,C.c_int32) for n in ('x','y','width','height','stride')]+[('format',C.c_uint32),('opaque',Rect*8),('nopaque',C.c_uint32)]
class Counters(C.Structure):
    _fields_=[(n,C.c_uint64) for n in ('pixels_written','source_bytes','destination_read_bytes','opaque_pixels','blended_pixels','transparent_pixels','layers_skipped')]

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

def frosted_surface(pixels, window, area, background, pixel_format):
    """Independent glass-v2 replay using prefix sums on the visible material."""
    import numpy as np
    x, y, width, height = area
    left, top = x - window['x'], y - window['y']
    samples = background[y:y+height, x:x+width, :3].astype(np.int32)
    for axis in (1, 0, 1, 0):
        length = samples.shape[axis]
        low = np.maximum(np.arange(length)-6, 0)
        high = np.minimum(np.arange(length)+7, length)
        size = (high-low).reshape((-1,1,1) if axis == 0 else (1,-1,1))
        sums = np.insert(samples.cumsum(axis=axis), 0, 0, axis=axis)
        samples = (sums.take(high, axis=axis)-sums.take(low, axis=axis)+size//2)//size
    rows = np.arange(top-1, top-1+height).reshape(-1,1,1)
    cols = np.arange(left-1, left-1+width).reshape(1,-1,1)
    luma = (samples @ np.array([[1],[2],[1]]))//4
    tint = 100 - 2*rows//3 + np.maximum(112-luma, 0)*3//8
    base = (samples*(256-tint) + np.array([255,244,221])*tint + 128)//256
    rim = np.choose(np.minimum(rows, 3), [136,24,10,0])
    u = 256*cols//(window['w']-2)
    distance = u - 72 + 2*rows
    falloff = np.maximum(0, 128**2 - distance**2)//64
    light = rim + np.maximum(u-160,0)*(rows+4)//88 + (82-2*rows)*falloff**2//65536
    result = (base*(256-light) + 255*light + 128)//256
    title = np.frombuffer(pixels, dtype=np.uint8).reshape(-1,window['w'],4)[top:top+height,left:left+width,:3]
    marker = [255,219,181] if pixel_format == 'RGB565' else [255,218,182]
    body = rows >= S.TITLE_HEIGHT
    dark = window['glass'] == S.DARK
    if dark:
        ink = [82,0,33] if pixel_format == 'RGB565' else [85,0,36]
        marker = np.where(body, ink, marker)
    weight, tint = (44, [13,8,6]) if dark else (94, [255,249,240])
    result = np.where(body, (samples*weight+np.array(tint)*(256-weight)+128)//256, result)
    mask = (title == marker).all(axis=2)
    title[mask] = result[mask]

class WindowCanvas:
    def __init__(self,width,height,codec,cache_limit=S.DEFAULT_CACHE,pixel_format="RGB332"):
        self.pixel_format=pixel_format;self.color_bytes=S.color_bytes(pixel_format)
        self.width=width;self.height=height;self.codec=codec;self.limit=cache_limit
        self.windows={};self.order=[];self.revision=0;self.dirty=set()
        self.desktop=bytearray(bytes((92,58,30,255))*width*height)
        lib=Path(__file__).resolve().parents[2]/'build/liblms-compose.so'
        self.lib=C.CDLL(str(lib));self.lib.lms_compose.argtypes=[C.POINTER(C.c_uint8),C.c_int32,C.c_int32,C.c_int32,Rect,C.POINTER(Layer),C.c_size_t,C.c_uint32,C.c_int,C.POINTER(Counters)];self.lib.lms_compose.restype=C.c_int
        self.stats=dict(composed_tiles=0,scene_messages=0,window_tiles=0,cache_bytes=0,source_bytes=0,destination_read_bytes=0)
    def damage(self,r):
        r=S.rect_intersection(r,(0,0,self.width,self.height))
        if r:
            x,y,w,h=r;cols=(self.width+63)//64
            for ty in range(y//64,(y+h-1)//64+1):
                for tx in range(x//64,(x+w-1)//64+1):self.dirty.add(ty*cols+tx)
    @staticmethod
    def bounds(v):
        """The window and its shadow (shadow-v1), which reaches SHADOW_REACH past the outline."""
        if not v['shadow']:return (v['x'],v['y'],v['w'],v['h'])
        l,t,r,b=v['shadow'];x=min(v['x'],l);y=min(v['y'],t)
        return (x,y,max(v['x']+v['w'],r+S.SHADOW_REACH)-x,max(v['y']+v['h'],b+S.SHADOW_REACH)-y)
    def apply_scene(self,raw):
        revision,entries=S.decode_scene(raw,self.limit,self.pixel_format)
        if revision!=self.revision+1:raise ValueError('scene revision')
        # Validate every entry BEFORE mutating live state or allocating caches.
        for ident,epoch,x,y,w,h,flags in entries:
            old=self.windows.get(ident)
            if old and (epoch<old['epoch'] or (epoch==old['epoch'] and (w,h,flags&S.ALPHA)!=(old['w'],old['h'],old['alpha']))):raise ValueError('window epoch')
        # A window's shadow outlines it and its frame entries, under them all.
        shadows=[None]*len(entries);first=0;box=None
        for i,(ident,epoch,x,y,w,h,flags) in enumerate(entries):
            box=(x,y,x+w,y+h) if box is None else (min(box[0],x),min(box[1],y),max(box[2],x+w),max(box[3],y+h))
            if not flags&S.FRAME:shadows[first]=box if flags&S.SHADOW else None;first=i+1;box=None
        old_order=self.order;new={};order=[]
        for (ident,epoch,x,y,w,h,flags),shadow in zip(entries,shadows):
            v=self.windows.get(ident);fresh=v is None or v['epoch']!=epoch;alpha=flags&S.ALPHA
            if fresh:
                if v:self.damage(self.bounds(v))
                v=dict(id=ident,epoch=epoch,w=w,h=h,alpha=alpha,shadow=None,
                    raw=bytearray(w*h*(self.color_bytes+alpha)),bgra=bytearray(bytes((224,224,224,255))*w*h),seen=set(),x=x,y=y)
            if flags&S.GLASS != v.get('glass', 0):self.damage(self.bounds(v))
            v['glass']=flags&S.GLASS
            before=self.bounds(v);v['x']=x;v['y']=y;v['shadow']=shadow
            if fresh or self.bounds(v)!=before:self.damage(before);self.damage(self.bounds(v))
            new[ident]=v;order.append(ident)
        for ident,v in self.windows.items():
            if ident not in new:self.damage(self.bounds(v))
        if order!=old_order:
            # Only on a stack change. Content updates don't traverse this path.
            for v in self.windows.values():self.damage(self.bounds(v))
            for v in new.values():self.damage(self.bounds(v))
        self.windows=new;self.order=order;self.revision=revision;self.stats['scene_messages']+=1
        self.stats['cache_bytes']=sum(len(v['raw'])+len(v['bgra']) for v in new.values())
    def apply_tile(self,raw):
        if len(raw)<S.TILE_HEAD.size:raise ValueError('short window tile')
        ident,epoch,x,y,w,h,fmt=S.TILE_HEAD.unpack_from(raw)
        v=self.windows.get(ident)
        if not v or epoch!=v['epoch']:raise ValueError('unknown window/epoch')
        if fmt in (8, 9):
            if (x%64 or y%32 or x+w > v['w'] or y+h > v['h']
                    or w%64 and x+w != v['w'] or h%32 and y+h != v['h']):
                raise ValueError('invalid patch bounds')
            source = v if fmt == 9 else None
            for dx, dy, cw, ch, pixels in patch_cells(raw[S.TILE_HEAD.size:], w, h, self.color_bytes+v['alpha'], self.codec, source):
                self.apply_tile(S.TILE_HEAD.pack(ident, epoch, x+dx, y+dy, cw, ch, 0) + pixels)
            return
        if fmt>7 or x%S.TW or y%S.TH or not 0<=x<v['w'] or not 0<=y<v['h'] or w!=min(S.TW,v['w']-x) or h!=min(S.TH,v['h']-y):raise ValueError('window tile bounds')
        stride=v['w']*(self.color_bytes+v['alpha']);n=w*h*(self.color_bytes+v['alpha']);rowbytes=w*(self.color_bytes+v['alpha']);tile=(x,y)
        if fmt&2 and tile not in v['seen']:raise ValueError('missing window delta base')
        data=raw[S.TILE_HEAD.size:]
        if fmt&4:data=palette_pixels(data,w*h,self.color_bytes+v['alpha'],fmt&1,self.codec)
        elif fmt&1:data=self.codec.decompress(data,n)
        if len(data)!=n:raise ValueError('window tile length')
        if fmt&2:
            base=b''.join(v['raw'][(y+j)*stride+x*(self.color_bytes+v['alpha']):(y+j)*stride+x*(self.color_bytes+v['alpha'])+rowbytes] for j in range(h))
            data=self.codec.xor(data,base)
        for j in range(h):
            off=(y+j)*stride+x*(self.color_bytes+v['alpha']);v['raw'][off:off+rowbytes]=data[j*rowbytes:(j+1)*rowbytes]
        self.codec.window_expand(data,w,h,v['alpha'],v['bgra'],v['w'],v['h'],x,y,self.pixel_format)
        v['seen'].add(tile);self.damage((v['x']+x,v['y']+y,w,h));self.stats['window_tiles']+=1
    def bands(self,v):
        """shadow-v1: the window's shadow as premultiplied black layers right of and below its outline, on the canvas."""
        key=(v['shadow'],self.width,self.height)
        if v.get('bands',(None,))[0]!=key:
            l,t,r,b=o=v['shadow'];n=S.SHADOW_REACH;bands=[]
            for band in ((r,t,n,b-t+n),(l,b,r-l,n)):
                if c:=S.rect_intersection(band,(0,0,self.width,self.height)):
                    x,y,w,h=c;bands.append((x,y,w,h,bytearray(b''.join(bytes((0,0,0,S.shadow(o,i,j))) for j in range(y,y+h) for i in range(x,x+w)))))
            v['bands']=(key,bands)
        return v['bands'][1]
    def compose(self):
        if not self.dirty:return 0
        refs=[];layers=[];captions={}
        for ident in self.order:
            v=self.windows[ident]
            if v['shadow']:layers+=[(x,y,w,h,pixels,0) for x,y,w,h,pixels in self.bands(v)]
            if v['glass']:captions[len(layers)]=v
            layers.append((v['x'],v['y'],v['w'],v['h'],v['bgra'],0 if v['alpha'] else 1))
        arr=(Layer*len(layers))()
        for i,(x,y,w,h,pixels,fmt) in enumerate(layers):
            if i in captions:
                material=captions[i]['glass']
                extent={S.TITLE:S.TITLE_HEIGHT,S.TOOLBAR:S.TITLE_HEIGHT+S.TOOLBAR_HEIGHT,S.DARK:h-2}[material]
                area=S.rect_intersection((x+1,y+1,w-2,min(h-2,extent)),(0,0,self.width,self.height))
                if area:
                    import numpy as np
                    backdrop=np.empty((self.height,self.width,4),dtype=np.uint8)
                    ptr=backdrop.ctypes.data_as(C.POINTER(C.c_uint8))
                    rc=self.lib.lms_compose(ptr,self.width,self.height,self.width*4,Rect(*area),arr,i,S.BACKGROUND,0,C.byref(Counters()))
                    if rc:raise ValueError('caption composition bounds')
                    pixels=bytearray(pixels)
                    frosted_surface(pixels,captions[i],area,backdrop,self.pixel_format)
                    self.damage(area)
            ref=(C.c_uint8*len(pixels)).from_buffer(pixels);refs.append(ref)
            arr[i].pixels=C.cast(ref,C.POINTER(C.c_uint8));arr[i].x=x;arr[i].y=y;arr[i].width=w;arr[i].height=h;arr[i].stride=w*4;arr[i].format=fmt;arr[i].nopaque=0
        dst=(C.c_uint8*len(self.desktop)).from_buffer(self.desktop);cols=(self.width+63)//64;st=Counters()
        for t in sorted(self.dirty):
            rc=self.lib.lms_compose(dst,self.width,self.height,self.width*4,Rect(t%cols*64,t//cols*64,64,64),arr,len(arr),S.BACKGROUND,0,C.byref(st))
            if rc:raise ValueError('client composition bounds')
        n=len(self.dirty);self.dirty.clear();self.stats['composed_tiles']+=n;self.stats['source_bytes']+=st.source_bytes;self.stats['destination_read_bytes']+=st.destination_read_bytes;return n
    def image(self):
        from PIL import Image
        self.compose();return Image.frombytes('RGB',(self.width,self.height),bytes(self.desktop),'raw','BGRX')
