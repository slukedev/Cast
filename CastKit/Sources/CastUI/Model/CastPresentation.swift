import CastKit
import Foundation

/// Plain values a view needs, so every state can be rendered without an engine.
struct CastPresentation: Sendable {
    var devices: [CastDeviceInfo] = []
    var discovery: DiscoveryPhase = .searching
    var phase: CastPhase = .idle
    var activeDeviceID: String?
    var volume: Double = 1
    var isMuted = false
    var displays: [DisplayOption] = []
    var windows: [WindowOption] = []
    var screenRecording: PermissionState = .allowed
    var systemPickerAvailable = true

    var isActive: Bool { phase.isActive }

    /// The device being cast to comes first, so the control bar over the bottom of the list never hides it.
    var listedDevices: [CastDeviceInfo] {
        guard isActive, let active = activeDevice else { return devices }
        return [active] + devices.filter { $0.id != active.id }
    }

    func status(of device: CastDeviceInfo) -> DeviceStatus {
        guard activeDeviceID == device.id || phase.deviceName == device.name else { return .idle }
        switch phase {
        case .idle: return .idle
        case .connecting: return .connecting
        case .casting(_, let paused, let buffering): return .casting(paused: paused, buffering: buffering)
        case .failed(let failure, _): return .failed(failure)
        }
    }

    var activeDevice: CastDeviceInfo? {
        devices.first { $0.id == activeDeviceID } ?? devices.first { $0.name == phase.deviceName && phase.isActive }
    }
}

enum DeviceStatus: Equatable, Sendable {
    case idle
    case connecting
    case casting(paused: Bool, buffering: Bool)
    case failed(CastFailure)

    var isActive: Bool {
        switch self {
        case .connecting, .casting: true
        case .idle, .failed: false
        }
    }

    var needsTrust: Bool { self == .failed(.certificateChanged) }
}
