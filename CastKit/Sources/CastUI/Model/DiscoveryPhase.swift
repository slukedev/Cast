import CastKit

enum DiscoveryPhase: Sendable, Equatable {
    case idle, searching, ready, localNetworkDenied

    init(_ state: CastController.DiscoveryState) {
        switch state {
        case .idle: self = .idle
        case .searching: self = .searching
        case .ready: self = .ready
        case .localNetworkDenied: self = .localNetworkDenied
        }
    }

    var permission: PermissionState {
        switch self {
        case .idle: .unknown
        case .searching: .checking
        case .ready: .allowed
        case .localNetworkDenied: .denied
        }
    }
}
