# SPDX-License-Identifier: Apache-2.0
"""RDH1 framed desktop protocol, independent of SSH transport framing."""
import json, struct
MAGIC=b'RDH1'; VERSION=1
HEADER=struct.Struct('!4sBBHII')
HELLO,WELCOME,TILE,APPLIED,COMMAND,REPLY,REVOKED,PING,PONG,CLIPBOARD,ERROR=range(1,12)
SCENE,WINDOW_TILE=12,13
DESKTOP,DRAW=17,18
LAST=23
MAX_PAYLOAD=131072
TILE_HEAD=struct.Struct('!HHHHB')
def frame(kind,payload=b'',seq=0,flags=0):
    if len(payload)>MAX_PAYLOAD:raise ValueError('message too large')
    return HEADER.pack(MAGIC,VERSION,kind,flags,seq,len(payload))+payload
def message(kind,obj,seq=0):
    return frame(kind,json.dumps(obj,ensure_ascii=False,separators=(',',':')).encode(),seq)
def obj(payload):
    if len(payload)>MAX_PAYLOAD:raise ValueError('JSON too large')
    value=json.loads(payload)
    if not isinstance(value,dict):raise ValueError('expected object')
    return value
class Parser:
    def __init__(self):self.buf=bytearray()
    def feed(self,data):
        if len(self.buf)+len(data)>MAX_PAYLOAD+HEADER.size+65536:raise ValueError('receive buffer limit')
        self.buf.extend(data);out=[]
        while len(self.buf)>=HEADER.size:
            magic,version,kind,flags,seq,n=HEADER.unpack_from(self.buf)
            if magic!=MAGIC or version!=VERSION or flags or not 1<=kind<=LAST or n>MAX_PAYLOAD:raise ValueError('invalid protocol header')
            if len(self.buf)<HEADER.size+n:break
            out.append((kind,seq,bytes(self.buf[HEADER.size:HEADER.size+n])))
            del self.buf[:HEADER.size+n]
        return out
