#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Deterministic fixtures generated with test reference framing helpers + C liblz4."""
import argparse,base64,ctypes as C,ctypes.util,json,random,struct,sys
from pathlib import Path
p=argparse.ArgumentParser();p.add_argument('--server',type=Path,required=True);p.add_argument('--out',type=Path,default=Path(__file__).resolve().parents[1]/'Tests/RDCoreTests/Fixtures');a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
sys.path.insert(0,str(a.server/'tests'));from reference import wire as W,scene_wire as S
lz=C.CDLL(ctypes.util.find_library('lz4'));lz.LZ4_compress_default.argtypes=[C.c_void_p,C.c_void_p,C.c_int,C.c_int];lz.LZ4_compress_default.restype=C.c_int
rng=random.Random(7821)
def compress(x):
 b=C.create_string_buffer(len(x)+len(x)//255+32);n=lz.LZ4_compress_default(x,b,len(x),len(b));assert n>0;return b.raw[:n]
cases=[]
for i in range(1024):
 n=rng.randrange(1,4097);kind=i%4
 raw=bytes([i%256])*n if kind==0 else bytes(rng.randrange(4) for _ in range(n)) if kind==1 else (b'RDHost-window-tile'*300)[:n] if kind==2 else rng.randbytes(n)
 cases.append({'source':base64.b64encode(raw).decode(),'lz4':base64.b64encode(compress(raw)).decode()})
(a.out/'lz4.json').write_text(json.dumps(cases,separators=(',',':')))
welcome={'generation':7,'width':320,'height':200,'render_mode':'windows-v1','pixel_format':'RGB332','window_tile':[64,32],'window_cache_bytes':96*1024*1024,'max_bps':128000,'session_id':'fixture'}
packets=[W.message(W.WELCOME,welcome)];seq=0;wins={};order=[]
def scene(rev,entries):
 global seq,order,wins
 seq+=1;packets.append(W.frame(W.SCENE,S.encode_scene(rev,entries),seq));old=wins;wins={};order=[]
 for ident,epoch,x,y,w,h,alpha in entries:
  q=old.get(ident)
  if not q or q['epoch']!=epoch:q={'raw':bytearray(w*h*(1+alpha)),'seen':set()}
  q.update(id=ident,epoch=epoch,x=x,y=y,w=w,h=h,alpha=alpha);wins[ident]=q;order.append(ident)
def tile(ident,x,y,delta=False):
 global seq
 q=wins[ident];w=min(64,q['w']-x);h=min(32,q['h']-y);c=1+q['alpha'];stride=q['w']*c
 raw=bytes(((row+x+col+y+ident*11+seq*3)%256 if c==1 or col%2==0 else 128+col%128) for row in range(h) for col in range(w*c))
 base=b''.join(q['raw'][(y+j)*stride+x*c:(y+j)*stride+(x+w)*c] for j in range(h))
 payload=bytes(a^b for a,b in zip(raw,base)) if delta else raw
 encoded=compress(payload);fmt=1|(2 if delta else 0);seq+=1
 packets.append(W.frame(W.WINDOW_TILE,S.TILE_HEAD.pack(ident,q['epoch'],x,y,w,h,fmt)+encoded,seq))
 for j in range(h):q['raw'][(y+j)*stride+x*c:(y+j)*stride+(x+w)*c]=raw[j*w*c:(j+1)*w*c]
 q['seen'].add((x//64,y//32))
scene(1,[(1,1,5,4,128,96,0),(2,1,50,30,70,48,1)])
for y in (0,32,64):
 for x in (0,64):tile(1,x,y)
for y in (0,32):
 for x in (0,64):tile(2,x,y)
tile(1,64,32,True);tile(2,0,0,True)
scene(2,[(1,1,-12,8,128,96,0),(2,1,74,44,70,48,1),(3,1,240,120,64,64,0)])
# Window 3 stays a placeholder; geometry-only changes keep all existing XOR bases.
tile(1,0,0,True)
scene(3,[(2,1,74,44,70,48,1),(1,1,0,0,128,96,0),(3,1,240,120,64,64,0)])
(a.out/'golden.rdh').write_bytes(b''.join(packets))
# Independent CPU reference, same integer pixel rules as the protocol.
out=bytearray(bytes([92,58,30,255])*320*200)
for ident in order:
 q=wins[ident];c=q['alpha']+1
 for ly in range(q['h']):
  for lx in range(q['w']):
   x,y=q['x']+lx,q['y']+ly
   if not(0<=x<320 and 0<=y<200):continue
   if (lx//64,ly//32) not in q['seen']:b,g,r,alpha=224,224,224,255
   else:
    off=(ly*q['w']+lx)*c;v=q['raw'][off];alpha=q['raw'][off+1] if q['alpha'] else 255
    b,g,r=min(alpha,(v&3)*255//3),min(alpha,((v>>2)&7)*255//7),min(alpha,((v>>5)&7)*255//7)
   off=(y*320+x)*4
   for j,value in enumerate((b,g,r)):out[off+j]=value+(out[off+j]*(255-alpha)+127)//255
(a.out/'golden.bgra').write_bytes(out)
for ident,q in wins.items():(a.out/f'window{ident}.raw').write_bytes(q['raw'])
(a.out/'metadata.json').write_text(json.dumps({'generated_with':'test reference wire.py + scene_wire.py and system C liblz4','media_frames':seq,'lz4_cases':len(cases),'window_ids':order,'width':320,'height':200},indent=2))
print('fixtures',seq,'media frames;',len(cases),'C LZ4 blocks')
