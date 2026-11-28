import CastKit

extension CastQuality {
    var title: String {
        switch self {
        case .automatic: Copy.qualityAutomatic
        case .p1080: "1080p"
        case .p720: "720p"
        }
    }
}
