import Foundation

enum SourceKind: String, CaseIterable, Identifiable, Sendable {
    case screen, window, file, url

    var id: String { rawValue }

    var title: String {
        switch self {
        case .screen: Copy.sourceScreen
        case .window: Copy.sourceWindow
        case .file: Copy.sourceFile
        case .url: Copy.sourceURL
        }
    }

    var symbol: String {
        switch self {
        case .screen: "display"
        case .window: "macwindow"
        case .file: "film"
        case .url: "link"
        }
    }

    var isLive: Bool { self == .screen || self == .window }
}
