import Foundation
@preconcurrency import ScreenCaptureKit

/// Presents the system content sharing picker and returns the user's choice.
/// Picker selections do not need the Screen Recording grant.
@MainActor
final class ContentPicker: NSObject, SCContentSharingPickerObserver {
    private var continuation: CheckedContinuation<PickedContent?, Never>?

    static var isAvailable: Bool {
        if #available(macOS 27.0, *) { SCContentSharingPicker.shared.isAvailable } else { true }
    }

    func pick() async -> PickedContent? {
        guard continuation == nil else { return nil }
        let picker = SCContentSharingPicker.shared
        var configuration = SCContentSharingPickerConfiguration()
        configuration.allowedPickerModes = [.singleDisplay, .singleWindow]
        configuration.excludedBundleIDs = [Bundle.main.bundleIdentifier].compactMap { $0 }
        picker.defaultConfiguration = configuration
        picker.add(self)
        picker.isActive = true
        defer {
            picker.isActive = false
            picker.remove(self)
        }
        return await withCheckedContinuation { continuation in
            self.continuation = continuation
            picker.present()
        }
    }

    private func finish(_ result: PickedContent?) {
        continuation?.resume(returning: result)
        continuation = nil
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter, for stream: SCStream?) {
        let picked = PickedContent(filter: filter)
        Task { @MainActor in self.finish(picked) }
    }

    nonisolated func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        Task { @MainActor in self.finish(nil) }
    }

    nonisolated func contentSharingPickerStartDidFailWithError(_ error: any Error) {
        Task { @MainActor in self.finish(nil) }
    }
}
