import SwiftUI

enum Metrics {
    static let symbolColumn: CGFloat = 32
    static let rowSpacing: CGFloat = 12
    static let actionWidth: CGFloat = 78
    static let menuWidth: CGFloat = 340
    static let barRadius: CGFloat = 22
    static let settingsWidth: CGFloat = 520
    static let windowMin = CGSize(width: 420, height: 400)
    static let windowDefault = CGSize(width: 440, height: 560)
}

enum Motion {
    /// Reduce Motion removes movement and scale. Fades stay, because they carry no motion.
    static func animation(_ animation: Animation, reduced: Bool) -> Animation? { reduced ? nil : animation }
    static func barTransition(reduced: Bool) -> AnyTransition { reduced ? .opacity : .move(edge: .bottom).combined(with: .opacity) }
    static func listTransition(reduced: Bool) -> AnyTransition { reduced ? .opacity : .opacity.combined(with: .scale(scale: 0.98)) }
}

extension Animation {
    static let rowState = Animation.smooth(duration: 0.2)
    static let listDiff = Animation.smooth(duration: 0.25)
    static let barEdge = Animation.smooth(duration: 0.25)
    static let fade = Animation.easeOut(duration: 0.15)
}

#if DEBUG
/// Offscreen bitmap captures drop Liquid Glass and everything under it, so renders use an opaque stand-in of the same shape.
enum RenderMode {
    nonisolated(unsafe) static var flatSurfaces = false
}
#endif
