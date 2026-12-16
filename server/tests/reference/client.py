# SPDX-License-Identifier: Apache-2.0
"""Test-only reference decoder and transport driver.
SSH stays in the system ssh; the interactive client is rdeclient.
"""
import base64,collections,json,os,select,subprocess,threading,time
from . import wire as W
from .codec import Codec
from .window_client import WindowCanvas
from . import scene_wire as SW
class RemoteClient:
    def __init__(self,send,recv,close=lambda:None):
        self.send=send;self.recv=recv;self.close_transport=close;self.parser=W.Parser();self.codec=Codec()
        self.canvas=None;self.render_mode=None;self.expected_mode=None
        self.welcome=None;self.screen=None;self.gen=0;self.seq=0;self.seen=set();self.tiles=0;self.byte_count=0
        self.transport_closed=False;self.clip_transfer=None;self.closed=False;self.reason='';self.replies={};self.clipboard=None;self.changed=False;self.last_ping=time.monotonic();self.command_seq=0;self.times=[]
    @classmethod
    def process(cls,argv):
        p=subprocess.Popen(argv,stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=subprocess.PIPE,bufsize=0)
        logs=collections.deque(maxlen=100)
        def drain():
            for line in iter(p.stderr.readline,b''):logs.append(line.decode(errors='replace').rstrip())
        threading.Thread(target=drain,daemon=True).start()
        def send(b):
            view=memoryview(b)
            while view:
                n=os.write(p.stdin.fileno(),view)
                if n<=0:raise BrokenPipeError()
                view=view[n:]
        def recv(timeout):return os.read(p.stdout.fileno(),65536) if select.select([p.stdout],[],[],timeout)[0] else None
        def close():
            try:p.stdin.close()
            except OSError:pass
            if p.poll() is None:p.terminate()
            try:p.wait(timeout=2)
            except subprocess.TimeoutExpired:p.kill();p.wait()
        c=cls(send,recv,close);c.process_handle=p;c.ssh_logs=logs;return c
    def hello(self,max_bps=128000,credit_bytes=32768,timeout=5,render_mode=SW.MODE,window_cache_bytes=SW.DEFAULT_CACHE,profile=None,takeover=False):
        self.expected_mode=render_mode;self.window_cache_limit=window_cache_bytes
        value={'version':1,'action':'attach','max_bps':max_bps,'credit_bytes':credit_bytes,'render_mode':render_mode,'window_cache_bytes':window_cache_bytes}
        if profile is not None:
            if profile not in ('low','medium','high','huge-latency'):raise ValueError('unknown profile')
            value.update(extensions=['profile-v1'],profile=profile)
        self.send(W.message(W.HELLO,value))
        self.until(lambda:self.welcome is not None or 0 in self.replies,timeout)
        if self.welcome is None:
            if not takeover:raise RuntimeError('takeover requires confirmation')
            value['takeover']=self.replies.pop(0)['takeover']
            self.send(W.message(W.HELLO,value))
            self.until(lambda:self.welcome is not None,timeout)
        return self.welcome
    def cmd(self,op,**kw):
        if self.closed:raise RuntimeError('connection closed: '+self.reason)
        self.command_seq+=1;s=self.command_seq
        self.send(W.message(W.COMMAND,dict(generation=self.gen,op=op,**kw),s));return s
    def state(self):
        s=self.cmd('state');self.until(lambda:s in self.replies,3);return self.replies.pop(s)
    def until(self,predicate,timeout):
        end=time.monotonic()+timeout
        while not predicate():
            if self.closed:raise EOFError(self.reason)
            if time.monotonic()>end:raise TimeoutError('client wait timed out')
            self.pump(.03)
    def pump(self,timeout=.01,ack=True):
        if self.closed:return
        try:b=self.recv(timeout)
        except (BrokenPipeError,ConnectionResetError):b=b''
        if b is None:
            if self.welcome and time.monotonic()-self.last_ping>5:
                self.send(W.message(W.PING,{'generation':self.gen}));self.last_ping=time.monotonic()
            return
        if not b:self.closed=True;self.reason=self.reason or 'transport_closed_or_replaced';return
        self.byte_count+=len(b);self.times.append((time.monotonic(),len(b)))
        latest=None
        for kind,seq,raw in self.parser.feed(b):
            if kind==W.WELCOME:
                v=W.obj(raw)
                if self.welcome is not None:raise ValueError('duplicate welcome')
                self.welcome=v;self.gen=v['generation'];self.width=v['width'];self.height=v['height']
                if not (320<=self.width<=3840 and 200<=self.height<=2160):raise ValueError('desktop size')
                self.render_mode=v.get('render_mode','desktop-v1')
                if self.render_mode!=self.expected_mode:raise ValueError('render mode negotiation')
                if self.render_mode==SW.MODE:
                    self.canvas=WindowCanvas(self.width,self.height,self.codec,min(self.window_cache_limit,v['window_cache_bytes']),v['pixel_format']);self.changed=True
                else:self.screen=bytearray(self.width*self.height)
            elif kind in (W.SCENE,W.WINDOW_TILE):
                if not self.canvas or seq!=self.seq+1:raise ValueError('window stream sequence')
                if kind==W.SCENE:self.canvas.apply_scene(raw)
                else:
                    self.canvas.apply_tile(raw);self.tiles+=1
                self.seq=seq;latest=seq;self.changed=True
            elif kind==W.TILE:
                if self.canvas:raise ValueError('desktop tile in window mode')
                if not self.welcome or len(raw)<W.TILE_HEAD.size or seq!=self.seq+1:raise ValueError('tile sequence')
                x,y,w,h,fmt=W.TILE_HEAD.unpack_from(raw)
                if fmt>3 or not 0<w<=64 or not 0<h<=64 or x%64 or y%64 or x+w>self.width or y+h>self.height:raise ValueError('tile descriptor')
                data=raw[W.TILE_HEAD.size:];n=w*h
                if fmt&1:data=self.codec.decompress(data,n)
                if len(data)!=n:raise ValueError('tile length')
                tile=(x//64,y//64)
                if fmt&2 and tile not in self.seen:raise ValueError('missing delta base')
                for j in range(h):
                    off=(y+j)*self.width+x;row=data[j*w:(j+1)*w]
                    if fmt&2:row=self.codec.xor(row,bytes(self.screen[off:off+w]))
                    self.screen[off:off+w]=row
                self.seen.add(tile);self.seq=seq;self.tiles+=1;self.changed=True;latest=seq
            elif kind==W.REPLY:self.replies[seq]=W.obj(raw)
            elif kind==W.CLIPBOARD:
                v=W.obj(raw)
                if v.get('generation')!=self.gen:raise ValueError('clipboard generation')
                if 'text' in v:self.clipboard=v['text']
                else:
                    ident,offset,total=v['id'],v['offset'],v['total']
                    if not 0<=total<=65536 or not 0<=offset<=total:raise ValueError('clipboard bounds')
                    if offset==0:self.clip_transfer=(ident,total,bytearray())
                    if self.clip_transfer is None or self.clip_transfer[0]!=ident or self.clip_transfer[1]!=total or len(self.clip_transfer[2])!=offset:raise ValueError('clipboard sequence')
                    chunk=base64.b64decode(v['b64'],validate=True);self.clip_transfer[2].extend(chunk)
                    if len(self.clip_transfer[2])>total:raise ValueError('clipboard overflow')
                    if len(self.clip_transfer[2])==total:self.clipboard=self.clip_transfer[2].decode('utf-8');self.clip_transfer=None
            elif kind in (W.REVOKED,W.ERROR):self.reason=W.obj(raw).get('reason','server_error');self.closed=True
            elif kind!=W.PONG:raise ValueError('unexpected response')
        if latest is not None and ack and not self.closed:self.send(W.message(W.APPLIED,{'generation':self.gen},latest))
    def image(self):
        from PIL import Image
        if self.canvas:return self.canvas.image()
        if self.screen is None:raise RuntimeError('no desktop')
        im=Image.frombytes('P',(self.width,self.height),bytes(self.screen));palette=[]
        for q in range(256):palette.extend([((q>>5)&7)*255//7,((q>>2)&7)*255//7,(q&3)*255//3])
        im.putpalette(palette);return im.convert('RGB')
    def close(self):
        if not self.transport_closed:
            self.transport_closed=True;self.closed=True;self.close_transport()
