import CastKit
import SwiftUI

struct DiscoveryPlaceholder: View {
    enum Kind: Equatable {
        case searching, empty, localNetworkDenied, needsSetup
    }

    static func kind(for state: DiscoveryPhase) -> Kind {
        switch state {
        case .idle: .needsSetup
        case .searching: .searching
        case .ready: .empty
        case .localNetworkDenied: .localNetworkDenied
        }
    }

    let kind: Kind
    var compact = false
    var searchAgain: () -> Void = {}
    var openApp: () -> Void = {}
    var openPrivacy: () -> Void = PrivacySettings.openLocalNetwork

    var body: some View {
        ContentUnavailableView {
            switch kind {
            case .searching:
                Label(Copy.searchingTitle, systemImage: "wifi")
            case .empty:
                Label(Copy.noDevicesTitle, systemImage: "wifi.slash")
            case .localNetworkDenied:
                Label(Copy.localNetworkTitle, systemImage: "network.slash")
            case .needsSetup:
                Label(Copy.setupNeededTitle, systemImage: "wifi")
            }
        } description: {
            switch kind {
            case .searching:
                ProgressView().controlSize(.small)
            case .empty:
                if !compact { Text(Copy.noDevicesDetail) }
            case .localNetworkDenied:
                if !compact { Text(FailureCopyText.localNetwork) }
            case .needsSetup:
                if !compact { Text(Copy.setupNeededDetail) }
            }
        } actions: {
            switch kind {
            case .searching:
                EmptyView()
            case .empty:
                Button(Copy.searchAgain, action: searchAgain)
            case .localNetworkDenied:
                Button(Copy.privacyAction, action: openPrivacy)
                    .buttonStyle(.borderedProminent)
            case .needsSetup:
                Button(Copy.openCast, action: openApp)
                    .buttonStyle(.borderedProminent)
            }
        }
        .accessibilityElement(children: .combine)
    }
}

enum FailureCopyText {
    static let localNetwork = "Allow Local Network access in System Settings."
}

enum PrivacySettings {
    static func openLocalNetwork() {
        open("x-apple.systempreferences:com.apple.preference.security?Privacy_LocalNetwork")
    }

    static func openScreenRecording() {
        open("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
    }

    static func openLoginItems() {
        open("x-apple.systempreferences:com.apple.LoginItems-Settings.extension")
    }

    private static func open(_ string: String) {
        if let url = URL(string: string) { NSWorkspace.shared.open(url) }
    }
}
