import CastKit
import SwiftUI

public struct QuickCastView: View {
    @Bindable var controller: CastController
    let openMainWindow: () -> Void
    @State private var source: SourceModel
    @AppStorage("screenRecordingRequested") private var screenRecordingRequested = false

    public init(controller: CastController, openMainWindow: @escaping () -> Void) {
        self.controller = controller
        self.openMainWindow = openMainWindow
        let quality = CastQuality(rawValue: UserDefaults.standard.string(forKey: "defaultQuality") ?? "") ?? .automatic
        _source = State(initialValue: SourceModel(kind: .screen, quality: quality))
    }

    private var presentation: CastPresentation {
        CastPresentation(
            devices: controller.devices,
            discovery: DiscoveryPhase(controller.discovery),
            phase: controller.phase,
            activeDeviceID: controller.activeDevice?.id,
            volume: controller.volume,
            isMuted: controller.isMuted,
            displays: controller.displayOptions,
            screenRecording: .screenRecording(requested: screenRecordingRequested),
            systemPickerAvailable: controller.isPickerAvailable
        )
    }

    public var body: some View {
        QuickCastContent(
            presentation: presentation,
            actions: CastActions(
                cast: { device in
                    Task {
                        await controller.cast(using: source, in: presentation, to: device)
                        screenRecordingRequested = screenRecordingRequested || !ScreenRecordingPermission.isGranted
                    }
                },
                trustAgain: { device in Task { await controller.trustAgain(device) } },
                stop: { controller.handle(.stop) },
                setVolume: { controller.setVolume($0) },
                setMuted: { controller.setMuted($0) },
                setPaused: { controller.setPaused($0) },
                refresh: { controller.refreshDiscovery() },
                requestScreenRecording: {
                    screenRecordingRequested = true
                    ScreenRecordingPermission.request()
                }
            ),
            openMainWindow: openMainWindow,
            quit: { NSApplication.shared.terminate(nil) },
            blockedReason: source.blocker(in: presentation),
            message: source.castError
        )
        .task { await controller.reloadDisplays() }
        .onChange(of: controller.phase) { source.castError = nil }
    }
}
