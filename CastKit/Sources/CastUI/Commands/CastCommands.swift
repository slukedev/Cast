import CastKit
import SwiftUI

public struct CastCommands: Commands {
    let controller: CastController

    public init(controller: CastController) {
        self.controller = controller
    }

    public var body: some Commands {
        CommandMenu(Copy.appName) {
            Button(Copy.stop) { controller.handle(.stop) }
                .keyboardShortcut(".", modifiers: .command)
                .disabled(!controller.phase.isActive)
            Button(isPaused ? Copy.resume : Copy.pause) { controller.setPaused(!isPaused) }
                .keyboardShortcut("p", modifiers: [.command, .option])
                .disabled(!isCasting)
            Divider()
            Button(controller.isMuted ? Copy.unmute : Copy.mute) { controller.setMuted(!controller.isMuted) }
                .keyboardShortcut("m", modifiers: [.command, .shift])
                .disabled(!isCasting)
            Button("Volume Up") { controller.setVolume(controller.volume + 0.1) }
                .keyboardShortcut(.upArrow, modifiers: [.command, .option])
                .disabled(!controller.phase.isActive)
            Button("Volume Down") { controller.setVolume(controller.volume - 0.1) }
                .keyboardShortcut(.downArrow, modifiers: [.command, .option])
                .disabled(!controller.phase.isActive)
            Divider()
            Button("Refresh Devices") { controller.refreshDiscovery() }
                .keyboardShortcut("r", modifiers: .command)
        }
    }

    private var isCasting: Bool {
        if case .casting = controller.phase { true } else { false }
    }

    private var isPaused: Bool {
        if case .casting(_, true, _) = controller.phase { true } else { false }
    }
}
