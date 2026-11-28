import Foundation

/// Why a URL was refused before anything was sent to the device.
public enum CastURLError: Error, Sendable, Equatable {
    case unsupportedScheme
    case missingHost
    case hasCredentials
    case malformed

    /// Only absolute http and https URLs without credentials can be cast.
    public static func validate(_ url: URL) throws(CastURLError) {
        let text = url.absoluteString
        guard !text.contains(where: { $0.isWhitespace || $0.isNewline || $0.asciiValue.map { $0 < 0x20 || $0 == 0x7f } == true }) else {
            throw .malformed
        }
        guard let scheme = url.scheme?.lowercased(), scheme == "http" || scheme == "https" else { throw .unsupportedScheme }
        guard let host = url.host(percentEncoded: true), !host.isEmpty else { throw .missingHost }
        guard url.user == nil, url.password == nil else { throw .hasCredentials }
    }
}
