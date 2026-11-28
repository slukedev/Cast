import Foundation

/// How much detail a live cast sends. Automatic follows what the device can show.
public enum CastQuality: String, CaseIterable, Identifiable, Sendable, Codable {
    case automatic, p1080, p720

    public var id: String { rawValue }

    public struct Profile: Sendable, Equatable {
        public let maxWidth: Int
        public let maxHeight: Int
        public let bitrate: Int

        static let full = Profile(maxWidth: 1920, maxHeight: 1080, bitrate: 8_000_000)
        static let reduced = Profile(maxWidth: 1280, maxHeight: 720, bitrate: 4_000_000)
    }

    public func profile(forModel model: String) -> Profile {
        switch self {
        case .p1080: .full
        case .p720: .reduced
        case .automatic: Self.isSmallScreen(model) ? .reduced : .full
        }
    }

    /// Speakers and smart displays never show more than 720p, so sending more only costs Wi-Fi.
    static func isSmallScreen(_ model: String) -> Bool {
        let lower = model.lowercased()
        return ["mini", "audio", "speaker", "hub", "display", "group"].contains { lower.contains($0) }
    }
}
