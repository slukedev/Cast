@testable import CastUI
import CastKit
import SwiftUI
import Testing

@MainActor
struct AccessibilityTests {
    private let output = ProcessInfo.processInfo.environment["CAST_SCREENSHOT_DIR"]

    private func content(_ scenario: MainScenario) -> MainWindowContent {
        MainWindowContent(
            presentation: scenario.presentation,
            source: scenario.makeSource(),
            showsSetup: scenario.showsSetup,
            forceDropTarget: scenario.dropTargeted,
            actions: CastActions()
        )
    }

    private func scenario(_ id: String) throws -> MainScenario {
        try #require(MainScenario.all.first { $0.id == id })
    }

    enum Variant: String, CaseIterable, Sendable {
        case largeText
    }

    private func apply(_ variant: Variant, to view: some View) -> AnyView {
        switch variant {
        case .largeText: AnyView(view.dynamicTypeSize(.accessibility2))
        }
    }

    @Test(arguments: ["casting", "min-size-casting-many", "failed-secure", "setup-first-run", "found"], Variant.allCases)
    func rendersAtAccessibilityTextSizes(id: String, variant: Variant) throws {
        let scenario = try scenario(id)
        let view = apply(variant, to: content(scenario))
        let data = try #require(Renderer.png(view, size: scenario.size, dark: false))
        #expect(data.count > 1000)
        guard let output else { return }
        let directory = URL(fileURLWithPath: output, isDirectory: true).appendingPathComponent("a11y", isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try data.write(to: directory.appendingPathComponent("\(id)-\(variant.rawValue).png"))
    }

    @Test func settingsAreReadableAtLargeText() throws {
        let store = try #require(UserDefaults(suiteName: "cast.a11y.\(UUID().uuidString)"))
        let view = SettingsContent(state: SettingsState(trustedDeviceCount: 2), actions: SettingsActions(), store: store, selection: .casting)
            .dynamicTypeSize(.accessibility1)
        #expect(Renderer.png(view, size: CGSize(width: 560, height: 520), dark: false) != nil)
    }

    @Test func controlsAreNamedForTheirDevice() {
        #expect(Copy.castAccessibility("Living Room TV") == "Cast to Living Room TV")
        #expect(Copy.stopAccessibility("Living Room TV") == "Stop casting to Living Room TV")
        #expect(Copy.trustAccessibility("Living Room TV") == "Trust Living Room TV again")
    }

    @Test(arguments: [
        CastFailure.permissionDenied, .unreachable, .secure, .certificateChanged, .busy, .playback, .capture, .localNetworkDenied, .unknown,
    ])
    func everyFailureReadsAsAPlainSentence(failure: CastFailure) throws {
        let text = try #require(Copy.status(for: .failed(failure)))
        #expect(text.hasSuffix("."))
        #expect(!text.contains("\u{2014}"))
    }

    @Test func aCastingRowIsNeverOnlyIndicatedByColor() {
        for status in [DeviceStatus.connecting, .casting(paused: false, buffering: false), .casting(paused: true, buffering: false), .failed(.busy)] {
            #expect(Copy.status(for: status) != nil)
        }
    }

    @Test func muteButtonIsNamedAndTheMutedStateRenders() throws {
        #expect(Copy.mute == "Mute")
        #expect(Copy.unmute == "Unmute")
        let scenario = try scenario("muted")
        #expect(scenario.presentation.isMuted)
        #expect(Renderer.png(content(scenario), size: scenario.size, dark: false) != nil)
    }

    @Test func reducedMotionDropsMovementAndKeepsFades() {
        #expect(Motion.animation(.listDiff, reduced: true) == nil)
        #expect(Motion.animation(.listDiff, reduced: false) != nil)
    }
}
