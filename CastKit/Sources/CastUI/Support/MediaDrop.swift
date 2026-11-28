import Foundation
import UniformTypeIdentifiers

enum MediaDrop {
    static func accepts(_ url: URL) -> Bool {
        guard url.isFileURL, let type = UTType(filenameExtension: url.pathExtension) else { return false }
        return type.conforms(to: .audiovisualContent)
    }

    static func first(in urls: [URL]) -> URL? {
        urls.first(where: accepts)
    }
}
