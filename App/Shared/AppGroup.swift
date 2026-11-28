import CastKit
import Foundation

enum AppGroup {
    static let id: String = Bundle.main.object(forInfoDictionaryKey: "CastAppGroupID") as? String ?? CastSharedStore.groupID

    static var store: CastSharedStore { CastSharedStore(suiteName: id) }

    private static let pendingKey = "pendingFileDevice"
    private static let pendingTTL: TimeInterval = 30

    /// A file handed to the app through LaunchServices carries no device, so the choice travels here.
    static func setPendingDevice(_ deviceID: String) {
        UserDefaults(suiteName: id)?.set([deviceID, Date.now.timeIntervalSince1970] as [Any], forKey: pendingKey)
    }

    static func takePendingDevice() -> String? {
        let defaults = UserDefaults(suiteName: id)
        defer { defaults?.removeObject(forKey: pendingKey) }
        guard let pair = defaults?.array(forKey: pendingKey), pair.count == 2,
              let deviceID = pair[0] as? String, let stamp = pair[1] as? Double,
              Date.now.timeIntervalSince1970 - stamp < pendingTTL else { return nil }
        return deviceID
    }
}
