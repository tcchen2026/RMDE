// SPDX-License-Identifier: Apache-2.0
import Foundation
import Dispatch
import RDCore
import RDSSH
#if os(Linux)
import Glibc
#else
import Darwin
#endif
func option(_ name:String)->String? {let a=CommandLine.arguments;guard let i=a.firstIndex(of:name),i+1<a.count else{return nil};return a[i+1]}
func ppm(_ store:SceneStore,_ path:String)throws {let(w,h,bgra)=store.referenceBGRA();var data=Data("P6\n\(w) \(h)\n255\n".utf8);data.reserveCapacity(data.count+w*h*3);for i in stride(from:0,to:bgra.count,by:4){data.append(bgra[i+2]);data.append(bgra[i+1]);data.append(bgra[i])};try data.write(to:URL(fileURLWithPath:path))}
let core=DispatchQueue(label:"rdwire.protocol"),done=DispatchSemaphore(value:0),rd=RDSession()
var failure:String?,ready=false,replies=[String:Any](),events=[String](),clipboard=""
do {
 if let file=option("--fixture") {
  let data=try Data(contentsOf:URL(fileURLWithPath:file));for at in stride(from:0,to:data.count,by:8192){try rd.feed(data.subdata(in:at..<min(at+8192,data.count)))}
  if let out=option("--ppm"){try ppm(rd.store,out)}
  print("Applied \(rd.appliedFrames) media frames / \(rd.appliedTiles) cells; canonical \(rd.store.canonicalByteCount) bytes");exit(0)
 }
 guard let host=option("--host"),let user=option("--user") else {
  print("rdwire --host HOST --user USER --pin SHA256:... --key-file KEY [--port 22] [--seconds 5] [--ppm FILE] [--report FILE]\nOr: rdwire --fixture Tests/RDCoreTests/Fixtures/golden.rdh --ppm out.ppm");exit(2)
 }
 var config=SSHConfiguration(host:host,username:user);config.port=UInt16(option("--port") ?? "22") ?? 22;config.hostKeyPin=option("--pin");config.remoteExecutable=option("--remote-executable")
 if let file=option("--key-file"){config.privateKey=try Data(contentsOf:URL(fileURLWithPath:file))}
 config.passphrase=ProcessInfo.processInfo.environment["RDHOST_KEY_PASSPHRASE"] ?? ""
 let transport=SSHTransport(config);let start=ProcessInfo.processInfo.systemUptime
 var script=[[String:Any]]();if let file=option("--script"){script=try JSONSerialization.jsonObject(with:Data(contentsOf:URL(fileURLWithPath:file))) as! [[String:Any]]};var scriptIndex=0,connectedAt:Double?
 rd.send={data,tag in try transport.send(data,coalescing:tag)}
 rd.event={event in switch event {
  case .welcome(let w):ready=true;connectedAt=ProcessInfo.processInfo.systemUptime;events.append("welcome:\(w.generation)")
  case .disconnected(let why):failure=why;events.append("revoked:\(why)");transport.cancel()
  case .reply(let seq,let obj):replies[String(seq)]=obj
  case .clipboard(let text):clipboard=text
  case .pixels:break
 }}
 transport.onReady={try core.sync{try rd.hello(maxBps:Int(option("--max-bps") ?? "128000") ?? 128000)}}
 transport.onData={data in try core.sync{try rd.feed(data)}}
 transport.onHeartbeat={try core.sync{try rd.ping()}}
 transport.onDiagnostic={s in FileHandle.standardError.write(Data(s.utf8))}
 transport.onClose={error in core.sync{if let error=error,failure==nil{failure=String(describing:error)}};done.signal()}
 transport.start();let seconds=Double(option("--seconds") ?? "5") ?? 5;var ended=false
 while !ended {
  let now=ProcessInfo.processInfo.systemUptime
  try core.sync {
   if let at=connectedAt {
    while scriptIndex<script.count,(script[scriptIndex]["at"] as? Double ?? 0)<=now-at {
     var action=script[scriptIndex];action.removeValue(forKey:"at");let op=action.removeValue(forKey:"op") as? String ?? "state";_=try rd.command(op,action);scriptIndex+=1
    }
   }
  }
  if done.wait(timeout:.now()+0.02) == .success {ended=true}
  let at=core.sync{connectedAt}
  if (at != nil && now-at!>=seconds) || now-start>seconds+20 {transport.cancel();_=done.wait(timeout:.now()+3);ended=true}
 }
 try core.sync {
  if let path=option("--ppm"),ready {try ppm(rd.store,path)}
  let summary:[String:Any]=["ready":ready,"error":failure ?? "","pongs":rd.receivedPongs,"frames":rd.appliedFrames,"tiles":rd.appliedTiles,"received_bytes":rd.receivedBytes,"canonical_bytes":rd.store.canonicalByteCount,"pending_gpu_cells":rd.store.pendingCellCount,"cipher":transport.negotiatedCipher,"events":events,"replies":replies,"clipboard":clipboard,"elapsed_seconds":ProcessInfo.processInfo.systemUptime-start]
  let json=try JSONSerialization.data(withJSONObject:summary,options:[.prettyPrinted,.sortedKeys]);if let path=option("--report"){try json.write(to:URL(fileURLWithPath:path))};print(String(decoding:json,as:UTF8.self))
 }
 if !ready {exit(1)}
} catch {FileHandle.standardError.write(Data("ERROR: \(error)\n".utf8));exit(1)}
