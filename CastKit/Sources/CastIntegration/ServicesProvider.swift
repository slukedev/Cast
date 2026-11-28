import AppKit
import CastKit

/// Backs the "Cast to Device" entry in the Services menu for files and URLs.
@MainActor
public final class ServicesProvider: NSObject {
    private let handler: @MainActor (CastCommand) -> Void

    public init(handler: @escaping @MainActor (CastCommand) -> Void) {
        self.handler = handler
        super.init()
    }

    public func register() {
        NSApp.servicesProvider = self
        NSUpdateDynamicServices()
    }

    @objc public func castToDevice(_ pasteboard: NSPasteboard, userData: String, error: AutoreleasingUnsafeMutablePointer<NSString>) {
        guard let url = (pasteboard.readObjects(forClasses: [NSURL.self]) as? [URL])?.first else {
            error.pointee = "Choose a video, an audio file, or a link."
            return
        }
        handler(.castFile(url, deviceID: nil))
    }
}
