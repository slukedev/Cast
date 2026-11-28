import Foundation

public enum TemporaryMedia {
    /// A shortcut controls the file name, so only its last path component is used.
    public static func safeName(_ proposed: String) -> String {
        let last = (proposed as NSString).lastPathComponent
        let cleaned = last.filter { !$0.isNewline && $0 != "\0" && $0 != "/" }
        return ["", ".", ".."].contains(cleaned) ? "cast-media" : cleaned
    }

    public static func removeOlderThanADay(in root: URL) {
        let cutoff = Date.now.addingTimeInterval(-86_400)
        let items = (try? FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: [.contentModificationDateKey])) ?? []
        for item in items {
            let modified = (try? item.resourceValues(forKeys: [.contentModificationDateKey]))?.contentModificationDate ?? .distantFuture
            if modified < cutoff { try? FileManager.default.removeItem(at: item) }
        }
    }
}
