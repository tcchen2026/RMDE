// SPDX-License-Identifier: Apache-2.0
import Foundation
public struct DesktopViewport: Equatable {
    public let x:Double,y:Double,width:Double,height:Double,scale:Double
    public let remoteWidth:Int,remoteHeight:Int
    public init(remoteWidth:Int,remoteHeight:Int,viewWidth:Double,viewHeight:Double) {
        self.remoteWidth=remoteWidth;self.remoteHeight=remoteHeight
        scale=min(viewWidth/Double(max(1,remoteWidth)),viewHeight/Double(max(1,remoteHeight)))
        width=Double(remoteWidth)*scale;height=Double(remoteHeight)*scale;x=(viewWidth-width)/2;y=(viewHeight-height)/2
    }
    public func remotePoint(x px:Double,y py:Double,clamp:Bool=false)->(Int,Int)? {
        guard scale>0,px.isFinite,py.isFinite,clamp || (px>=x && py>=y && px<x+width && py<y+height) else { return nil }
        return (max(0,min(remoteWidth-1,Int((px-x)/scale))),max(0,min(remoteHeight-1,Int((py-y)/scale))))
    }
}
public enum Evdev {
    // USB HID keyboard usages (UIKit UIKeyboardHIDUsage) to Linux evdev.
    public static func hid(_ usage:Int)->Int? {
        let letters=[30,48,46,32,18,33,34,35,23,36,37,38,50,49,24,25,16,19,31,20,22,47,17,45,21,44]
        if (4...29).contains(usage) { return letters[usage-4] }
        if (30...38).contains(usage) { return usage-28 };if usage==39 { return 11 }
        let other=[40:28,41:1,42:14,43:15,44:57,45:12,46:13,47:26,48:27,49:43,51:39,52:40,53:41,54:51,55:52,56:53,57:58,73:110,74:102,75:104,76:111,77:107,78:109,79:106,80:105,81:108,82:103,224:29,225:42,226:56,227:125,228:97,229:54,230:100,231:126]
        if (58...67).contains(usage) { return usage+1 };if usage==68 { return 87 };if usage==69 { return 88 };return other[usage]
    }
    /// Single-key typing for the server's default US layout. Other text uses explicit
    /// UTF-8 clipboard paste; no claim of remote IME or arbitrary layout translation.
    public static func usASCII(_ text:String)->(code:Int,shift:Bool)? {
        let b=Array(text.utf8);guard b.count==1 else{return nil};let c=b[0]
        if (97...122).contains(c){return (hid(Int(c-97)+4)!,false)}
        if (65...90).contains(c){return (hid(Int(c-65)+4)!,true)}
        let base=Array("1234567890-=[]\\;'`,./".utf8)
        let shifted=Array("!@#$%^&*()_+{}|:\"~<>?".utf8)
        let codes=[2,3,4,5,6,7,8,9,10,11,12,13,26,27,43,39,40,41,51,52,53]
        if let i=base.firstIndex(of:c){return(codes[i],false)}
        if let i=shifted.firstIndex(of:c){return(codes[i],true)}
        if c==32{return(57,false)};if c==9{return(15,false)};if c==10{return(28,false)}
        return nil
    }
    public static func mac(_ code:UInt16)->Int? {
        let m:[UInt16:Int]=[0:30,1:31,2:32,3:33,4:35,5:34,6:44,7:45,8:46,9:47,11:48,12:16,13:17,14:18,15:19,16:21,17:20,18:2,19:3,20:4,21:5,22:7,23:6,24:13,25:10,26:8,27:12,28:9,29:11,30:27,31:24,32:22,33:26,34:23,35:25,36:28,37:38,38:36,39:40,40:37,41:39,42:43,43:51,44:53,45:49,46:50,47:52,48:15,49:57,50:41,51:14,53:1,54:126,55:125,56:42,57:58,58:56,59:29,60:54,61:100,62:97,115:102,116:104,117:111,119:107,121:109,123:105,124:106,125:108,126:103,122:59,120:60,99:61,118:62,96:63,97:64,98:65,100:66,101:67,109:68,103:87,111:88]
        return m[code]
    }
}
