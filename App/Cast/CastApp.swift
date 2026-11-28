import CastKit
import CastUI
import SwiftUI

@main
struct CastApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @Environment(\.openWindow) private var openWindow
    @AppStorage("showMenuBarItem") private var showMenuBarItem = true
    private let controller = AppModel.shared.controller

    var body: some Scene {
        Window(Copy.appName, id: "main") {
            root
        }
        .windowResizability(.contentMinSize)
        .defaultSize(width: 440, height: 560)
        .commands {
            CastCommands(controller: controller)
            #if DEBUG
            DemoCommands()
            #endif
        }

        MenuBarExtra(isInserted: $showMenuBarItem) {
            QuickCastView(controller: controller) {
                openWindow(id: "main")
                NSApp.activate()
            }
        } label: {
            Image(systemName: controller.phase.isActive ? "airplayvideo.circle.fill" : "airplayvideo")
        }
        .menuBarExtraStyle(.window)

        Settings {
            SettingsView(forgetDevices: { PinStore().forgetAll() }, controller: controller)
        }
    }

    @ViewBuilder private var root: some View {
        #if DEBUG
        if CastDemo.isEnabled {
            DemoHostView()
        } else {
            MainWindowView(controller: controller)
        }
        #else
        MainWindowView(controller: controller)
        #endif
    }
}

private enum Copy {
    static let appName = "Cast"
}
