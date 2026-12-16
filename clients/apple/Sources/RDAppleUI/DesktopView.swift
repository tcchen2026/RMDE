// SPDX-License-Identifier: Apache-2.0
import SwiftUI
import MetalKit
import RDCore
import RDMetal
#if os(macOS)
import AppKit
@MainActor final class DesktopMetalView:MTKView {
    weak var model:ConnectionModel?;var renderer:MetalDesktopRenderer?
    private var tracking:NSTrackingArea?
    override var acceptsFirstResponder:Bool{true}
    override var isFlipped:Bool{true}
    override func viewDidMoveToWindow(){super.viewDidMoveToWindow();window?.acceptsMouseMovedEvents=true}
    override func updateTrackingAreas(){super.updateTrackingAreas();if let t=tracking{removeTrackingArea(t)};let t=NSTrackingArea(rect:.zero,options:[.activeInKeyWindow,.mouseMoved,.inVisibleRect],owner:self,userInfo:nil);tracking=t;addTrackingArea(t)}
    private func point(_ e:NSEvent,clamp:Bool=false)->(Int,Int)?{guard let m=model else{return nil};let p=convert(e.locationInWindow,from:nil);return DesktopViewport(remoteWidth:m.remoteWidth,remoteHeight:m.remoteHeight,viewWidth:Double(bounds.width),viewHeight:Double(bounds.height)).remotePoint(x:Double(p.x),y:Double(p.y),clamp:clamp)}
    override func mouseMoved(with e:NSEvent){if let p=point(e){model?.pointer(x:p.0,y:p.1)}}
    override func mouseDragged(with e:NSEvent){if let p=point(e,clamp:true){model?.pointer(x:p.0,y:p.1)}}
    override func rightMouseDragged(with e:NSEvent){mouseDragged(with:e)}
    override func otherMouseDragged(with e:NSEvent){mouseDragged(with:e)}
    private func button(_ e:NSEvent,_ b:Int,_ down:Bool){window?.makeFirstResponder(self);if let p=point(e,clamp:!down){model?.pointer(x:p.0,y:p.1,button:b,down:down)}}
    override func mouseDown(with e:NSEvent){button(e,272,true)}
    override func mouseUp(with e:NSEvent){button(e,272,false)}
    override func rightMouseDown(with e:NSEvent){button(e,273,true)}
    override func rightMouseUp(with e:NSEvent){button(e,273,false)}
    override func otherMouseDown(with e:NSEvent){button(e,274,true)}
    override func otherMouseUp(with e:NSEvent){button(e,274,false)}
    override func keyDown(with e:NSEvent){if !e.isARepeat,let code=Evdev.mac(e.keyCode){model?.key(code,down:true)}}
    override func keyUp(with e:NSEvent){if let code=Evdev.mac(e.keyCode){model?.key(code,down:false)}}
    private var modifierKeys=Set<UInt16>()
    override func flagsChanged(with e:NSEvent){guard let code=Evdev.mac(e.keyCode) else{return};if e.keyCode==57{model?.tapKey(code);return};let down=modifierKeys.insert(e.keyCode).inserted;if !down{modifierKeys.remove(e.keyCode)};model?.key(code,down:down)}
    override func resignFirstResponder()->Bool{model?.releaseInput();modifierKeys.removeAll();return super.resignFirstResponder()}
}
public struct RemoteDesktopView:NSViewRepresentable {
    @ObservedObject var model:ConnectionModel
    public init(model:ConnectionModel){self.model=model}
    public func makeNSView(context:Context)->NSView {
        let v=DesktopMetalView(frame:.zero);v.model=model
        do{let r=try MetalDesktopRenderer(view:v,store:model.store);v.renderer=r;model.renderer=r;r.onError={[weak model] e in model?.disconnect();model?.status=String(describing:e)};r.invalidate()}catch{model.status=String(describing:error)}
        return v
    }
    public func updateNSView(_ nsView:NSView,context:Context){guard let v=nsView as? DesktopMetalView else{return};v.renderer?.maxFramesPerSecond=ProcessInfo.processInfo.isLowPowerModeEnabled ? 15:30}
}
#else
import UIKit
@MainActor final class DesktopMetalView:MTKView,UIKeyInput {
    weak var model:ConnectionModel?;var renderer:MetalDesktopRenderer?;var keyboardVisible=false
    private let emptyKeyboard=UIView(frame:.zero)
    override var canBecomeFirstResponder:Bool{true}
    override var inputView:UIView?{keyboardVisible ? nil:emptyKeyboard}
    var hasText:Bool{true}
    var autocorrectionType:UITextAutocorrectionType = .no
    var autocapitalizationType:UITextAutocapitalizationType = .none
    func insertText(_ text:String){model?.typedText(text)}
    func deleteBackward(){model?.tapKey(14)}
    func point(_ touch:UITouch,clamp:Bool=false)->(Int,Int)?{guard let m=model else{return nil};let p=touch.location(in:self);return DesktopViewport(remoteWidth:m.remoteWidth,remoteHeight:m.remoteHeight,viewWidth:Double(bounds.width),viewHeight:Double(bounds.height)).remotePoint(x:Double(p.x),y:Double(p.y),clamp:clamp)}
    private var pressedButton:Int?
    override func touchesBegan(_ touches:Set<UITouch>,with event:UIEvent?){becomeFirstResponder();guard pressedButton==nil,let t=touches.first,let p=point(t)else{return};let b=model?.rightClick==true ? 273:272;pressedButton=b;model?.pointer(x:p.0,y:p.1,button:b,down:true)}
    override func touchesMoved(_ touches:Set<UITouch>,with event:UIEvent?){if let t=touches.first,let p=point(t,clamp:true){model?.pointer(x:p.0,y:p.1)}}
    override func touchesEnded(_ touches:Set<UITouch>,with event:UIEvent?){if let b=pressedButton,let t=touches.first,let p=point(t,clamp:true){model?.pointer(x:p.0,y:p.1,button:b,down:false)};pressedButton=nil}
    override func touchesCancelled(_ touches:Set<UITouch>,with event:UIEvent?){model?.releaseInput();pressedButton=nil}
    override func pressesBegan(_ presses:Set<UIPress>,with event:UIPressesEvent?){var handled=false;for p in presses{if let k=p.key,let code=Evdev.hid(k.keyCode.rawValue){model?.key(code,down:true);handled=true}};if !handled{super.pressesBegan(presses,with:event)}}
    override func pressesEnded(_ presses:Set<UIPress>,with event:UIPressesEvent?){for p in presses{if let k=p.key,let code=Evdev.hid(k.keyCode.rawValue){model?.key(code,down:false)}}}
    override func pressesCancelled(_ presses:Set<UIPress>,with event:UIPressesEvent?){model?.releaseInput()}
    override func resignFirstResponder()->Bool{model?.releaseInput();return super.resignFirstResponder()}
}
public struct RemoteDesktopView:UIViewRepresentable {
    @ObservedObject var model:ConnectionModel
    public init(model:ConnectionModel){self.model=model}
    public func makeUIView(context:Context)->UIView {
        let v=DesktopMetalView(frame:.zero);v.model=model;v.isMultipleTouchEnabled=false
        do{let r=try MetalDesktopRenderer(view:v,store:model.store);v.renderer=r;model.renderer=r;r.onError={[weak model] e in model?.disconnect();model?.status=String(describing:e)};r.invalidate()}catch{model.status=String(describing:error)}
        return v
    }
    public func updateUIView(_ uiView:UIView,context:Context){guard let v=uiView as? DesktopMetalView else{return};if v.keyboardVisible != model.softKeyboard{v.keyboardVisible=model.softKeyboard;v.reloadInputViews();if model.softKeyboard{v.becomeFirstResponder()}};v.renderer?.maxFramesPerSecond=ProcessInfo.processInfo.isLowPowerModeEnabled ? 15:30}
}
#endif
