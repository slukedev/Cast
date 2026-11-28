import Foundation

enum DeviceSymbol {
    static func name(forModel model: String) -> String {
        let lower = model.lowercased()
        if lower.contains("mini") || lower.contains("audio") || lower.contains("speaker") || lower.contains("group") {
            return "hifispeaker"
        }
        if lower.contains("hub") || lower.contains("display") { return "rectangle.on.rectangle" }
        return "tv"
    }
}
