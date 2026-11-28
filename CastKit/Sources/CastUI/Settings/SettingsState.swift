import Foundation

struct SettingsState: Equatable, Sendable {
    var launchAtLogin = false
    var launchNeedsApproval = false
    var screenRecording: PermissionState = .allowed
    var localNetwork: PermissionState = .allowed
    var trustedDeviceCount = 0
}

struct SettingsActions {
    var setLaunchAtLogin: (Bool) -> Void = { _ in }
    var forgetDevices: () -> Void = {}
    var openScreenRecording: () -> Void = {}
    var openLocalNetwork: () -> Void = {}
    var openLoginItems: () -> Void = {}
}
