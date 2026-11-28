import CastKit
import UserNotifications

/// Posts a notification only when a cast fails while the app is not frontmost.
/// Permission is asked the first time a cast starts, not at launch.
@MainActor
public final class FailureNotifier {
    private static let identifier = "cast.failure"
    private var lastFailure: CastPhase?

    public init() {}

    public func requestAuthorizationIfNeeded() async {
        let center = UNUserNotificationCenter.current()
        let settings = await center.notificationSettings()
        guard settings.authorizationStatus == .notDetermined else { return }
        _ = try? await center.requestAuthorization(options: [.alert])
    }

    public func notify(for phase: CastPhase, appIsActive: Bool) {
        switch phase {
        case .connecting:
            lastFailure = nil
            let center = UNUserNotificationCenter.current()
            center.removeDeliveredNotifications(withIdentifiers: [Self.identifier])
            Task { await requestAuthorizationIfNeeded() }
        case .failed(let failure, let device):
            guard !appIsActive, lastFailure != phase else { return }
            lastFailure = phase
            let content = UNMutableNotificationContent()
            content.title = device.map { "Couldn\u{2019}t Cast to \($0)" } ?? "Couldn\u{2019}t Cast"
            content.body = FailureCopy.message(for: failure)
            let request = UNNotificationRequest(identifier: Self.identifier, content: content, trigger: nil)
            UNUserNotificationCenter.current().add(request) { _ in }
        case .idle, .casting:
            lastFailure = nil
        }
    }
}

public enum FailureCopy {
    public static func message(for failure: CastFailure) -> String {
        switch failure {
        case .permissionDenied: "Allow Screen Recording in System Settings."
        case .unreachable: "The device isn\u{2019}t responding."
        case .secure: "A secure connection couldn\u{2019}t be made."
        case .certificateChanged: "The device\u{2019}s identity changed."
        case .busy: "The device is in use by another app."
        case .playback: "The device couldn\u{2019}t play the stream."
        case .capture: "The screen is no longer available."
        case .localNetworkDenied: "Allow Local Network access in System Settings."
        case .unknown: "Something went wrong."
        }
    }
}
