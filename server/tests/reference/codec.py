# SPDX-License-Identifier: Apache-2.0
import ctypes as C, ctypes.util
from pathlib import Path
from .scene_wire import color_bytes
ROOT=Path(__file__).resolve().parents[2]
class Codec:
    def __init__(self):
        self.p=C.CDLL(str(ROOT/'build/librd-pixels.so'))
        self.p.rd_xor.argtypes=[C.c_void_p,C.c_void_p,C.c_void_p,C.c_size_t]
        path=C.util.find_library('lz4')
        if not path:raise RuntimeError('reference decoder requires liblz4')
        self.lz=C.CDLL(path)
        self.lz.LZ4_decompress_safe.argtypes=[C.c_void_p,C.c_void_p,C.c_int,C.c_int]
        self.lz.LZ4_decompress_safe.restype=C.c_int
        self.p.rd_window_expand.argtypes=[C.c_void_p]+[C.c_int]*4+[C.c_void_p]+[C.c_int]*4
        self.p.rd_window_expand.restype=C.c_int
        self.p.rd_viewer.restype=C.c_void_p
        self.p.rd_viewer_free.argtypes=[C.c_void_p]
        # What joint cells have taught, by slot.
        self.viewer=self.p.rd_viewer()
        if not self.viewer:raise MemoryError()
        self.p.rd_cells.argtypes=[C.c_void_p,C.c_void_p,C.c_size_t]+[C.c_int]*6+[C.c_void_p]*3
        self.p.rd_cells.restype=C.c_int
        self.p.rd_slots.argtypes=[C.c_void_p,C.c_size_t,C.c_int,C.c_int,C.c_void_p]
        self.p.rd_slots.restype=C.c_int
    def __del__(self):
        if getattr(self,'viewer',None):self.p.rd_viewer_free(self.viewer)
    def window_expand(self,data,w,h,alpha,dst,dw,dh,x,y,pixel_format='RGB332'):
        step=color_bytes(pixel_format)
        if len(data)!=w*h*(step+alpha) or len(dst)!=dw*dh*4:raise ValueError('window expand length')
        ref=(C.c_uint8*len(dst)).from_buffer(dst)
        if self.p.rd_window_expand(data,w,h,alpha,step,ref,dw,dh,x,y):raise ValueError('window expand bounds')
    def cells(self,data,window,y,h):
        """Decodes joint cells into a window's canonical bytes and returns where they are."""
        places=[(x,top) for top in range(0,window['h'],32) for x in range(0,window['w'],64)]
        valid=(C.c_uint8*len(places))(*(place in window['seen'] for place in places))
        changed=(C.c_uint8*len(places))()
        raw=(C.c_uint8*len(window['raw'])).from_buffer(window['raw'])
        alpha=int(bool(window['alpha']))
        if self.p.rd_cells(self.viewer,data,len(data),window['w'],window['h'],y,h,window['step']-alpha,alpha,raw,valid,changed)<0:
            raise ValueError('invalid joint cells')
        return [place for place,new in zip(places,changed) if new]
    def slots(self,data,first,end):
        """The cells and slots that a packet keeps or recalls."""
        pairs=(C.c_int*2048)();n=self.p.rd_slots(data,len(data),first,end,pairs)
        if n<0:raise ValueError('invalid list of slots')
        return list(zip(pairs[:2*n:2],pairs[1:2*n:2]))
    def xor(self,a,b):
        if len(a)!=len(b):raise ValueError('xor length')
        out=C.create_string_buffer(len(a));self.p.rd_xor(a,b,out,len(a));return out.raw
    def decompress(self,data,n,limit=6144):
        if not 0<n<=limit:raise ValueError('tile size')
        out=C.create_string_buffer(n);rc=self.lz.LZ4_decompress_safe(data,out,len(data),n)
        if rc!=n:raise ValueError('invalid LZ4 block')
        return out.raw
