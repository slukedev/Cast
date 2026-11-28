import os

enum CastLog {
    static let controller = Logger(subsystem: "app.cast.engine", category: "controller")
    static let pipeline = Logger(subsystem: "app.cast.engine", category: "pipeline")

    static func describe(_ phase: CastPhase) -> String {
        switch phase {
        case .idle: "idle"
        case .connecting: "connecting"
        case .casting(_, let paused, let buffering): paused ? "paused" : buffering ? "buffering" : "casting"
        case .failed(let failure, _): "failed(\(failure.rawValue))"
        }
    }

    static func describe(_ target: CaptureTarget) -> String {
        switch target {
        case .display: "display"
        case .window: "window"
        case .picked: "picked"
        }
    }
}
