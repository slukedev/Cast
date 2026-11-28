import Foundation
@preconcurrency import CastCore

enum DiscoveryHealth: Sendable, Equatable {
    case ready
    case denied
}

protocol DiscoveryProvider: AnyObject, Sendable {
    var name: String { get }
    func start(
        found: @escaping @Sendable (CastDeviceInfo, String) -> Void,
        lost: @escaping @Sendable (String) -> Void,
        health: @escaping @Sendable (DiscoveryHealth) -> Void
    ) throws
    func refresh()
    func stop()
}

/// The Rust mDNS browser.
final class RustDiscovery: DiscoveryProvider, @unchecked Sendable {
    let name = "rust"
    private let backend: any LiveBackend

    init(backend: any LiveBackend) { self.backend = backend }

    func start(
        found: @escaping @Sendable (CastDeviceInfo, String) -> Void,
        lost: @escaping @Sendable (String) -> Void,
        health: @escaping @Sendable (DiscoveryHealth) -> Void
    ) throws {
        try backend.startDiscovery(listener: DeviceBridge(found: found, lost: lost))
        health(.ready)
    }

    func refresh() { backend.refreshDiscovery() }
    func stop() { backend.stopDiscovery() }
}
