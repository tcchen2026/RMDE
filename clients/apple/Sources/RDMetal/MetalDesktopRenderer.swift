// SPDX-License-Identifier: Apache-2.0
import Foundation
import Metal
import MetalKit
import RDCore

private struct DrawInfo {
    var canvas:SIMD2<Float>,origin:SIMD2<Float>,extent:SIMD2<Float>,reserved=SIMD2<Float>(0,0)
}
private struct GPUWindow { let descriptor:WindowDescriptor,pixels:MTLTexture,valid:MTLTexture }
private final class UploadSlot { var buffer:MTLBuffer?,busy=false }
public struct RenderCounters { public var frames=0,uploadedBytes=0,drawCalls=0,textureBytes=0 }

/// Main-thread owned. No software full-desktop expansion and no continuous draw timer.
/// CPU writes only free staging buffers; private textures are updated by tracked blits
/// and sampled on ONE command queue. Never call replaceRegion on an in-flight texture.
@MainActor public final class MetalDesktopRenderer:NSObject,MTKViewDelegate {
    public var onError:((Error)->Void)?
    public private(set) var counters=RenderCounters()
    public var maxFramesPerSecond:Double=30
    private weak var view:MTKView?
    private var store:SceneStore
    private let device:MTLDevice,commandQueue:MTLCommandQueue,opaque:MTLRenderPipelineState,blended:MTLRenderPipelineState
    private var windows=[UInt32:GPUWindow](),scene=[WindowDescriptor](),namespace:UUID?
    private var width=1920,height=1080,slots=[UploadSlot(),UploadSlot(),UploadSlot()]
    private var invalid=true,scheduled=false,lastDraw:Double=0,active=true
    public init(view:MTKView,store:SceneStore)throws {
        guard let dev=MTLCreateSystemDefaultDevice(),let queue=dev.makeCommandQueue() else{throw RDError.resourceLimit("Metal is unavailable")}
        device=dev;commandQueue=queue;self.view=view;self.store=store
        view.device=dev;view.colorPixelFormat = .bgra8Unorm;view.depthStencilPixelFormat = .invalid;view.sampleCount=1
        view.framebufferOnly=true;view.isPaused=true;view.enableSetNeedsDisplay=false;view.autoResizeDrawable=true
        let library:MTLLibrary
        if let compiled=dev.makeDefaultLibrary(){library=compiled}
        else if let compiled=try? dev.makeDefaultLibrary(bundle:Bundle.module){library=compiled}
        else {
            // SwiftPM-only fallback. Xcode app targets precompile this file into default.metallib.
            guard let url=Bundle.module.url(forResource:"Windows",withExtension:"metal",subdirectory:"Resources") ?? Bundle.module.url(forResource:"Windows",withExtension:"metal") else{throw RDError.protocolViolation("Missing Metal shader resource")}
            library=try dev.makeLibrary(source:String(contentsOf:url,encoding:.utf8),options:nil)
        }
        func pipeline(_ blend:Bool)throws->MTLRenderPipelineState {
            let d=MTLRenderPipelineDescriptor();d.label=blend ? "Premultiplied windows":"Opaque windows"
            d.vertexFunction=library.makeFunction(name:"windowVertex");d.fragmentFunction=library.makeFunction(name:"windowFragment")
            let c=d.colorAttachments[0]!;c.pixelFormat = .bgra8Unorm;c.isBlendingEnabled=blend
            c.rgbBlendOperation = .add;c.alphaBlendOperation = .add
            c.sourceRGBBlendFactor = .one;c.destinationRGBBlendFactor = .oneMinusSourceAlpha
            c.sourceAlphaBlendFactor = .one;c.destinationAlphaBlendFactor = .oneMinusSourceAlpha
            return try dev.makeRenderPipelineState(descriptor:d)
        }
        opaque=try pipeline(false);blended=try pipeline(true);super.init();view.delegate=self
    }
    public func replaceStore(_ store:SceneStore) {precondition(Thread.isMainThread);self.store=store;windows.removeAll();scene=[];namespace=nil;invalidate()}
    public func setActive(_ value:Bool) {precondition(Thread.isMainThread);active=value;if value{invalidate()}}
    public func invalidate() {
        precondition(Thread.isMainThread);invalid=true
        guard active,!scheduled else{return};scheduled=true
        let delay=max(0,1/max(1,maxFramesPerSecond)-(ProcessInfo.processInfo.systemUptime-lastDraw))
        DispatchQueue.main.asyncAfter(deadline:.now()+delay){[weak self] in
            guard let self=self else{return};self.scheduled=false
            if self.active,self.invalid {self.view?.draw()}
        }
    }
    public func mtkView(_ view:MTKView,drawableSizeWillChange size:CGSize) {invalidate()}
    private func texture(_ format:MTLPixelFormat,_ w:Int,_ h:Int)throws->MTLTexture {
        let d=MTLTextureDescriptor.texture2DDescriptor(pixelFormat:format,width:w,height:h,mipmapped:false)
        d.storageMode = .private;d.usage = .shaderRead;d.hazardTrackingMode = .tracked
        guard let t=device.makeTexture(descriptor:d) else{throw RDError.resourceLimit("Metal texture allocation failed")};return t
    }
    public func draw(in view:MTKView) {
        precondition(Thread.isMainThread)
        guard active,invalid,view.drawableSize.width>0,view.drawableSize.height>0 else{return}
        guard let slot=slots.first(where:{!$0.busy}) else{return} // completion schedules another attempt
        guard let pass=view.currentRenderPassDescriptor,let drawable=view.currentDrawable,let cb=commandQueue.makeCommandBuffer() else{return}
        do {
            let update=store.drain(maxUploadBytes:1024*1024)
            var uploads=[TileUpload](),newIDs=[UInt32]()
            if let u=update {
                if namespace != u.namespace {windows.removeAll();namespace=u.namespace}
                width=u.width;height=u.height;scene=u.scene;uploads=u.uploads
                let alive=Set(scene.map(\.id));windows=windows.filter{alive.contains($0.key)}
                for d in scene {
                    if windows[d.id]?.descriptor.epoch != d.epoch {
                        windows[d.id]=GPUWindow(descriptor:d,pixels:try texture(.rg8Uint,d.width,d.height),valid:try texture(.r8Uint,d.columns,d.rows));newIDs.append(d.id)
                    }
                }
            }
            func aligned(_ n:Int)->Int{(n+255) & ~255}
            var required=0
            for id in newIDs {if let w=windows[id]{required += aligned(w.descriptor.columns)*w.descriptor.rows}}
            for t in uploads {required += aligned(t.width*2)*t.height+256}
            guard required<=8*1024*1024 else{throw RDError.resourceLimit("GPU upload batch exceeded 8 MiB")}
            if required>0 {
                if slot.buffer==nil || slot.buffer!.length<required {
                    var size=65536;while size<required{size *= 2}
                    guard let b=device.makeBuffer(length:size,options:.storageModeShared) else{throw RDError.resourceLimit("GPU staging allocation failed")};slot.buffer=b
                }
                let buffer=slot.buffer!;var offset=0
                guard let blit=cb.makeBlitCommandEncoder() else{throw RDError.resourceLimit("Metal blit encoder")}
                for id in newIDs {
                    let w=windows[id]!,row=aligned(w.descriptor.columns),n=row*w.descriptor.rows
                    buffer.contents().advanced(by:offset).initializeMemory(as:UInt8.self,repeating:0,count:n)
                    blit.copy(from:buffer,sourceOffset:offset,sourceBytesPerRow:row,sourceBytesPerImage:n,sourceSize:MTLSize(width:w.descriptor.columns,height:w.descriptor.rows,depth:1),to:w.valid,destinationSlice:0,destinationLevel:0,destinationOrigin:MTLOrigin(x:0,y:0,z:0));offset+=n
                }
                for t in uploads {
                    guard let w=windows[t.id],w.descriptor.epoch==t.epoch else{continue}
                    let row=aligned(t.width*2),n=row*t.height
                    t.rg.withUnsafeBytes{src in for y in 0..<t.height{buffer.contents().advanced(by:offset+y*row).copyMemory(from:src.baseAddress!.advanced(by:y*t.width*2),byteCount:t.width*2)}}
                    blit.copy(from:buffer,sourceOffset:offset,sourceBytesPerRow:row,sourceBytesPerImage:n,sourceSize:MTLSize(width:t.width,height:t.height,depth:1),to:w.pixels,destinationSlice:0,destinationLevel:0,destinationOrigin:MTLOrigin(x:t.x,y:t.y,z:0));offset+=n
                    buffer.contents().advanced(by:offset).storeBytes(of:UInt8(1),as:UInt8.self)
                    blit.copy(from:buffer,sourceOffset:offset,sourceBytesPerRow:256,sourceBytesPerImage:256,sourceSize:MTLSize(width:1,height:1,depth:1),to:w.valid,destinationSlice:0,destinationLevel:0,destinationOrigin:MTLOrigin(x:t.x/64,y:t.y/32,z:0));offset+=256
                    counters.uploadedBytes+=t.rg.count
                }
                blit.endEncoding()
            }
            pass.colorAttachments[0].loadAction = .clear;pass.colorAttachments[0].storeAction = .store
            pass.colorAttachments[0].clearColor=MTLClearColor(red:30.0/255,green:58.0/255,blue:92.0/255,alpha:1)
            guard let render=cb.makeRenderCommandEncoder(descriptor:pass) else{throw RDError.resourceLimit("Metal render encoder")}
            let vp=DesktopViewport(remoteWidth:width,remoteHeight:height,viewWidth:Double(view.drawableSize.width),viewHeight:Double(view.drawableSize.height))
            render.setViewport(MTLViewport(originX:vp.x,originY:vp.y,width:vp.width,height:vp.height,znear:0,zfar:1))
            let sx=max(0,Int(ceil(vp.x))),sy=max(0,Int(ceil(vp.y))),sw=max(1,Int(floor(vp.x+vp.width))-sx),sh=max(1,Int(floor(vp.y+vp.height))-sy)
            render.setScissorRect(MTLScissorRect(x:sx,y:sy,width:sw,height:sh))
            for (i,d) in scene.enumerated() {
                guard d.x<width,d.y<height,d.x+d.width>0,d.y+d.height>0,let w=windows[d.id] else{continue}
                // A conservative CPU rectangle test avoids guaranteed-occluded draw calls.
                let left=max(0,d.x),top=max(0,d.y),right=min(width,d.x+d.width),bottom=min(height,d.y+d.height)
                if scene.dropFirst(i+1).contains(where:{!$0.alpha && $0.x<=left && $0.y<=top && $0.x+$0.width>=right && $0.y+$0.height>=bottom}){continue}
                var info=DrawInfo(canvas:SIMD2(Float(width),Float(height)),origin:SIMD2(Float(d.x),Float(d.y)),extent:SIMD2(Float(d.width),Float(d.height)))
                render.setRenderPipelineState(d.alpha ? blended:opaque);render.setVertexBytes(&info,length:MemoryLayout<DrawInfo>.stride,index:0)
                render.setFragmentTexture(w.pixels,index:0);render.setFragmentTexture(w.valid,index:1)
                render.drawPrimitives(type:.triangleStrip,vertexStart:0,vertexCount:4);counters.drawCalls+=1
            }
            render.endEncoding();slot.busy=true;invalid=update?.hasMore ?? false;lastDraw=ProcessInfo.processInfo.systemUptime
            counters.frames+=1;counters.textureBytes=windows.values.reduce(0){$0+$1.descriptor.width*$1.descriptor.height*2+$1.descriptor.columns*$1.descriptor.rows}
            cb.addCompletedHandler{[weak self,weak slot] command in
                DispatchQueue.main.async {
                    slot?.busy=false
                    if let error=command.error{self?.onError?(error)}
                    if let self=self,self.invalid{self.invalidate()}
                }
            }
            cb.present(drawable);cb.commit()
            if invalid{invalidate()}
        } catch {active=false;onError?(error)}
    }
}
