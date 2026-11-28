import AppKit
import CastKit
import Foundation

extension PermissionState {
    /// Screen Recording as the person has seen it: unknown until Cast has asked once.
    static func screenRecording(requested: Bool) -> PermissionState {
        ScreenRecordingPermission.isGranted ? .allowed : (requested ? .denied : .unknown)
    }
}

extension CastController {
    /// Displays from the engine, or from AppKit when listing them needs a permission that is missing,
    /// so the picker always has something to show and select.
    var displayOptions: [DisplayOption] {
        if !displays.isEmpty {
            return displays.map { DisplayOption(id: $0.id, name: $0.name, width: $0.width, height: $0.height) }
        }
        let key = NSDeviceDescriptionKey("NSScreenNumber")
        return NSScreen.screens.compactMap { screen in
            guard let number = screen.deviceDescription[key] as? NSNumber else { return nil }
            let scale = screen.backingScaleFactor
            return DisplayOption(
                id: CGDirectDisplayID(number.uint32Value), name: screen.localizedName,
                width: Int(screen.frame.width * scale), height: Int(screen.frame.height * scale)
            )
        }
    }

    /// Starts what `source` describes on `device`. The main window and the menu bar popover both go through
    /// here, so they refuse for the same reasons and say why in `source.castError`.
    func cast(using source: SourceModel, in presentation: CastPresentation, to device: CastDeviceInfo) async {
        source.castError = nil
        quality = source.quality
        if let reason = source.blocker(in: presentation) {
            source.castError = reason
            return
        }
        if source.usesPicker(presentation) {
            await castPickedContent(to: device)
            return
        }
        switch source.kind {
        case .screen:
            selectedDisplayID = source.effectiveDisplayID(presentation.displays) ?? selectedDisplayID
            await castScreen(to: device)
        case .window:
            guard let choice = windows.first(where: { $0.id == source.windowID }) else {
                source.castError = Copy.windowGone
                return
            }
            await castWindow(choice, to: device)
        case .file:
            guard let url = source.fileURL else {
                source.castError = Copy.chooseFileReason
                return
            }
            await castFile(url, to: device)
        case .url:
            guard let url = source.webAddress else {
                source.castError = source.address.isEmpty ? Copy.enterAddress : Copy.addressInvalid
                return
            }
            do { try await castURL(url, to: device) } catch { source.castError = Copy.addressInvalid }
        }
    }
}
