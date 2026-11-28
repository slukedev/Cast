import CastKit
import Foundation

public enum HandoffActivity {
    public static let type = "app.cast.casting"

    public static func make(for phase: CastPhase, deviceID: String?) -> NSUserActivity? {
        guard case .casting(let name, _, _) = phase else { return nil }
        let activity = NSUserActivity(activityType: type)
        activity.title = "Casting to \(name)"
        activity.isEligibleForHandoff = true
        activity.isEligibleForSearch = false
        activity.userInfo = ["deviceID": deviceID ?? ""]
        return activity
    }

    public static func deviceID(from activity: NSUserActivity) -> String? {
        (activity.userInfo?["deviceID"] as? String).flatMap { $0.isEmpty ? nil : $0 }
    }
}
