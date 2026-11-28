import AppKit
import CastIntegration
import SwiftUI

struct ShortcutRow: View {
    let store: UserDefaults
    @AppStorage private var enabled: Bool
    @AppStorage private var label: String
    @AppStorage private var failed: Bool
    @State private var recording = false
    @State private var monitor: Any?

    init(store: UserDefaults) {
        self.store = store
        _enabled = AppStorage(wrappedValue: true, "globalShortcutEnabled", store: store)
        _label = AppStorage(wrappedValue: GlobalHotKey.Combo.defaultLabel, GlobalHotKey.Combo.Key.label, store: store)
        _failed = AppStorage(wrappedValue: false, GlobalHotKey.Combo.Key.failed, store: store)
    }

    var body: some View {
        LabeledContent(Copy.globalShortcut) {
            HStack(spacing: 12) {
                if label != GlobalHotKey.Combo.defaultLabel && !recording {
                    Button(Copy.shortcutReset) { GlobalHotKey.Combo.reset(in: store) }
                        .buttonStyle(.link)
                }
                Button(recording ? Copy.shortcutRecording : label) { recording ? stopRecording() : startRecording() }
                    .buttonStyle(.bordered)
                    .disabled(!enabled)
                    .accessibilityLabel(Copy.globalShortcut)
                    .accessibilityValue(recording ? Copy.shortcutRecording : label)
                Toggle(Copy.globalShortcut, isOn: $enabled).labelsHidden().toggleStyle(.switch)
            }
        }
        if failed && enabled {
            Label(Copy.shortcutTaken, systemImage: "exclamationmark.triangle.fill")
                .foregroundStyle(.secondary, .orange)
        }
        EmptyView().onDisappear(perform: stopRecording)
    }

    private func startRecording() {
        recording = true
        monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            if event.keyCode == 53 {
                stopRecording()
                return nil
            }
            let modifiers = GlobalHotKey.Combo.carbonModifiers(event.modifierFlags)
            let combo = GlobalHotKey.Combo(keyCode: UInt32(event.keyCode), modifiers: modifiers)
            guard combo.isValid else {
                NSSound.beep()
                return nil
            }
            let key = GlobalHotKey.Combo.keyName(keyCode: event.keyCode, characters: event.charactersIgnoringModifiers)
            combo.save(label: GlobalHotKey.Combo.label(modifiers: modifiers, key: key), to: store)
            stopRecording()
            return nil
        }
    }

    private func stopRecording() {
        recording = false
        if let monitor { NSEvent.removeMonitor(monitor) }
        monitor = nil
    }
}
