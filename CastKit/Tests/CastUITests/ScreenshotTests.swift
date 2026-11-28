@testable import CastUI
import CastKit
import SwiftUI
import Testing

@MainActor
struct ScreenshotTests {
    private let output = ProcessInfo.processInfo.environment["CAST_SCREENSHOT_DIR"]

    private func save(_ data: Data?, name: String, dark: Bool) throws {
        let data = try #require(data)
        #expect(data.count > 1000)
        guard let output else { return }
        let directory = URL(fileURLWithPath: output, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try data.write(to: directory.appendingPathComponent("\(name)-\(dark ? "dark" : "light").png"))
    }

    nonisolated static let appearances: [Bool] = ProcessInfo.processInfo.environment["CAST_SCREENSHOT_DIR"] == nil ? [false] : [false, true]

    @Test(arguments: MainScenario.all, Self.appearances)
    func main(scenario: MainScenario, dark: Bool) throws {
        let view = MainWindowContent(
            presentation: scenario.presentation,
            source: scenario.makeSource(),
            showsSetup: scenario.showsSetup,
            forceDropTarget: scenario.dropTargeted,
            actions: CastActions()
        )
        try save(Renderer.png(view, size: scenario.size, dark: dark), name: "main-\(scenario.id)", dark: dark)
    }

    @Test(arguments: Self.appearances)
    func scrolledToEnd(dark: Bool) throws {
        let scenario = try #require(MainScenario.all.first { $0.id == "min-size-casting-many" })
        let view = MainWindowContent(
            presentation: scenario.presentation, source: scenario.makeSource(), showsSetup: false, actions: CastActions()
        )
        try save(Renderer.png(view, size: scenario.size, dark: dark, scrollToEnd: true), name: "main-min-size-casting-many-scrolled", dark: dark)
    }

    @Test(arguments: MenuScenario.all, Self.appearances)
    func menu(scenario: MenuScenario, dark: Bool) throws {
        let view = QuickCastContent(
            presentation: scenario.presentation,
            actions: CastActions(),
            openMainWindow: {},
            quit: {}
        )
        .fixedSize()
        .background(.windowBackground)
        try save(Renderer.png(view, size: CGSize(width: 380, height: 520), dark: dark), name: scenario.id, dark: dark)
    }

    @Test(arguments: SettingsScenario.all, Self.appearances)
    func settings(scenario: SettingsScenario, dark: Bool) throws {
        let suite = "cast.ui.tests.\(UUID().uuidString)"
        let store = try #require(UserDefaults(suiteName: suite))
        defer { store.removePersistentDomain(forName: suite) }
        let view = SettingsContent(state: scenario.state, actions: SettingsActions(), store: store, selection: scenario.pane)
        try save(Renderer.png(view, size: CGSize(width: 560, height: 520), dark: dark), name: scenario.id, dark: dark)
    }
}

@MainActor
struct SegmentedContrastTests {
    @Test(.enabled(if: ProcessInfo.processInfo.environment["CAST_SCREENSHOT_DIR"] != nil, "Renders only when CAST_SCREENSHOT_DIR names an output folder"), arguments: [false, true])
    func selectedSegmentIsReadable(dark: Bool) throws {
        let output = try #require(ProcessInfo.processInfo.environment["CAST_SCREENSHOT_DIR"].map { URL(fileURLWithPath: $0) })
        struct Host: View {
            @State var kind = SourceKind.screen
            var body: some View {
                VStack(spacing: 16) {
                    ForEach([ControlActiveState.key, .active, .inactive], id: \.self) { state in
                        Picker("Source", selection: $kind) { ForEach(SourceKind.allCases) { Text($0.title).tag($0) } }
                            .pickerStyle(.segmented).labelsHidden().environment(\.controlActiveState, state)
                    }
                }
                .padding(20).background(.windowBackground)
            }
        }
        let data = try #require(Renderer.png(Host(), size: CGSize(width: 420, height: 180), dark: dark))
        try FileManager.default.createDirectory(at: output, withIntermediateDirectories: true)
        try data.write(to: output.appendingPathComponent("segmented-\(dark ? "dark" : "light").png"))
    }
}
