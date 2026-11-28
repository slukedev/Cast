import CastKit
import CoreGraphics
import Foundation
import Observation

/// What the person has chosen to cast. Lives in the view layer; the engine only sees it when Cast is pressed.
@MainActor
@Observable
final class SourceModel {
    var kind: SourceKind
    var displayID: CGDirectDisplayID?
    var windowID: UInt32?
    var usesSystemPicker = false
    var fileURL: URL?
    var address = ""
    var quality: CastQuality
    var castError: String?

    init(kind: SourceKind = .screen, quality: CastQuality = .automatic) {
        self.kind = kind
        self.quality = quality
    }

    var webAddress: URL? {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let url = URL(string: trimmed), (try? CastURLError.validate(url)) != nil,
              url.host()?.contains(".") == true else { return nil }
        return url
    }

    var addressMessage: String? {
        addressIsInvalid ? Copy.addressInvalid : castError
    }

    var addressIsInvalid: Bool {
        !address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && webAddress == nil
    }

    /// The display that Cast will use: the chosen one, else the main display, else the first.
    func effectiveDisplayID(_ displays: [DisplayOption]) -> CGDirectDisplayID? {
        if let displayID, displays.contains(where: { $0.id == displayID }) { return displayID }
        return displays.first { $0.id == CGMainDisplayID() }?.id ?? displays.first?.id
    }

    /// Without Screen Recording the engine shows the system picker, so a live cast is pointed there.
    func usesPicker(_ presentation: CastPresentation) -> Bool {
        kind.isLive && (usesSystemPicker || presentation.screenRecording != .allowed)
    }

    /// Why Cast cannot start yet, in words for the person. `nil` means pressing Cast will do something.
    func blocker(in presentation: CastPresentation) -> String? {
        switch kind {
        case .screen:
            if usesPicker(presentation) { return presentation.systemPickerAvailable ? nil : Copy.needsScreenRecording }
            return effectiveDisplayID(presentation.displays) == nil ? Copy.noDisplay : nil
        case .window:
            if usesPicker(presentation) { return presentation.systemPickerAvailable ? nil : Copy.needsScreenRecording }
            guard let windowID else { return Copy.chooseWindowReason }
            return presentation.windows.contains { $0.id == windowID } ? nil : Copy.windowGone
        case .file:
            return fileURL == nil ? Copy.chooseFileReason : nil
        case .url:
            if address.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return Copy.enterAddress }
            return webAddress == nil ? Copy.addressInvalid : nil
        }
    }

    var visibleMessage: String? { kind == .url ? addressMessage : castError }

    var isChoosingInPicker: Bool { kind.isLive && usesSystemPicker }
}

/// The two ways to point a live cast at something: one of the listed items, or the system picker.
enum LiveChoice: Hashable {
    case item(UInt32)
    case systemPicker
}

extension SourceModel {
    func choice(for id: UInt32?) -> LiveChoice? {
        if usesSystemPicker { return .systemPicker }
        return id.map(LiveChoice.item)
    }

    func summary(displays: [DisplayOption], windows: [WindowOption]) -> String? {
        if isChoosingInPicker { return Copy.systemPicker }
        return switch kind {
        case .screen:
            displays.first { $0.id == effectiveDisplayID(displays) }?.name
        case .window:
            windows.first { $0.id == windowID }?.app
        case .file:
            fileURL?.lastPathComponent
        case .url:
            webAddress?.host()
        }
    }
}
