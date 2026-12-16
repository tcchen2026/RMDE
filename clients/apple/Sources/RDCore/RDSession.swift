// SPDX-License-Identifier: Apache-2.0
import Foundation
public struct Welcome: Sendable {
    public let width:Int,height:Int,generation:Int,maxBps:Int,cacheBytes:Int,sessionID:String
}
public enum SessionEvent { case welcome(Welcome), pixels, clipboard(String), reply(UInt32,[String:Any]), disconnected(String) }
/// Serial-queue confined; SceneStore alone is shared with the render thread.
public final class RDSession {
    public let store: SceneStore
    public private(set) var welcome: Welcome?, sequence: UInt32=0, commandSequence: UInt32=0, closed=false
    public private(set) var receivedBytes=0, appliedFrames=0, appliedTiles=0, receivedPongs=0
    private let parser=FrameParser(), requestedCache:Int
    private var clip: (id:Int,total:Int,data:Data)?
    public var send: ((Data,String?) throws -> Void)?
    public var event: ((SessionEvent)->Void)?
    public init(store:SceneStore=SceneStore(), cacheBytes:Int=96*1024*1024) { self.store=store;requestedCache=cacheBytes }
    public func hello(maxBps:Int=128000,creditBytes:Int=32768) throws {
        guard (4096...10000000).contains(maxBps),(8192...65536).contains(creditBytes),(16*1024*1024...512*1024*1024).contains(requestedCache) else { throw RDError.protocolViolation("Client HELLO bounds") }
        try send?(Frame.json(.hello,["version":1,"action":"attach","max_bps":maxBps,"credit_bytes":creditBytes,"render_mode":"windows-v1","window_cache_bytes":requestedCache]).encoded(),nil)
    }
    public func feed(_ data:Data) throws {
        guard !closed else { return }; receivedBytes += data.count; var latest:UInt32?
        for f in try parser.feed(data) {
            if closed { break }
            switch f.kind {
            case .welcome:
                guard welcome==nil else { throw RDError.protocolViolation("Duplicate WELCOME") }
                let v=try f.object()
                guard v["render_mode"] as? String == "windows-v1", v["pixel_format"] as? String == "RGB332", let cell=v["window_tile"] as? [Int],cell==[64,32] else { throw RDError.protocolViolation("Unsupported negotiated format") }
                let w=try jsonInteger(v,"width",range:320...3840),h=try jsonInteger(v,"height",range:200...2160),g=try jsonInteger(v,"generation",range:1...Int(Int32.max)),b=try jsonInteger(v,"max_bps",range:4096...10000000),cap=try jsonInteger(v,"window_cache_bytes",range:16*1024*1024...requestedCache)
                let info=Welcome(width:w,height:h,generation:g,maxBps:b,cacheBytes:cap,sessionID:v["session_id"] as? String ?? "")
                welcome=info;store.configure(width:w,height:h,cacheLimit:cap);event?(.welcome(info));event?(.pixels)
            case .scene,.windowTile:
                guard welcome != nil,sequence != UInt32.max,f.sequence==sequence+1 else { throw RDError.protocolViolation("Media sequence gap") }
                if f.kind == .scene { try store.applyScene(f.payload) } else { try store.applyTile(f.payload);appliedTiles+=1 }
                sequence=f.sequence;latest=sequence;appliedFrames+=1
            case .reply: event?(.reply(f.sequence,try f.object()))
            case .clipboard:
                guard let info=welcome else { throw RDError.protocolViolation("Clipboard before WELCOME") }
                let v=try f.object();guard try jsonInteger(v,"generation",range:1...Int(Int32.max))==info.generation else { throw RDError.protocolViolation("Clipboard generation") }
                if let text=v["text"] as? String {
                    guard text.utf8.count<=65536,!text.contains("\0") else { throw RDError.protocolViolation("Clipboard text limit") };event?(.clipboard(text));break
                }
                let id=try jsonInteger(v,"id",range:0...Int(Int32.max)),offset=try jsonInteger(v,"offset",range:0...65536),total=try jsonInteger(v,"total",range:0...65536)
                if offset==0 { clip=(id,total,Data()) }
                guard let b64=v["b64"] as? String,let bytes=Data(base64Encoded:b64),clip?.id==id,clip?.total==total,clip?.data.count==offset,offset+bytes.count<=total else { throw RDError.protocolViolation("Clipboard fragment") }
                clip!.data.append(bytes)
                if clip!.data.count==total { guard let text=String(data:clip!.data,encoding:.utf8),!text.contains("\0") else { throw RDError.protocolViolation("Clipboard UTF-8") };clip=nil;event?(.clipboard(text)) }
            case .revoked,.error:
                let why=(try f.object())["reason"] as? String ?? "Server closed the attachment";closed=true;event?(.disconnected(why))
            case .pong: receivedPongs+=1
            default: throw RDError.protocolViolation("Unexpected server message")
            }
        }
        if let latest=latest,let w=welcome,!closed {
            // ACK after canonical state is durable in a bounded cache, not after scanout.
            // GPU dirty updates may coalesce. Canonical XOR updates never get skipped.
            try send?(Frame.json(.applied,["generation":w.generation],sequence:latest).encoded(),"ack")
            event?(.pixels)
        }
    }
    @discardableResult public func command(_ op:String,_ fields:[String:Any]=[:],coalescing:String?=nil) throws -> UInt32 {
        guard let w=welcome,!closed,commandSequence != UInt32.max else { throw RDError.disconnected("No active controller") }
        if op=="clipboard_set" { guard let t=fields["text"] as? String,t.utf8.count<=65536,!t.contains("\0") else { throw RDError.resourceLimit("Clipboard must be UTF-8, <=64 KiB, without NUL") } }
        commandSequence+=1;var value=fields;value["op"]=op;value["generation"]=w.generation
        try send?(Frame.json(.command,value,sequence:commandSequence).encoded(),coalescing);return commandSequence
    }
    public func ping() throws { if let w=welcome,!closed { try send?(Frame.json(.ping,["generation":w.generation]).encoded(),"ping") } }
}
