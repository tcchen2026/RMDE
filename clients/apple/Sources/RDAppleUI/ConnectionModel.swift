// SPDX-License-Identifier: Apache-2.0
import Foundation
import SwiftUI
import RDCore
import RDSSH
import RDMetal
#if os(macOS)
import AppKit
#else
import UIKit
#endif
private final class MainWake {
    private let lock=NSLock();private var pending=false,latest:(()->Void)?
    func schedule(_ body:@escaping()->Void){
        lock.lock();latest=body;if pending{lock.unlock();return};pending=true;lock.unlock()
        DispatchQueue.main.async{[self] in lock.lock();let work=latest;latest=nil;pending=false;lock.unlock();work?()}
    }
}
public struct TrustRequest:Identifiable {public let id=UUID(),fingerprint:String,host:String,port:UInt16}
@MainActor public final class ConnectionModel:ObservableObject {
    @Published public var host="",username="",port="22",maxBps="128000",remoteExecutable="",passphrase="",password=""
    @Published public var usePassword=false,rememberKey=false,keyLabel="No key imported"
    @Published public var status="Disconnected",connected=false,connecting=false,trustRequest:TrustRequest?
    @Published public var showConnection=true,softKeyboard=false,rightClick=false
    @Published public var remoteWidth=1920,remoteHeight=1080,commandAsControl=false
    @Published public var bandwidth=""
    public private(set) var store=SceneStore()
    public weak var renderer:MetalDesktopRenderer?
    private let core=DispatchQueue(label:"rdhost.protocol",qos:.userInitiated),wake=MainWake()
    private var transport:SSHTransport?,session:RDSession?,connectionID=UUID(),keyData:Data?
    private var held=Set<Int>(),buttons=Set<Int>(),mouse=(0,0)
    public init(){
        let d=UserDefaults.standard;host=d.string(forKey:"host") ?? "";username=d.string(forKey:"user") ?? "";port=d.string(forKey:"port") ?? "22"
    }
    private var hostAccount:String {"host:\(host.lowercased()):\(port)"}
    private var keyAccount:String {"key:\(username)@\(host.lowercased()):\(port)"}
    public func importKey(_ url:URL){
        do {
            let scoped=url.startAccessingSecurityScopedResource();defer{if scoped{url.stopAccessingSecurityScopedResource()}}
            let size=(try url.resourceValues(forKeys:[.fileSizeKey])).fileSize ?? 0
            guard size>0,size<=1024*1024 else{throw RDError.resourceLimit("Private key must be <=1 MiB")}
            keyData=try Data(contentsOf:url);keyLabel=url.lastPathComponent
            if rememberKey{try KeychainVault.write(keyAccount,keyData!)}
        } catch{status=String(describing:error)}
    }
    public func forgetKey(){keyData=nil;keyLabel="No key imported";KeychainVault.delete(keyAccount)}
    public func connect(){
        guard let p=UInt16(port),p>0,let b=Int(maxBps),(4096...10000000).contains(b),!host.isEmpty,!username.isEmpty else{status="Enter a valid host, user, port and byte budget";return}
        disconnect();connectionID=UUID();let id=connectionID
        do {
            var c=SSHConfiguration(host:host,username:username);c.port=p;c.passphrase=passphrase
            if let pin=try KeychainVault.read(hostAccount){c.hostKeyPin=String(data:pin,encoding:.utf8)}
            if usePassword{c.password=password}else{if let imported=keyData{c.privateKey=imported}else{c.privateKey=try KeychainVault.read(keyAccount)};if c.privateKey==nil{status="Import an SSH private key first";return};if rememberKey{try KeychainVault.write(keyAccount,c.privateKey!)}}
            if !remoteExecutable.isEmpty{c.remoteExecutable=remoteExecutable}
            UserDefaults.standard.set(host,forKey:"host");UserDefaults.standard.set(username,forKey:"user");UserDefaults.standard.set(port,forKey:"port")
            let nextStore=SceneStore();store=nextStore;renderer?.replaceStore(nextStore)
            let s=RDSession(store:nextStore,cacheBytes:96*1024*1024),t=SSHTransport(c);session=s;transport=t
            s.send={[weak t] bytes,tag in guard let t=t else{throw SSHError.cancelled};try t.send(bytes,coalescing:tag)}
            let core=self.core,wake=self.wake
            s.event={[weak self,weak t] event in
                if case .pixels=event {wake.schedule{[weak self] in guard let self=self,self.connectionID==id else{return};self.renderer?.invalidate()};return}
                DispatchQueue.main.async{[weak self] in
                    guard let self=self,self.connectionID==id else{return}
                    switch event {
                    case .welcome(let w):self.connected=true;self.connecting=false;self.showConnection=false;self.remoteWidth=w.width;self.remoteHeight=w.height;self.bandwidth="\(w.maxBps) B/s";self.status="Connected · \(w.width)×\(w.height) · windows-v1"
                    case .disconnected(let why):self.status=why;self.connected=false;self.connecting=false;t?.cancel()
                    case .clipboard(let text):self.putLocalClipboard(text);self.status="Remote text copied to local clipboard"
                    case .reply(_,let obj):if let b=obj["max_bps"] as? Int{self.bandwidth="\(b) B/s"}
                    case .pixels:break
                    }
                }
            }
            t.onReady={try core.sync{try s.hello(maxBps:b)}}
            t.onData={bytes in try core.sync{try s.feed(bytes)}}
            t.onHeartbeat={try core.sync{try s.ping()}}
            // stderr is ALWAYS drained by transport, never allowed to accumulate.
            t.onDiagnostic={_ in}
            t.onClose={[weak self] error in DispatchQueue.main.async{
                guard let self=self,self.connectionID==id else{return}
                self.connected=false;self.connecting=false;self.held.removeAll();self.buttons.removeAll()
                if case SSHError.untrustedHost(let pin)?=error {self.trustRequest=TrustRequest(fingerprint:pin,host:c.host,port:c.port)}
                else if let e=error,!(e is SSHError && String(describing:e)=="Disconnected"){self.status=String(describing:e)}
                else if self.status.hasPrefix("Connected"){self.status="Disconnected (or replaced by a newer login). No automatic reconnect."}
                self.transport=nil;self.session=nil
            }}
            connecting=true;status="Connecting…";t.start()
        } catch{status=String(describing:error);connecting=false}
    }
    public func trustAndReconnect(_ request:TrustRequest){
        guard request.host==host,request.port==UInt16(port) else{return}
        do{try KeychainVault.write(hostAccount,Data(request.fingerprint.utf8));trustRequest=nil;connect()}catch{status=String(describing:error)}
    }
    public func disconnect(){releaseInput();transport?.cancel();transport=nil;connected=false;connecting=false;session=nil;connectionID=UUID();status="Disconnected"}
    public func background(){disconnect();renderer?.setActive(false)} // iOS cannot promise persistent background sockets.
    public func foreground(){renderer?.setActive(true)} // Explicit reconnect only: do not fight last-login-wins.
    private func command(_ op:String,_ fields:[String:Any]=[:],tag:String?=nil){
        guard connected,let s=session else{return};core.async{[weak self] in do{_=try s.command(op,fields,coalescing:tag)}catch{DispatchQueue.main.async{self?.disconnect();self?.status=String(describing:error)}}}
    }
    public func pointer(x:Int,y:Int,button:Int?=nil,down:Bool=false){
        mouse=(x,y)
        if let b=button {if down{buttons.insert(b)}else{buttons.remove(b)};command("pointer",["kind":"button","x":x,"y":y,"button":b,"state":down ? 1:0])}
        else{command("pointer",["kind":"move","x":x,"y":y],tag:"pointer")}
    }
    public func key(_ code:Int,down:Bool){
        let code=commandAsControl && (code==125 || code==126) ? 29:code
        if down {guard held.insert(code).inserted else{return}}else{guard held.remove(code) != nil else{return}}
        command("key",["key":code,"state":down ? 1:0])
    }
    public func tapKey(_ code:Int){key(code,down:true);key(code,down:false)}
    public func typedText(_ text:String){
        if let k=Evdev.usASCII(text) {
            let ownShift=k.shift && !held.contains(42) && !held.contains(54)
            if ownShift{key(42,down:true)};tapKey(k.code);if ownShift{key(42,down:false)}
        } else {pasteText(text)}
    }
    public func releaseInput(){for code in held{command("key",["key":code,"state":0])};held.removeAll();for b in buttons{command("pointer",["kind":"button","x":mouse.0,"y":mouse.1,"button":b,"state":0])};buttons.removeAll()}
    public func refresh(){command("refresh")}
    public func changeBudget(){if let b=Int(maxBps),(4096...10000000).contains(b){command("budget",["max_bps":b])}}
    public func getRemoteClipboard(){command("clipboard_get")}
    public func sendLocalClipboard(){
        #if os(macOS)
        let t=NSPasteboard.general.string(forType:.string)
        #else
        let t=UIPasteboard.general.string
        #endif
        if let t=t{setRemoteClipboard(t)}
    }
    public func setRemoteClipboard(_ text:String){guard text.utf8.count<=65536,!text.contains("\0") else{status="Clipboard limit: 64 KiB UTF-8";return};command("clipboard_set",["text":text])}
    public func pasteText(_ text:String){
        // Explicit UI action: text/IME is composed locally; this REPLACES remote clipboard.
        guard text.utf8.count<=65536,!text.contains("\0") else{status="Text exceeds 64 KiB";return}
        releaseInput();setRemoteClipboard(text);tapPaste()
    }
    public func tapPaste(){key(29,down:true);tapKey(47);key(29,down:false)}
    private func putLocalClipboard(_ text:String){
        #if os(macOS)
        NSPasteboard.general.clearContents();NSPasteboard.general.setString(text,forType:.string)
        #else
        UIPasteboard.general.string=text
        #endif
    }
}
