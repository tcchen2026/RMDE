// SPDX-License-Identifier: Apache-2.0
import XCTest
import Foundation
@testable import RDCore
@testable import RDSSH
final class CoreTests:XCTestCase {
 func fixture(_ name:String)throws->Data {try Data(contentsOf:Bundle.module.url(forResource:"Fixtures",withExtension:nil)!.appendingPathComponent(name))}
 func scene(_ rev:UInt32=1,_ es:[WindowDescriptor]) -> Data {
  var d=Data();d.appendBE(rev);d.appendBE(UInt32(es.count));for e in es{d.appendBE(e.id);d.appendBE(e.epoch);d.appendBE(Int32(e.x));d.appendBE(Int32(e.y));d.appendBE(UInt16(e.width));d.appendBE(UInt16(e.height));d.append(e.alpha ? 1:0)};return d
 }
 func descriptor(_ id:UInt32=1,epoch:UInt32=1,x:Int=0,y:Int=0,w:Int=64,h:Int=32,a:Bool=false)->WindowDescriptor{WindowDescriptor(id:id,epoch:epoch,x:x,y:y,width:w,height:h,alpha:a)}
 func tile(id:UInt32=1,epoch:UInt32=1,x:Int=0,y:Int=0,w:Int=64,h:Int=32,fmt:UInt8=0,data:[UInt8])->Data{var d=Data();d.appendBE(id);d.appendBE(epoch);for n in [x,y,w,h]{d.appendBE(UInt16(n))};d.append(fmt);d.append(contentsOf:data);return d}
 func store()->SceneStore{let s=SceneStore();s.configure(width:320,height:200,cacheLimit:96*1024*1024);return s}
 func testFrameFragmentation()throws{let b=try Frame.json(.hello,["version":1]).encoded();let p=FrameParser();var f=[Frame]();for c in b{f+=try p.feed(Data([c]))};XCTAssertEqual(f.count,1);XCTAssertEqual(try f[0].object()["version"] as? Int,1)}
 func testConcatenatedFrames()throws{let d=try Frame(.pong).encoded();XCTAssertEqual(try FrameParser().feed(d+d+d).count,3)}
 func testBadHeader(){XCTAssertThrowsError(try FrameParser().feed(Data(repeating:0,count:16)))}
 func testBadFlags()throws{var d=try Frame(.pong).encoded();d[7]=1;XCTAssertThrowsError(try FrameParser().feed(d))}
 func testLengthBomb()throws{var d=try Frame(.pong).encoded();d[12]=127;XCTAssertThrowsError(try FrameParser().feed(d))}
 func testIntegerBounds()throws{XCTAssertEqual(try jsonInteger(["n":1],"n",range:0...100),1);for n:Any in [true,1.5,-1,"12"]{XCTAssertThrowsError(try jsonInteger(["n":n],"n",range:0...100))}}
 func testLZ4Against1024CLibraryBlocks()throws{
  let cases=try JSONSerialization.jsonObject(with:fixture("lz4.json")) as! [[String:String]]
  XCTAssertEqual(cases.count,1024)
  for c in cases{let expected=Array(Data(base64Encoded:c["source"]!)!),encoded=Array(Data(base64Encoded:c["lz4"]!)!);XCTAssertEqual(try LZ4Block.decode(encoded,count:expected.count),expected)}
 }
 func testLZ4RejectsInvalid(){for x:[UInt8] in [[],[0],[0,0,0],[0,1,0],[255,255],[16]]{XCTAssertThrowsError(try LZ4Block.decode(x,count:64))}}
 func testGoldenWholeStream()throws{let rd=RDSession();try rd.feed(fixture("golden.rdh"));XCTAssertEqual(rd.sequence,16);XCTAssertEqual(Data(rd.store.referenceBGRA().2),try fixture("golden.bgra"));for i:UInt32 in [1,2,3]{XCTAssertEqual(Data(rd.store.canonical(id:i)!),try fixture("window\(i).raw"))}}
 func testGoldenEveryFragmentSize()throws{let bytes=Array(try fixture("golden.rdh")),expected=try fixture("golden.bgra");for size in [1,7,16,17,31,1024,32768]{let rd=RDSession();for at in stride(from:0,to:bytes.count,by:size){try rd.feed(Data(bytes[at..<min(at+size,bytes.count)]))};XCTAssertEqual(Data(rd.store.referenceBGRA().2),expected)}}
 func testAckAfterCacheNotScanout()throws{let rd=RDSession();var sent=[Frame]();rd.send={data,_ in sent+=try FrameParser().feed(data)};try rd.feed(fixture("golden.rdh"));XCTAssertEqual(sent.last?.kind,.applied);XCTAssertEqual(sent.last?.sequence,rd.sequence);XCTAssertGreaterThan(rd.store.pendingCellCount,0)}
 func testSceneAtomicValidation()throws{let s=store();try s.applyScene(scene([descriptor()]));let old=s.descriptors;XCTAssertThrowsError(try s.applyScene(scene(2,[descriptor(),descriptor()])));XCTAssertEqual(old,s.descriptors)}
 func scene(_ es:[WindowDescriptor])->Data{scene(1,es)}
 func testSceneLimitBeforeAllocation(){let s=store();XCTAssertThrowsError(try s.applyScene(scene([descriptor(w:8192,h:8192)])));XCTAssertEqual(s.canonicalByteCount,0)}
 func testSameEpochResizeRejected()throws{let s=store();try s.applyScene(scene([descriptor()]));XCTAssertThrowsError(try s.applyScene(scene(2,[descriptor(w:65)])))}
 func testFirstXorRejected()throws{let s=store();try s.applyScene(scene([descriptor()]));XCTAssertThrowsError(try s.applyTile(tile(fmt:2,data:[UInt8](repeating:0,count:2048))))}
 func testMovePreservesBase()throws{let s=store();try s.applyScene(scene([descriptor()]));try s.applyTile(tile(data:[UInt8](repeating:17,count:2048)));try s.applyScene(scene(2,[descriptor(x:11,y:17)]));try s.applyTile(tile(fmt:2,data:[UInt8](repeating:3,count:2048)));XCTAssertTrue(s.canonical(id:1)!.allSatisfy{$0==18})}
 func testResizeNewEpochResetsBase()throws{let s=store();try s.applyScene(scene([descriptor()]));try s.applyTile(tile(data:[UInt8](repeating:7,count:2048)));try s.applyScene(scene(2,[descriptor(epoch:2)]));XCTAssertThrowsError(try s.applyTile(tile(epoch:2,fmt:2,data:[UInt8](repeating:0,count:2048))))}
 func testUnknownWindowAndOldEpoch()throws{let s=store();try s.applyScene(scene([descriptor(epoch:2)]));XCTAssertThrowsError(try s.applyTile(tile(data:[UInt8](repeating:0,count:2048))));XCTAssertThrowsError(try s.applyTile(tile(id:2,data:[UInt8](repeating:0,count:2048))))}
 func testEdgeCellValidation()throws{let s=store();try s.applyScene(scene([descriptor(w:70,h:35)]));try s.applyTile(tile(x:64,y:32,w:6,h:3,data:[UInt8](repeating:2,count:18)));XCTAssertThrowsError(try s.applyTile(tile(x:64,y:32,w:5,h:3,data:[UInt8](repeating:2,count:15))))}
 func testDecodeCoalescesNotXorHistory()throws{let s=store();try s.applyScene(scene([descriptor()]));for i in 0..<1000{try s.applyTile(tile(fmt:i==0 ? 0:2,data:[UInt8](repeating:1,count:2048)))};XCTAssertEqual(s.pendingCellCount,1);XCTAssertEqual(s.drain()?.uploads.count,1);XCTAssertEqual(s.pendingCellCount,0);XCTAssertTrue(s.canonical(id:1)!.allSatisfy{$0==0})}
 func testRenderingNeverMutatesCanonical()throws{let r=RDSession();try r.feed(fixture("golden.rdh"));let before=r.store.canonical(id:1);_=r.store.referenceBGRA();_=r.store.drain();XCTAssertEqual(before,r.store.canonical(id:1))}
 func testUnknownPixelPlaceholder()throws{let s=store();try s.applyScene(scene([descriptor()]));XCTAssertEqual(Array(s.referenceBGRA().2.prefix(4)),[224,224,224,255]);XCTAssertEqual(s.drain()?.uploads.count,0)}
 func testAlphaPremultipliedClamp()throws{let s=store();try s.applyScene(scene([descriptor(a:true)]));try s.applyTile(tile(data:Array(repeating:[UInt8(255),UInt8(0)],count:2048).flatMap{$0}));XCTAssertEqual(Array(s.referenceBGRA().2.prefix(4)),[92,58,30,255])}
 func testRemovedWindowFreed()throws{let s=store();try s.applyScene(scene([descriptor()]));try s.applyScene(scene(2,[]));XCTAssertEqual(s.canonicalByteCount,0)}
 func testSceneSequenceGap()throws{let rd=RDSession();try rd.feed(fixture("golden.rdh"));XCTAssertThrowsError(try rd.feed(Frame(.scene,sequence:99,payload:scene(4,[])).encoded()))}
 func testRevocationStopsProcessing()throws{let rd=RDSession();try rd.feed(Frame.json(.revoked,["reason":"replaced_by_new_login"]).encoded());XCTAssertTrue(rd.closed)}
 func testClipboardFragments()throws{let rd=RDSession();try rd.feed(fixture("golden.rdh"));let bytes=Data("剪贴板\nhello 🌱".utf8);var got="";rd.event={if case .clipboard(let s)=$0{got=s}};for i in stride(from:0,to:bytes.count,by:3){let c=bytes.subdata(in:i..<min(i+3,bytes.count));try rd.feed(Frame.json(.clipboard,["generation":7,"id":1,"offset":i,"total":bytes.count,"b64":c.base64EncodedString()]).encoded())};XCTAssertEqual(got,String(data:bytes,encoding:.utf8))}
 func testClipboardOutOfOrderRejected()throws{let rd=RDSession();try rd.feed(fixture("golden.rdh"));XCTAssertThrowsError(try rd.feed(Frame.json(.clipboard,["generation":7,"id":1,"offset":1,"total":2,"b64":"YQ=="]).encoded()))}
 func testPinStrictness(){let a="SHA256:"+Data(repeating:1,count:32).base64EncodedString().replacingOccurrences(of:"=",with:"");XCTAssertTrue(HostKeyPin.matches(a,a));XCTAssertFalse(HostKeyPin.matches(a,"SHA256:"+Data(repeating:2,count:32).base64EncodedString()));XCTAssertFalse(HostKeyPin.matches("", ""))}
 func testOutboxOrderingAndBounds()throws{let q=OutboundQueue(limit:8);try q.append(Data([1]),tag:"move");try q.append(Data([2]),tag:"move");try q.append(Data([3]));try q.append(Data([4]),tag:"move");XCTAssertEqual(q.popForTesting(),Data([2]));XCTAssertEqual(q.popForTesting(),Data([3]));XCTAssertEqual(q.popForTesting(),Data([4]));XCTAssertThrowsError(try q.append(Data(repeating:0,count:9)))}
 func testViewportLetterbox(){let v=DesktopViewport(remoteWidth:1920,remoteHeight:1080,viewWidth:1000,viewHeight:1000);XCTAssertNil(v.remotePoint(x:10,y:10));let p=v.remotePoint(x:500,y:500)!;XCTAssertEqual(p.0,960);XCTAssertEqual(p.1,540)}
 func testHardwareKeyMaps(){XCTAssertEqual(Evdev.mac(0),30);XCTAssertEqual(Evdev.hid(4),30);XCTAssertEqual(Evdev.hid(40),28);XCTAssertEqual(Evdev.mac(123),105)}
}

final class ASCIITypingTests:XCTestCase {
    func testUSKeyboardMapping(){
        for v in UInt8(33)...UInt8(126){XCTAssertNotNil(Evdev.usASCII(String(UnicodeScalar(v))))}
        XCTAssertEqual(Evdev.usASCII("A")?.code,30);XCTAssertEqual(Evdev.usASCII("A")?.shift,true)
        XCTAssertEqual(Evdev.usASCII("a")?.shift,false);XCTAssertEqual(Evdev.usASCII("\n")?.code,28)
        XCTAssertNil(Evdev.usASCII("你好"));XCTAssertNil(Evdev.usASCII("ab"));XCTAssertNil(Evdev.usASCII(""))
    }
}
