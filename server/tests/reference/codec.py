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
    def window_expand(self,data,w,h,alpha,dst,dw,dh,x,y,pixel_format='RGB332'):
        step=color_bytes(pixel_format)
        if len(data)!=w*h*(step+alpha) or len(dst)!=dw*dh*4:raise ValueError('window expand length')
        ref=(C.c_uint8*len(dst)).from_buffer(dst)
        if self.p.rd_window_expand(data,w,h,alpha,step,ref,dw,dh,x,y):raise ValueError('window expand bounds')
    def xor(self,a,b):
        if len(a)!=len(b):raise ValueError('xor length')
        out=C.create_string_buffer(len(a));self.p.rd_xor(a,b,out,len(a));return out.raw
    def decompress(self,data,n,limit=6144):
        if not 0<n<=limit:raise ValueError('tile size')
        out=C.create_string_buffer(n);rc=self.lz.LZ4_decompress_safe(data,out,len(data),n)
        if rc!=n:raise ValueError('invalid LZ4 block')
        return out.raw
