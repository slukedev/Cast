import Foundation
@preconcurrency import CastCore

final class DeviceBridge: DeviceListener, @unchecked Sendable {
    private let found: @Sendable (CastDeviceInfo, String) -> Void
    private let lost: @Sendable (String) -> Void

    init(found: @escaping @Sendable (CastDeviceInfo, String) -> Void, lost: @escaping @Sendable (String) -> Void) {
        self.found = found
        self.lost = lost
    }

    func deviceFound(device: CastDevice, instance: String) { found(CastDeviceInfo(device), instance) }
    func deviceLost(instance: String) { lost(instance) }
}

final class StateBridge: StateListener, @unchecked Sendable {
    private let changed: @Sendable (CastState) -> Void
    private let certificate: @Sendable (Data) -> Void

    init(changed: @escaping @Sendable (CastState) -> Void, certificate: @escaping @Sendable (Data) -> Void) {
        self.changed = changed
        self.certificate = certificate
    }

    func stateChanged(state: CastState) { changed(state) }
    func certificateSeen(sha256: Data) { certificate(sha256) }
}
