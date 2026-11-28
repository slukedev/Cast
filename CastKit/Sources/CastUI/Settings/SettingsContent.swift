import SwiftUI

struct SettingsContent: View {
    let state: SettingsState
    let actions: SettingsActions
    let store: UserDefaults
    var version = "Version 0.1.0"
    enum Pane: Hashable { case general, casting, advanced, about }

    @State private var current: Pane

    init(state: SettingsState, actions: SettingsActions, store: UserDefaults, version: String = "Version 0.1.0", selection: Pane = .general) {
        self.state = state
        self.actions = actions
        self.store = store
        self.version = version
        _current = State(initialValue: selection)
    }

    var body: some View {
        TabView(selection: $current) {
            Tab(Copy.general, systemImage: "gearshape", value: Pane.general) {
                GeneralPane(state: state, actions: actions, store: store)
            }
            Tab(Copy.castingPane, systemImage: "airplayvideo", value: Pane.casting) {
                CastingPane(state: state, actions: actions, store: store)
            }
            Tab(Copy.advanced, systemImage: "gearshape.2", value: Pane.advanced) {
                AdvancedPane(state: state, actions: actions, store: store)
            }
            Tab(Copy.about, systemImage: "info.circle", value: Pane.about) {
                AboutPane(version: version)
            }
        }
    }
}
