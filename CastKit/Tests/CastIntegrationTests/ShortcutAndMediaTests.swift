import AppKit
import Carbon.HIToolbox
@testable import CastIntegration
import Foundation
import Testing

struct ShortcutAndMediaTests {
    @Test func modifiersConvertToCarbonFlags() {
        let flags: NSEvent.ModifierFlags = [.command, .shift]
        #expect(GlobalHotKey.Combo.carbonModifiers(flags) == UInt32(cmdKey | shiftKey))
        #expect(GlobalHotKey.Combo.carbonModifiers([]) == 0)
    }

    @Test func aShortcutNeedsCommandOptionOrControl() {
        #expect(!GlobalHotKey.Combo(keyCode: 8, modifiers: UInt32(shiftKey)).isValid)
        #expect(!GlobalHotKey.Combo(keyCode: 8, modifiers: 0).isValid)
        #expect(GlobalHotKey.Combo(keyCode: 8, modifiers: UInt32(controlKey)).isValid)
        #expect(GlobalHotKey.Combo.default.isValid)
    }

    @Test func labelsListModifiersInTheSystemOrder() {
        #expect(GlobalHotKey.Combo.label(modifiers: UInt32(cmdKey | optionKey | controlKey), key: "c") == "\u{2303}\u{2325}\u{2318}C")
        #expect(GlobalHotKey.Combo.label(modifiers: UInt32(cmdKey | shiftKey), key: "k") == "\u{21E7}\u{2318}K")
        #expect(GlobalHotKey.Combo.defaultLabel == GlobalHotKey.Combo.label(modifiers: GlobalHotKey.Combo.default.modifiers, key: "C"))
    }

    @Test func specialKeysGetNames() {
        #expect(GlobalHotKey.Combo.keyName(keyCode: UInt16(kVK_Space), characters: " ") == "Space")
        #expect(GlobalHotKey.Combo.keyName(keyCode: UInt16(kVK_F5), characters: nil) == "F5")
        #expect(GlobalHotKey.Combo.keyName(keyCode: UInt16(kVK_ANSI_K), characters: "k") == "K")
    }

    @Test func aStoredShortcutRoundTripsAndResets() {
        let suite = "cast.tests.\(UUID().uuidString)"
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        let defaults = UserDefaults(suiteName: suite)!
        #expect(GlobalHotKey.Combo.stored(in: defaults) == .default)
        let combo = GlobalHotKey.Combo(keyCode: UInt32(kVK_ANSI_K), modifiers: UInt32(cmdKey | optionKey))
        combo.save(label: "\u{2325}\u{2318}K", to: defaults)
        #expect(GlobalHotKey.Combo.stored(in: defaults) == combo)
        #expect(GlobalHotKey.Combo.storedLabel(in: defaults) == "\u{2325}\u{2318}K")
        GlobalHotKey.Combo.reset(in: defaults)
        #expect(GlobalHotKey.Combo.stored(in: defaults) == .default)
    }

    @Test func anInvalidStoredShortcutFallsBackToTheDefault() {
        let suite = "cast.tests.\(UUID().uuidString)"
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        let defaults = UserDefaults(suiteName: suite)!
        GlobalHotKey.Combo(keyCode: 8, modifiers: 0).save(label: "C", to: defaults)
        #expect(GlobalHotKey.Combo.stored(in: defaults) == .default)
    }

    @Test(arguments: [
        ("../../Library/Preferences/x.plist", "x.plist"),
        ("/etc/passwd", "passwd"),
        ("movie.mov", "movie.mov"),
        ("", "cast-media"),
        ("..", "cast-media"),
        ("a/..", "cast-media"),
    ])
    func intentFileNamesCannotEscapeTheirFolder(proposed: String, expected: String) {
        #expect(TemporaryMedia.safeName(proposed) == expected)
    }

    @Test func oldTemporaryCopiesAreRemoved() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "cast-test-\(UUID().uuidString)", directoryHint: .isDirectory)
        defer { try? FileManager.default.removeItem(at: root) }
        let old = root.appending(path: "old", directoryHint: .isDirectory)
        let fresh = root.appending(path: "fresh", directoryHint: .isDirectory)
        for directory in [old, fresh] { try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true) }
        try FileManager.default.setAttributes([.modificationDate: Date.now.addingTimeInterval(-200_000)], ofItemAtPath: old.path)
        TemporaryMedia.removeOlderThanADay(in: root)
        #expect(!FileManager.default.fileExists(atPath: old.path))
        #expect(FileManager.default.fileExists(atPath: fresh.path))
    }
}
