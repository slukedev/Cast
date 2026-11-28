import CastIntegration
import CastKit
import SwiftUI

public struct SettingsView: View {
    private let forgetDevices: () -> Void
    private let controller: CastController?
    @State private var refresh = 0

    public init(forgetDevices: @escaping () -> Void, controller: CastController? = nil) {
        self.forgetDevices = forgetDevices
        self.controller = controller
    }

    public var body: some View {
        SettingsContent(
            state: state,
            actions: SettingsActions(
                setLaunchAtLogin: { enabled in
                    try? LaunchAtLogin.setEnabled(enabled)
                    refresh += 1
                },
                forgetDevices: {
                    forgetDevices()
                    refresh += 1
                },
                openScreenRecording: PrivacySettings.openScreenRecording,
                openLocalNetwork: PrivacySettings.openLocalNetwork,
                openLoginItems: PrivacySettings.openLoginItems
            ),
            store: .standard,
            version: Self.version
        )
        .id(refresh)
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in refresh += 1 }
    }

    private var state: SettingsState {
        let pins = PinStore().count
        return SettingsState(
            launchAtLogin: LaunchAtLogin.isEnabled || LaunchAtLogin.needsApproval,
            launchNeedsApproval: LaunchAtLogin.needsApproval,
            screenRecording: ScreenRecordingPermission.isGranted ? .allowed : .denied,
            localNetwork: controller.map { DiscoveryPhase($0.discovery).permission } ?? .allowed,
            trustedDeviceCount: pins
        )
    }

    private static var version: String {
        let info = Bundle.main.infoDictionary
        let short = info?["CFBundleShortVersionString"] as? String ?? "0.1.0"
        let build = info?["CFBundleVersion"] as? String ?? "1"
        return "Version \(short) (\(build))"
    }
}
