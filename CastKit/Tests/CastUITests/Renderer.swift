@testable import CastUI
import AppKit
import SwiftUI

/// Renders a view in a window that is never ordered onto a screen.
@MainActor
enum Renderer {
    static func png<V: View>(_ view: V, size: CGSize, dark: Bool, scrollToEnd: Bool = false) -> Data? {
        _ = NSApplication.shared
        NSApplication.shared.setActivationPolicy(.prohibited)
        RenderMode.flatSurfaces = true
        let controller = NSHostingController(rootView: view)
        controller.sizingOptions = []
        let window = KeyWindow(contentViewController: controller)
        window.title = "Cast"
        window.styleMask = [.titled, .closable, .resizable, .fullSizeContentView]
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let fitted = controller.sizeThatFits(in: CGSize(width: size.width, height: 1))
        let size = CGSize(width: size.width, height: max(size.height, fitted.height))
        window.setContentSize(size)
        window.isReleasedWhenClosed = false
        NotificationCenter.default.post(name: NSWindow.didBecomeKeyNotification, object: window)
        NotificationCenter.default.post(name: NSWindow.didBecomeMainNotification, object: window)
        let frame = window.contentView!.superview ?? window.contentView!
        frame.layoutSubtreeIfNeeded()
        for _ in 0..<6 { RunLoop.main.run(until: Date().addingTimeInterval(0.08)) }
        if scrollToEnd, let scroll = Self.scrollView(in: frame) {
            let clip = scroll.contentView
            let height = scroll.documentView?.frame.height ?? 0
            clip.scroll(to: NSPoint(x: 0, y: max(0, height - clip.bounds.height + scroll.contentInsets.bottom)))
            scroll.reflectScrolledClipView(clip)
            for _ in 0..<3 { RunLoop.main.run(until: Date().addingTimeInterval(0.08)) }
        }
        frame.layoutSubtreeIfNeeded()
        frame.displayIfNeeded()
        guard let rep = frame.bitmapImageRepForCachingDisplay(in: frame.bounds) else { return nil }
        frame.cacheDisplay(in: frame.bounds, to: rep)
        window.close()
        return rep.representation(using: .png, properties: [:])
    }
}

extension Renderer {
    static func scrollView(in view: NSView) -> NSScrollView? {
        if let scroll = view as? NSScrollView { return scroll }
        for sub in view.subviews { if let found = scrollView(in: sub) { return found } }
        return nil
    }
}

final class KeyWindow: NSWindow {
    override var isKeyWindow: Bool { true }
    override var isMainWindow: Bool { true }
    override var canBecomeKey: Bool { true }
}
