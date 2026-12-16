// SPDX-License-Identifier: Apache-2.0
import SwiftUI
import RDAppleUI
@main struct RDHostAppleApp:App {
    var body:some Scene {
        #if os(macOS)
        Window("RDHost",id:"desktop"){ClientRootView().frame(minWidth:640,minHeight:400)}
        #else
        WindowGroup{ClientRootView()}
        #endif
    }
}
