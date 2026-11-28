import CastCore

public enum CastFailure: String, Sendable, Codable, Equatable {
    case permissionDenied
    case unreachable
    case secure
    case certificateChanged
    case busy
    case playback
    case capture
    case localNetworkDenied
    case unknown

    init(_ reason: FailureReason) {
        switch reason {
        case .unreachable: self = .unreachable
        case .secure: self = .secure
        case .certificateChanged: self = .certificateChanged
        case .busy: self = .busy
        case .playback: self = .playback
        case .protocol: self = .unknown
        }
    }
}

extension CastFailure {
    /// Failures thrown by the core while it sets a cast up, as opposed to state changes while it runs.
    init(_ error: CastError) {
        switch error {
        case .Discovery: self = .localNetworkDenied
        case .Server, .Media, .NotLive, .BadUrl: self = .unknown
        case .BadAddress: self = .unreachable
        case .BadPin: self = .certificateChanged
        }
    }

    init(thrown error: Error) {
        if let core = error as? CastError { self.init(core) } else { self = .unknown }
    }
}

public enum CastPhase: Sendable, Equatable, Codable {
    case idle
    case connecting(deviceName: String)
    case casting(deviceName: String, paused: Bool, buffering: Bool)
    case failed(CastFailure, deviceName: String?)

    public var isActive: Bool {
        switch self {
        case .connecting, .casting: true
        case .idle, .failed: false
        }
    }

    public var deviceName: String? {
        switch self {
        case .connecting(let name), .casting(let name, _, _): name
        case .failed(_, let name): name
        case .idle: nil
        }
    }

    static func from(_ state: CastState, deviceName: String) -> CastPhase {
        switch state {
        case .idle, .stopped: .idle
        case .connecting, .launching, .loaded: .connecting(deviceName: deviceName)
        case .playing: .casting(deviceName: deviceName, paused: false, buffering: false)
        case .buffering: .casting(deviceName: deviceName, paused: false, buffering: true)
        case .paused: .casting(deviceName: deviceName, paused: true, buffering: false)
        case .failed(let reason, _): .failed(CastFailure(reason), deviceName: deviceName)
        }
    }
}
