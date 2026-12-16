// SPDX-License-Identifier: Apache-2.0
import Foundation

public struct WindowDescriptor: Equatable, Codable, Sendable {
    public let id: UInt32, epoch: UInt32
    public let x: Int, y: Int, width: Int, height: Int, alpha: Bool
    public init(id: UInt32, epoch: UInt32, x: Int, y: Int, width: Int, height: Int, alpha: Bool) {
        self.id=id; self.epoch=epoch; self.x=x; self.y=y; self.width=width; self.height=height; self.alpha=alpha
    }
    public var columns: Int { (width+63)/64 }
    public var rows: Int { (height+31)/32 }
    public var channels: Int { alpha ? 2 : 1 }
}
public struct TileUpload: Sendable {
    public let id: UInt32, epoch: UInt32
    public let x: Int, y: Int, width: Int, height: Int
    /// Tight RG8: R is the canonical RGB332 index; G is A8 (255 for opaque).
    public let rg: [UInt8]
}
public struct RenderUpdate: Sendable {
    public let namespace: UUID, width: Int, height: Int, revision: UInt32
    public let scene: [WindowDescriptor], uploads: [TileUpload], hasMore: Bool
}
private final class WindowPixels {
    var descriptor: WindowDescriptor
    var raw: [UInt8]
    var seen = Set<Int>(), gpuDirty = Set<Int>()
    init(_ d: WindowDescriptor) { descriptor=d; raw=[UInt8](repeating:0,count:d.width*d.height*d.channels) }
}
/// Canonical bytes are owned here, never by the renderer. All mutations are locked.
/// GPU work is represented by a coalescing dirty set, NOT a queue of decoded frames.
public final class SceneStore: @unchecked Sendable {
    private let lock = NSLock()
    private var windows = [UInt32:WindowPixels](), order = [UInt32]()
    private var revision: UInt32 = 0, sceneDirty = false
    private var width=0, height=0, limit=96*1024*1024
    private var namespace = UUID()
    public init() {}
    @discardableResult private func locked<T>(_ work: () throws -> T) rethrows -> T { lock.lock(); defer { lock.unlock() }; return try work() }
    public func configure(width: Int, height: Int, cacheLimit: Int) {
        locked { self.width=width; self.height=height; self.limit=cacheLimit; windows.removeAll(); order=[]; revision=0; namespace=UUID(); sceneDirty=true }
    }
    public func applyScene(_ payload: Data) throws {
        try locked {
            var r=ByteReader(payload); let next=try r.u32(), count=Int(try r.u32())
            guard revision != UInt32.max, next == revision+1, count<=128, r.remaining==count*21 else { throw RDError.protocolViolation("Scene revision/length/count") }
            var descriptors=[WindowDescriptor](), ids=Set<UInt32>(), cost=0
            for _ in 0..<count {
                let id=try r.u32(), epoch=try r.u32(), x=try r.i32(), y=try r.i32(), w=Int(try r.u16()), h=Int(try r.u16()), a=try r.u8()
                guard id>0, epoch>0, ids.insert(id).inserted, (1...8192).contains(w), (1...8192).contains(h), (-32768...32768).contains(x), (-32768...32768).contains(y), a<=1 else { throw RDError.protocolViolation("Invalid scene descriptor") }
                cost += w*h*(5+Int(a)) // Same negotiated accounting as the existing server.
                guard cost<=limit else { throw RDError.resourceLimit("Window cache cap exceeded") }
                let d=WindowDescriptor(id:id,epoch:epoch,x:x,y:y,width:w,height:h,alpha:a==1)
                if let old=windows[id]?.descriptor {
                    guard epoch>=old.epoch, epoch != old.epoch || (w==old.width && h==old.height && d.alpha==old.alpha) else { throw RDError.protocolViolation("Window epoch mismatch") }
                }
                descriptors.append(d)
            }
            // Validate the whole snapshot before mutation. Remove absent/replaced storage
            // before allocating new buffers; no silent eviction of live XOR bases.
            let same=Set(descriptors.filter { windows[$0.id]?.descriptor.epoch == $0.epoch }.map(\.id))
            windows = windows.filter { same.contains($0.key) }
            for d in descriptors {
                if let old=windows[d.id] { old.descriptor=d } else { windows[d.id]=WindowPixels(d) }
            }
            order=descriptors.map(\.id); revision=next; sceneDirty=true
        }
    }
    public func applyTile(_ payload: Data) throws {
        try locked {
            var r=ByteReader(payload); let id=try r.u32(), epoch=try r.u32()
            let x=Int(try r.u16()),y=Int(try r.u16()),w=Int(try r.u16()),h=Int(try r.u16()),encoding=try r.u8()
            guard let win=windows[id], epoch==win.descriptor.epoch else { throw RDError.protocolViolation("Unknown window/epoch") }
            let d=win.descriptor
            guard encoding<=3, x%64==0,y%32==0,x<d.width,y<d.height,w==min(64,d.width-x),h==min(32,d.height-y) else { throw RDError.protocolViolation("Invalid window cell") }
            let cell=y/32*d.columns+x/64, count=w*h*d.channels
            guard encoding&2==0 || win.seen.contains(cell) else { throw RDError.protocolViolation("XOR without canonical base") }
            var bytes=r.tail()
            if encoding&1 != 0 { bytes=try LZ4Block.decode(bytes,count:count) }
            guard bytes.count==count else { throw RDError.protocolViolation("Window cell decoded length") }
            let stride=d.width*d.channels,rowBytes=w*d.channels
            win.raw.withUnsafeMutableBufferPointer { dst in
                bytes.withUnsafeBufferPointer { src in
                    for row in 0..<h {
                        let base=(y+row)*stride+x*d.channels,from=row*rowBytes
                        if encoding&2 != 0 { for c in 0..<rowBytes { dst[base+c] ^= src[from+c] } }
                        else { dst.baseAddress!.advanced(by:base).update(from:src.baseAddress!.advanced(by:from),count:rowBytes) }
                    }
                }
            }
            win.seen.insert(cell); win.gpuDirty.insert(cell)
        }
    }
    /// Render thread copies only dirty cells; no full-window COW snapshot per frame.
    public func drain(maxUploadBytes: Int = 1024*1024) -> RenderUpdate? {
        locked {
            guard width>0, sceneDirty || windows.values.contains(where: {!$0.gpuDirty.isEmpty}) else { return nil }
            var uploads=[TileUpload](), used=0
            outer: for id in order {
                guard let win=windows[id] else { continue }; let d=win.descriptor
                for cell in win.gpuDirty.sorted() {
                    let x=cell%d.columns*64,y=cell/d.columns*32,w=min(64,d.width-x),h=min(32,d.height-y),n=w*h*2
                    if used+n>maxUploadBytes && !uploads.isEmpty { break outer }
                    var rg=[UInt8](repeating:255,count:n)
                    for row in 0..<h { for col in 0..<w {
                        let s=((y+row)*d.width+x+col)*d.channels,t=(row*w+col)*2
                        rg[t]=win.raw[s]; if d.alpha { rg[t+1]=win.raw[s+1] }
                    } }
                    uploads.append(TileUpload(id:id,epoch:d.epoch,x:x,y:y,width:w,height:h,rg:rg)); used+=n; win.gpuDirty.remove(cell)
                }
            }
            sceneDirty=false
            return RenderUpdate(namespace:namespace,width:width,height:height,revision:revision,scene:order.compactMap{windows[$0]?.descriptor},uploads:uploads,hasMore:windows.values.contains{!$0.gpuDirty.isEmpty})
        }
    }
    public var descriptors: [WindowDescriptor] { locked { order.compactMap{windows[$0]?.descriptor} } }
    public var canonicalByteCount: Int { locked { windows.values.reduce(0){$0+$1.raw.count} } }
    public var pendingCellCount: Int { locked { windows.values.reduce(0){$0+$1.gpuDirty.count} } }
    public func canonical(id: UInt32) -> [UInt8]? { locked { windows[id]?.raw } }
    /// Diagnostic only. Production UI never expands a complete CPU framebuffer.
    public func referenceBGRA() -> (Int,Int,[UInt8]) {
        locked {
            // The desktop's colour, (30, 58, 92), in BGRA.
            var out=[UInt8](repeating:0,count:width*height*4)
            for p in stride(from:0,to:out.count,by:4) { out[p]=92; out[p+1]=58; out[p+2]=30; out[p+3]=255 }
            for id in order {
                guard let win=windows[id] else { continue }; let d=win.descriptor
                let x0=max(0,d.x),y0=max(0,d.y),x1=min(width,d.x+d.width),y1=min(height,d.y+d.height)
                if x0>=x1 || y0>=y1 { continue }
                for y in y0..<y1 { for x in x0..<x1 {
                    let lx=x-d.x,ly=y-d.y,cell=ly/32*d.columns+lx/64, dst=(y*width+x)*4
                    var b=224,g=224,r=224,a=255
                    if win.seen.contains(cell) {
                        let s=(ly*d.width+lx)*d.channels,q=Int(win.raw[s]);a=d.alpha ? Int(win.raw[s+1]) : 255
                        b=min(a,(q&3)*255/3);g=min(a,((q>>2)&7)*255/7);r=min(a,((q>>5)&7)*255/7)
                    }
                    out[dst]=UInt8(b+(Int(out[dst])*(255-a)+127)/255)
                    out[dst+1]=UInt8(g+(Int(out[dst+1])*(255-a)+127)/255)
                    out[dst+2]=UInt8(r+(Int(out[dst+2])*(255-a)+127)/255)
                } }
            }
            return (width,height,out)
        }
    }
}
