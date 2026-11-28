import Foundation

/// Remembers the certificate fingerprint of each device after the first connection.
/// Fingerprints are public hashes, so UserDefaults is enough.
public struct PinStore: Sendable {
    private let key = "devicePins"
    private let suiteName: String?

    public init(suiteName: String? = nil) { self.suiteName = suiteName }

    private var defaults: UserDefaults { suiteName.flatMap(UserDefaults.init(suiteName:)) ?? .standard }

    public func pin(for deviceID: String) -> Data? {
        (defaults.dictionary(forKey: key) as? [String: Data])?[deviceID]
    }

    public var count: Int { (defaults.dictionary(forKey: key) as? [String: Data])?.count ?? 0 }

    public func save(_ fingerprint: Data, for deviceID: String) {
        var pins = (defaults.dictionary(forKey: key) as? [String: Data]) ?? [:]
        pins[deviceID] = fingerprint
        defaults.set(pins, forKey: key)
    }

    public func forget(_ deviceID: String) {
        var pins = (defaults.dictionary(forKey: key) as? [String: Data]) ?? [:]
        pins[deviceID] = nil
        defaults.set(pins, forKey: key)
    }

    public func forgetAll() {
        defaults.removeObject(forKey: key)
    }
}
