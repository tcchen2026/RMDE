// SPDX-License-Identifier: Apache-2.0
import SwiftUI
import UniformTypeIdentifiers
@MainActor public struct ClientRootView:View {
    @StateObject private var model=ConnectionModel()
    @Environment(\.scenePhase) private var phase
    @State private var importKey=false,textSheet=false,text=""
    public init(){}
    public var body:some View {
        VStack(spacing:0){
            ScrollView(.horizontal,showsIndicators:false){HStack{
                Button(model.connected ? "Disconnect":"Connect"){if model.connected{model.disconnect()}else{model.showConnection=true}}
                Button("Refresh"){model.refresh()}.disabled(!model.connected)
                Menu("Budget"){
                    ForEach([32768,65536,128000,256000,512000],id:\.self){n in
                        Button("\(n) B/s"){model.maxBps=String(n);model.changeBudget()}
                    }
                }.disabled(!model.connected)
                Menu("Clipboard"){
                    Button("Copy remote text locally"){model.getRemoteClipboard()}
                    Button("Set remote clipboard from local"){model.sendLocalClipboard()}
                    Button("Compose text and paste…"){textSheet=true}
                }.disabled(!model.connected)
                Menu("Keys"){
                    Button("Escape"){model.tapKey(1)};Button("Tab"){model.tapKey(15)};Button("Enter"){model.tapKey(28)}
                    Button("Page Up"){model.tapKey(104)};Button("Page Down"){model.tapKey(109)}
                    Button("Release all keys/buttons"){model.releaseInput()}
                }
                #if !os(macOS)
                Button("Keyboard"){model.softKeyboard.toggle()}
                Toggle("Right click",isOn:$model.rightClick).toggleStyle(.button)
                #endif
                Text(model.bandwidth).font(.caption.monospacedDigit())
            }.padding(8)}
            RemoteDesktopView(model:model).frame(maxWidth:.infinity,maxHeight:.infinity)
            Text(model.status).font(.caption).textSelection(.enabled).frame(maxWidth:.infinity,alignment:.leading).padding(8)
        }
        .sheet(isPresented:$model.showConnection){connectionForm.frame(minWidth:300,idealWidth:480)}
        .sheet(item:$model.trustRequest){request in
            VStack(alignment:.leading,spacing:16){
                Text("Verify server identity").font(.headline)
                Text("No credentials have been sent. Compare this SHA-256 fingerprint with the server administrator over a trusted channel.")
                Text("\(request.host):\(request.port)");Text(request.fingerprint).font(.system(.body,design:.monospaced)).textSelection(.enabled)
                HStack{Button("Cancel"){model.trustRequest=nil};Button("Trust this exact key"){model.trustAndReconnect(request)}}
            }.padding(24).frame(maxWidth:540)
        }
        .sheet(isPresented:$textSheet){VStack(alignment:.leading){Text("Compose locally; paste remotely").font(.headline);Text("Uses UTF-8 clipboard and Ctrl+V. This replaces the remote clipboard; it is not remote IME/preedit.").font(.caption);TextEditor(text:$text).frame(minHeight:160);HStack{Button("Cancel"){textSheet=false};Button("Paste"){model.pasteText(text);textSheet=false}}}.padding(20).frame(minWidth:300,idealWidth:500)}
        .onReceive(NotificationCenter.default.publisher(for:.NSProcessInfoPowerStateDidChange)){_ in
            model.renderer?.maxFramesPerSecond=ProcessInfo.processInfo.isLowPowerModeEnabled ? 15:30
        }
        .onDisappear{model.disconnect()}
        .onChange(of:phase){new in if new == .background{model.background()}else if new == .active{model.foreground()}else{model.releaseInput()}}
    }
    private var connectionForm:some View {
        VStack(spacing:12){
            Text("RDHost — SSH + Metal").font(.title2)
            Form{
                TextField("Server",text:$model.host).disableAutocorrection(true)
                TextField("User",text:$model.username).disableAutocorrection(true)
                TextField("Port",text:$model.port)
                TextField("Image budget (bytes/sec)",text:$model.maxBps)
                TextField("Remote executable (optional; empty = subsystem)",text:$model.remoteExecutable)
                Toggle("Password authentication instead of key",isOn:$model.usePassword)
                if model.usePassword{SecureField("Password",text:$model.password)}else{
                    HStack{Button("Import private key…"){importKey=true};Text(model.keyLabel).font(.caption)}
                    Toggle("Remember key in device Keychain",isOn:$model.rememberKey)
                    SecureField("Key passphrase (not saved)",text:$model.passphrase)
                    Button("Forget stored private key"){model.forgetKey()}
                }
                #if os(macOS)
                Toggle("Map Command to remote Control",isOn:$model.commandAsControl)
                #endif
                Text("Unknown host keys require explicit approval. Changed keys fail closed. Connections do not auto-reconnect after takeover.").font(.caption)
            }
            Text(model.status).font(.caption).foregroundStyle(.secondary)
            HStack{Button("Cancel"){model.showConnection=false};Button(model.connecting ? "Connecting…":"Connect"){model.showConnection=false;model.connect()}.disabled(model.connecting)}
        }.padding(20)
        .fileImporter(isPresented:$importKey,allowedContentTypes:[.item]){result in switch result{case .success(let url):model.importKey(url);case .failure(let error):model.status=String(describing:error)}}
    }
}
