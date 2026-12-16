# SPDX-License-Identifier: Apache-2.0
"""windows-v1 (an explicitly negotiated RDH1 extension).

SCENE is a complete atomic, bottom-to-top geometry snapshot (<=128 entries).
Pixels are independent per-window delta bases, never the composited output.
64x32 cells bound decoded pixels to 4096 bytes in RGB332+A8 or 6144 in RGB565+A8.
"""
import struct
MODE='windows-v1'
TW,TH=64,32
MAX_WINDOWS=128
DEFAULT_CACHE=192*1024*1024
MAX_CACHE=512*1024*1024
SCENE_HEAD=struct.Struct('!II')           # revision, count
ENTRY=struct.Struct('!IIiiHHB')           # id, epoch, x, y, w, h, flags
ALPHA,SHADOW,FRAME=1,2,4                  # flags; SHADOW and FRAME are shadow-v1's
GLASS=24
TITLE=8
TOOLBAR=16
DARK=24
TITLE_HEIGHT=30
TOOLBAR_HEIGHT=27
SHADOW_REACH=12
TILE_HEAD=struct.Struct('!IIHHHHB')        # id, epoch, x, y, w, h, encoding
BACKGROUND=0xff1e3a5c
PLACEHOLDER=0xffe0e0e0

def rect_intersection(a,b):
    x=max(a[0],b[0]);y=max(a[1],b[1]);r=min(a[0]+a[2],b[0]+b[2]);d=min(a[1]+a[3],b[1]+b[3])
    return (x,y,r-x,d-y) if x<r and y<d else None

def encode_scene(revision,entries):
    if not 0<revision<=0xffffffff or len(entries)>MAX_WINDOWS:raise ValueError('scene bounds')
    return SCENE_HEAD.pack(revision,len(entries))+b''.join(ENTRY.pack(*e) for e in entries)

def color_bytes(pixel_format):
    if pixel_format=='RGB332':return 1
    if pixel_format=='RGB565':return 2
    raise ValueError('unknown pixel format')

def decode_scene(raw,cache_limit=DEFAULT_CACHE,pixel_format='RGB332'):
    step=color_bytes(pixel_format)
    if len(raw)<SCENE_HEAD.size:raise ValueError('short scene')
    revision,n=SCENE_HEAD.unpack_from(raw)
    if revision==0 or n>MAX_WINDOWS or len(raw)!=SCENE_HEAD.size+n*ENTRY.size:raise ValueError('scene size')
    entries=[];ids=set();need=0
    for i in range(n):
        e=ENTRY.unpack_from(raw,SCENE_HEAD.size+i*ENTRY.size);ident,epoch,x,y,w,h,flags=e
        if not ident or not epoch or ident in ids or not 0<w<=8192 or not 0<h<=8192 or flags>31 or flags&FRAME and flags&SHADOW or not -32768<=x<=32768 or not -32768<=y<=32768:raise ValueError('scene descriptor')
        if flags&GLASS and (flags&ALPHA or w<3 or h<TITLE_HEIGHT+2):raise ValueError('glass descriptor')
        ids.add(ident);need+=w*h*(4+step+(flags&ALPHA));entries.append(e)
    if entries and entries[-1][6]&FRAME:raise ValueError('scene descriptor')
    if need>cache_limit:raise ValueError('client window cache limit')
    return revision,entries

def shadow(outline,x,y):
    """shadow-v1: the alpha of premultiplied black at (x, y) under the shadow of outline (l, t, r, b)."""
    l,t,r,b=outline
    if l<=x<r and t<=y<b:return 0
    reach=lambda u,a,z:max(0,min(SHADOW_REACH,min(u,z)-max(u-SHADOW_REACH,a)))
    return reach(x,l,r)*reach(y,t,b)
