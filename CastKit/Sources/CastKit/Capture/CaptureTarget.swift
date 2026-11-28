import CoreGraphics
import Foundation
@preconcurrency import ScreenCaptureKit

public struct DisplayChoice: Identifiable, Hashable, Sendable {
    public let id: CGDirectDisplayID
    public let name: String
    public let width: Int
    public let height: Int
}

public struct WindowChoice: Identifiable, Hashable, Sendable {
    public let id: CGWindowID
    public let title: String
    public let appName: String
}

/// A filter the user chose in the system content sharing picker.
public struct PickedContent: @unchecked Sendable, Equatable {
    let filter: SCContentFilter

    public static func == (lhs: PickedContent, rhs: PickedContent) -> Bool { lhs.filter === rhs.filter }
}

public enum CaptureTarget: Sendable, Equatable {
    case display(CGDirectDisplayID)
    case window(CGWindowID)
    case picked(PickedContent)

    var needsScreenRecordingGrant: Bool {
        if case .picked = self { false } else { true }
    }

    /// Where to go when the target vanished, for example an unplugged display.
    var fallback: CaptureTarget? {
        if case .display(let id) = self, id != CGMainDisplayID() { .display(CGMainDisplayID()) } else { nil }
    }
}

public enum CaptureError: Error, Sendable, Equatable {
    case permissionDenied
    case displayNotFound
    case windowNotFound
    case stoppedByUser
    case systemStopped
    case noFrames
    case failed(code: Int)

    public static func classify(_ error: Error) -> CaptureError {
        if let known = error as? CaptureError { return known }
        let ns = error as NSError
        guard ns.domain == SCStreamError.errorDomain, let code = SCStreamError.Code(rawValue: ns.code) else {
            return .failed(code: ns.code)
        }
        switch code {
        case .userDeclined: return .permissionDenied
        case .userStopped: return .stoppedByUser
        case .noDisplayList, .noCaptureSource: return .displayNotFound
        case .noWindowList: return .windowNotFound
        case .systemStoppedStream, .failedApplicationConnectionInvalid, .failedApplicationConnectionInterrupted:
            return .systemStopped
        default: return .failed(code: ns.code)
        }
    }

    public var castFailure: CastFailure {
        switch self {
        case .permissionDenied: .permissionDenied
        default: .capture
        }
    }

    /// Whether restarting the capture on the same or the main display could help.
    var isRecoverable: Bool {
        switch self {
        case .permissionDenied, .stoppedByUser, .windowNotFound: false
        default: true
        }
    }
}

public enum ScreenRecordingPermission {
    public static var isGranted: Bool { CGPreflightScreenCaptureAccess() }

    @discardableResult
    public static func request() -> Bool { CGRequestScreenCaptureAccess() }
}
