#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
import ctypes as C, json, random, sys, time
from pathlib import Path
import numpy as np
R=Path(__file__).resolve().parents[2];sys.path.insert(0,str(R/'tests'))
from reference.window_client import Rect,Layer,Counters,WindowCanvas
from reference.codec import Codec
LIB=WindowCanvas(1,1,Codec()).lib
rng=np.random.default_rng(20260918);pr=random.Random(109)

def native(dst,layers,dirty,mode=0):
    refs=[];ls=(Layer*len(layers))()
    for i,(arr,x,y,fmt,opa) in enumerate(layers):
        refs.append(arr);l=ls[i];l.pixels=arr.ctypes.data_as(C.POINTER(C.c_uint8));l.x=x;l.y=y;l.width=arr.shape[1];l.height=arr.shape[0];l.stride=arr.strides[0];l.format=fmt;l.nopaque=len(opa)
        for j,r in enumerate(opa):l.opaque[j]=Rect(*r)
    st=Counters();rc=LIB.lms_compose(dst.ctypes.data_as(C.POINTER(C.c_uint8)),dst.shape[1],dst.shape[0],dst.strides[0],Rect(*dirty),ls,len(layers),0xff1e3a5c,mode,C.byref(st));assert rc==0
    return {f:int(getattr(st,f)) for f,_ in Counters._fields_}

def reference(dst,layers,rect,mode):
    ox,oy,w,h=rect;x0=max(0,ox);y0=max(0,oy);x1=min(dst.shape[1],ox+w);y1=min(dst.shape[0],oy+h)
    if w<=0 or h<=0:return
    for y in range(y0,y1):
        for x in range(x0,x1):
            out=[92,58,30,255]
            for a,lx,ly,fmt,opa in layers:
                if not (0<=x-lx<a.shape[1] and 0<=y-ly<a.shape[0]):continue
                src=list(map(int,a[y-ly,x-lx]));alpha=255 if fmt==1 else src[3]
                if alpha==0 or (mode==1 and alpha<128):continue
                if alpha==255 or mode==1:out=src[:3]+[255]
                else:out=[min(255,src[q]+(out[q]*(255-alpha)+127)//255) for q in range(3)]+[255]
            dst[y,x]=out

for trial in range(600):
    h,w=pr.randint(5,42),pr.randint(5,52);layers=[]
    for _ in range(pr.randrange(6)):
        lh,lw=pr.randint(1,45),pr.randint(1,55);fmt=pr.randrange(2);arr=rng.integers(0,256,(lh,lw,4),dtype=np.uint8)
        if fmt==0:
            arr[...,:3]=((arr[...,:3].astype(np.uint16)*arr[...,3,None].astype(np.uint16))//255).astype(np.uint8)
        if trial%7==0:arr[...,3]=255
        opa=[(0,0,lw,lh)] if np.all(arr[...,3]==255) else []
        layers.append((arr,pr.randint(-20,35),pr.randint(-18,26),fmt,opa))
    dst=rng.integers(0,256,(h,w,4),dtype=np.uint8);expect=dst.copy();dirty=(pr.randint(-10,w),pr.randint(-10,h),pr.randint(1,w+20),pr.randint(1,h+20));mode=trial%2
    reference(expect,layers,dirty,mode);native(dst,layers,dirty,mode)
    assert np.array_equal(dst,expect),(trial,np.argwhere(dst!=expect)[:5])
# Explicit destination-free opaque fast path, covered lower layer.
a=np.full((64,64,4),[40,50,60,255],np.uint8);b=np.full((64,64,4),[70,80,90,255],np.uint8);d=np.zeros((64,64,4),np.uint8)
st=native(d,[(a,0,0,1,[]),(b,0,0,1,[])],(0,0,64,64));assert st['layers_skipped']==1 and st['source_bytes']==16384 and st['destination_read_bytes']==0 and np.array_equal(d,b)
# Premultiplied 50% red over opaque blue: [127,0,128].
a=np.full((8,8,4),[255,0,0,255],np.uint8);b=np.full((8,8,4),[0,0,128,128],np.uint8);d=np.zeros((8,8,4),np.uint8)
st2=native(d,[(a,0,0,1,[]),(b,0,0,0,[])],(0,0,8,8));assert list(d[0,0])==[127,0,128,255] and st2['blended_pixels']==64
# One small dirty tile versus full-screen redraw: native x86 timing is diagnostic only.
surface=np.full((600,900,4),[220,220,220,255],np.uint8);desktop=np.zeros((1080,1920,4),np.uint8);ls=[(surface,80,80,1,[])]
bench={}
for name,rect in [('one_tile',(128,128,64,64)),('whole_output',(0,0,1920,1080))]:
    t=time.perf_counter();total=None
    for _ in range(30):total=native(desktop,ls,rect)
    bench[name]={'host_wall_ms_per_call':(time.perf_counter()-t)*1000/30,'logical_counts_per_call':total}
result={'randomized_reference_checks':600,'opaque_fast_path':st,'half_alpha_sample':list(map(int,d[0,0])),'blend_check':st2,'microbench_x86_only':bench,'rpi_tested':False,'rust_executed':False}
(R/'results').mkdir(exist_ok=True)
(R/'results/compose_checks.json').write_text(json.dumps(result,indent=2));print(json.dumps(result,indent=2))
