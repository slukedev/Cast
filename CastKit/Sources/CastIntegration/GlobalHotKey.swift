import AppKit
import Carbon.HIToolbox

/// One system-wide shortcut. Carbon hot keys need no Accessibility permission.
@MainActor
public final class GlobalHotKey {
    public struct Combo: Sendable, Equatable {
        public var keyCode: UInt32
        public var modifiers: UInt32
        public static let `default` = Combo(keyCode: UInt32(kVK_ANSI_C), modifiers: UInt32(cmdKey | optionKey | controlKey))
        public static let defaultLabel = "\u{2303}\u{2325}\u{2318}C"

        public enum Key {
            public static let keyCode = "globalShortcutKeyCode"
            public static let modifiers = "globalShortcutModifiers"
            public static let label = "globalShortcutLabel"
            public static let failed = "globalShortcutRegistrationFailed"
        }

        public init(keyCode: UInt32, modifiers: UInt32) {
            self.keyCode = keyCode
            self.modifiers = modifiers
        }

        public static func stored(in defaults: UserDefaults = .standard) -> Combo {
            guard defaults.object(forKey: Key.keyCode) != nil else { return .default }
            let combo = Combo(keyCode: UInt32(defaults.integer(forKey: Key.keyCode)), modifiers: UInt32(defaults.integer(forKey: Key.modifiers)))
            return combo.isValid ? combo : .default
        }

        public static func storedLabel(in defaults: UserDefaults = .standard) -> String {
            defaults.string(forKey: Key.label) ?? defaultLabel
        }

        public func save(label: String, to defaults: UserDefaults = .standard) {
            defaults.set(Int(keyCode), forKey: Key.keyCode)
            defaults.set(Int(modifiers), forKey: Key.modifiers)
            defaults.set(label, forKey: Key.label)
        }

        public static func reset(in defaults: UserDefaults = .standard) {
            for key in [Key.keyCode, Key.modifiers, Key.label] { defaults.removeObject(forKey: key) }
        }

        /// A global shortcut needs command, option or control, or it would fire while typing.
        public var isValid: Bool { modifiers & UInt32(cmdKey | optionKey | controlKey) != 0 }

        public static func carbonModifiers(_ flags: NSEvent.ModifierFlags) -> UInt32 {
            var result: UInt32 = 0
            if flags.contains(.command) { result |= UInt32(cmdKey) }
            if flags.contains(.option) { result |= UInt32(optionKey) }
            if flags.contains(.control) { result |= UInt32(controlKey) }
            if flags.contains(.shift) { result |= UInt32(shiftKey) }
            return result
        }

        public static func keyName(keyCode: UInt16, characters: String?) -> String {
            switch Int(keyCode) {
            case kVK_Space: return "Space"
            case kVK_Return: return "\u{21A9}"
            case kVK_Tab: return "\u{21E5}"
            case kVK_Delete: return "\u{232B}"
            case kVK_LeftArrow: return "\u{2190}"
            case kVK_RightArrow: return "\u{2192}"
            case kVK_UpArrow: return "\u{2191}"
            case kVK_DownArrow: return "\u{2193}"
            case kVK_F1: return "F1"
            case kVK_F2: return "F2"
            case kVK_F3: return "F3"
            case kVK_F4: return "F4"
            case kVK_F5: return "F5"
            case kVK_F6: return "F6"
            case kVK_F7: return "F7"
            case kVK_F8: return "F8"
            case kVK_F9: return "F9"
            case kVK_F10: return "F10"
            case kVK_F11: return "F11"
            case kVK_F12: return "F12"
            default: return characters.flatMap { $0.isEmpty ? nil : $0.uppercased() } ?? "?"
            }
        }

        public static func label(modifiers: UInt32, key: String) -> String {
            var text = ""
            if modifiers & UInt32(controlKey) != 0 { text += "\u{2303}" }
            if modifiers & UInt32(optionKey) != 0 { text += "\u{2325}" }
            if modifiers & UInt32(shiftKey) != 0 { text += "\u{21E7}" }
            if modifiers & UInt32(cmdKey) != 0 { text += "\u{2318}" }
            return text + key.uppercased()
        }
    }

    private var ref: EventHotKeyRef?
    private var handler: EventHandlerRef?
    private let action: @MainActor () -> Void

    public init(action: @escaping @MainActor () -> Void) {
        self.action = action
    }

    @discardableResult
    public func register(_ combo: Combo = .default) -> Bool {
        unregister()
        var spec = EventTypeSpec(eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed))
        InstallEventHandler(GetApplicationEventTarget(), { _, _, userData in
            guard let userData else { return noErr }
            let me = Unmanaged<GlobalHotKey>.fromOpaque(userData).takeUnretainedValue()
            DispatchQueue.main.async { MainActor.assumeIsolated { me.action() } }
            return noErr
        }, 1, &spec, Unmanaged.passUnretained(self).toOpaque(), &handler)
        let status = RegisterEventHotKey(combo.keyCode, combo.modifiers, EventHotKeyID(signature: OSType(0x4341_5354), id: 1), GetApplicationEventTarget(), 0, &ref)
        if status != noErr { unregister() }
        return status == noErr
    }

    public func unregister() {
        if let ref { UnregisterEventHotKey(ref) }
        if let handler { RemoveEventHandler(handler) }
        ref = nil
        handler = nil
    }

    isolated deinit { unregister() }
}
