import SwiftUI

struct GeneralPane: View {
    let state: SettingsState
    let actions: SettingsActions
    let store: UserDefaults
    @AppStorage private var showMenuBar: Bool
    @AppStorage private var notifyOnFailure: Bool
    @State private var launchAtLogin: Bool

    init(state: SettingsState, actions: SettingsActions, store: UserDefaults) {
        self.state = state
        self.actions = actions
        self.store = store
        _showMenuBar = AppStorage(wrappedValue: true, "showMenuBarItem", store: store)
        _notifyOnFailure = AppStorage(wrappedValue: true, "notifyOnFailure", store: store)
        _launchAtLogin = State(initialValue: state.launchAtLogin)
    }

    var body: some View {
        Form {
            Section {
                Toggle(Copy.launchAtLogin, isOn: $launchAtLogin)
                    .onChange(of: launchAtLogin) { _, enabled in actions.setLaunchAtLogin(enabled) }
                if state.launchNeedsApproval {
                    LabeledContent {
                        Button(Copy.openLoginItems, action: actions.openLoginItems)
                    } label: {
                        Text(Copy.loginApproval).foregroundStyle(.secondary)
                    }
                }
                Toggle(Copy.menuBarItem, isOn: $showMenuBar)
            }
            Section {
                ShortcutRow(store: store)
                Toggle(Copy.failureNotifications, isOn: $notifyOnFailure)
            }
        }
        .settingsPane()
    }
}
