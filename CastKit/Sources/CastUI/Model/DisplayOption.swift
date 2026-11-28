import CoreGraphics
import Foundation

struct DisplayOption: Identifiable, Hashable, Sendable {
    let id: CGDirectDisplayID
    let name: String
    let width: Int
    let height: Int

    var resolution: String {
        "\(width.formatted(.number.grouping(.never))) \u{00D7} \(height.formatted(.number.grouping(.never)))"
    }
}

struct WindowOption: Identifiable, Hashable, Sendable {
    let id: UInt32
    let app: String
    let title: String

    var label: String { title.isEmpty ? app : "\(app) \u{00B7} \(title)" }
}
