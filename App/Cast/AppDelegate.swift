import AppKit
import CastIntegration
import CastKit

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var dock: DockMenuBuilder?

    func applicationDidFinishLaunching(_ notification: Notification) {
        AppModel.shared.start()
    }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard AppModel.shared.controller.phase.isActive else { return .terminateNow }
        Task {
            await AppModel.shared.controller.stopForTermination()
            NSApp.reply(toApplicationShouldTerminate: true)
        }
        return .terminateLater
    }

    func applicationWillTerminate(_ notification: Notification) {
        AppModel.shared.stop()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationDockMenu(_ sender: NSApplication) -> NSMenu? {
        let builder = DockMenuBuilder(controller: AppModel.shared.controller)
        dock = builder
        return builder.menu()
    }

    func application(_ application: NSApplication, open urls: [URL]) {
        guard let url = urls.first else { return }
        AppModel.shared.dispatch(.castFile(url, deviceID: AppGroup.takePendingDevice()))
    }

    func application(_ application: NSApplication, continue userActivity: NSUserActivity, restorationHandler: @escaping ([any NSUserActivityRestoring]) -> Void) -> Bool {
        guard userActivity.activityType == HandoffActivity.type else { return false }
        NSApp.activate()
        return true
    }
}
