import AppKit
import SwiftUI

/// A small waveform that moves while a cast is live. The repeating effect runs in AppKit so
/// Core Animation drives it and SwiftUI never re-lays out the window per frame.
struct LiveIndicator: NSViewRepresentable {
    var isMoving: Bool

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeNSView(context: Context) -> NSImageView {
        let view = NSImageView()
        view.image = NSImage(systemSymbolName: "waveform", accessibilityDescription: nil)
        view.symbolConfiguration = NSImage.SymbolConfiguration(pointSize: 12, weight: .semibold)
        view.contentTintColor = .controlAccentColor
        view.setAccessibilityElement(false)
        return view
    }

    func updateNSView(_ view: NSImageView, context: Context) {
        guard context.coordinator.isMoving != isMoving else { return }
        context.coordinator.isMoving = isMoving
        if isMoving {
            view.addSymbolEffect(.variableColor.iterative.dimInactiveLayers.reversing, options: .repeating)
        } else {
            view.removeAllSymbolEffects()
        }
    }

    final class Coordinator {
        var isMoving = false
    }
}
