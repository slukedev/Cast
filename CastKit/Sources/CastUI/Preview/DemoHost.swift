#if DEBUG
import Observation
import SwiftUI

@MainActor
@Observable
final class DemoState {
    static let shared = DemoState()

    enum Entry: Identifiable {
        case main(MainScenario)
        case menu(MenuScenario)
        case settings(SettingsScenario)

        var id: String {
            switch self {
            case .main(let scenario): "main-\(scenario.id)"
            case .menu(let scenario): scenario.id
            case .settings(let scenario): scenario.id
            }
        }
    }

    let entries: [Entry] = MainScenario.all.map(Entry.main) + MenuScenario.all.map(Entry.menu) + SettingsScenario.all.map(Entry.settings)
    var index: Int

    init() {
        let wanted = CommandLine.arguments.drop { $0 != "-CastDemoScenario" }.dropFirst().first
        index = entries.firstIndex { $0.id == wanted } ?? 0
    }

    var current: Entry { entries[index] }

    func step(_ delta: Int) {
        index = (index + delta + entries.count) % entries.count
    }
}

public enum CastDemo {
    public static var isEnabled: Bool { CommandLine.arguments.contains("-CastDemo") }
}

/// A debug-only host that shows every state from fixtures, so a hidden build can be captured state by state.
public struct DemoHostView: View {
    private let state = DemoState.shared

    public init() {}

    public var body: some View {
        let entry = state.current
        Group {
            switch entry {
            case .main(let scenario):
                MainWindowContent(
                    presentation: scenario.presentation,
                    source: scenario.makeSource(),
                    showsSetup: scenario.showsSetup,
                    forceDropTarget: scenario.dropTargeted,
                    actions: CastActions()
                )
            case .menu(let scenario):
                QuickCastContent(presentation: scenario.presentation, actions: CastActions(), openMainWindow: {}, quit: {})
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
            case .settings(let scenario):
                SettingsContent(state: scenario.state, actions: SettingsActions(), store: UserDefaults(suiteName: "cast.demo") ?? .standard, selection: scenario.pane)
            }
        }
        .id(entry.id)
        .navigationTitle(entry.id)
    }
}

public struct DemoCommands: Commands {
    public init() {}

    public var body: some Commands {
        CommandMenu("Demo") {
            Button("Next State") { DemoState.shared.step(1) }.keyboardShortcut("]", modifiers: .command)
            Button("Previous State") { DemoState.shared.step(-1) }.keyboardShortcut("[", modifiers: .command)
        }
    }
}
#endif
