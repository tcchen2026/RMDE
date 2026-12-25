# SPDX-License-Identifier: Apache-2.0
"""windows-v1 (an explicitly negotiated RDH1 extension).

SCENE is a complete atomic, bottom-to-top geometry snapshot (<=128 entries).
Pixels are independent per-window delta bases, never the composited output.
64x32 cells bound decoded pixels to 4096 bytes in RGB332+A8 or 6144 in RGB565+A8.
"""
import struct
MODE='windows-v1'
CHROME='chrome-v1'
GLASS_EXTENSION='glass-v3'
TW,TH=64,32
MAX_WINDOWS=128
DEFAULT_CACHE=192*1024*1024
MAX_CACHE=512*1024*1024
SCENE_HEAD=struct.Struct('!II')           # revision, count
ENTRY=struct.Struct('!IIiiHHB')           # id, epoch, x, y, w, h, flags
ALPHA,FLOATING,FRAME,ACTIVE,DEEP=1,2,4,32,64  # flags; chrome-v1 has FLOATING, FRAME and ACTIVE
GLASS=24                                  # glass-v3, over ALPHA
LIGHT,DARK=8,16
TILE_HEAD=struct.Struct('!IIHHHHB')        # id, epoch, x, y, w, h, encoding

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
        if not ident or not epoch or ident in ids or not 0<w<=8192 or not 0<h<=8192 or flags>127 or flags&FRAME and flags&(FLOATING|ACTIVE) or not -32768<=x<=32768 or not -32768<=y<=32768:raise ValueError('scene descriptor')
        if flags&GLASS==GLASS or flags&GLASS and not flags&ALPHA:raise ValueError('glass descriptor')
        ids.add(ident);need+=w*h*(4+(2 if flags&DEEP else step)+(flags&ALPHA));entries.append(e)
    if entries and entries[-1][6]&FRAME:raise ValueError('scene descriptor')
    if need>cache_limit:raise ValueError('client window cache limit')
    return revision,entries
