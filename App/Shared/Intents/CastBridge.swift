import AppIntents
import AppKit
import CastKit

enum CastBridge {
    static let appBundleID = "app.cast.Cast"

    /// Set by the app so intents that run inside it skip the shared store round trip.
    @MainActor static var localHandler: (@MainActor (CastCommand) -> Void)?

    /// Runs the command in the app, or queues it in the shared store and launches the app in the background.
    @MainActor
    static func send(_ command: CastCommand) {
        if let localHandler {
            localHandler(command)
            return
        }
        AppGroup.store.send(command)
        guard NSRunningApplication.runningApplications(withBundleIdentifier: appBundleID).isEmpty,
              let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: appBundleID) else { return }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.activates = false
        configuration.addsToRecentItems = false
        NSWorkspace.shared.openApplication(at: url, configuration: configuration) { _, _ in }
    }
}
