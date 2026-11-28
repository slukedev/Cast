import CastKit
import SwiftUI

struct CastingPane: View {
    let state: SettingsState
    let actions: SettingsActions
    @AppStorage private var startSource: String
    @AppStorage private var quality: String
    @AppStorage private var resumeAfterWake: Bool
    @AppStorage private var keepAwake: Bool

    init(state: SettingsState, actions: SettingsActions, store: UserDefaults) {
        self.state = state
        self.actions = actions
        _startSource = AppStorage(wrappedValue: SourceKind.screen.rawValue, "startSource", store: store)
        _quality = AppStorage(wrappedValue: CastQuality.automatic.rawValue, "defaultQuality", store: store)
        _resumeAfterWake = AppStorage(wrappedValue: false, "resumeAfterWake", store: store)
        _keepAwake = AppStorage(wrappedValue: true, "keepAwakeWhileCasting", store: store)
    }

    var body: some View {
        Form {
            Section {
                Picker(Copy.startWith, selection: $startSource) {
                    ForEach(SourceKind.allCases) { Text($0.title).tag($0.rawValue) }
                }
                Picker(Copy.defaultQuality, selection: $quality) {
                    ForEach(CastQuality.allCases) { Text($0.title).tag($0.rawValue) }
                }
            }
            Section {
                Toggle(Copy.keepAwake, isOn: $keepAwake)
            } footer: {
                Text(Copy.keepAwakeFooter)
            }
            Section {
                Toggle(Copy.resumeAfterWake, isOn: $resumeAfterWake)
            } footer: {
                Text(Copy.resumeAfterWakeFooter)
            }
            Section(Copy.permissions) {
                PermissionRow(title: Copy.screenRecording, state: state.screenRecording, openSettings: actions.openScreenRecording)
                PermissionRow(title: Copy.localNetwork, state: state.localNetwork, openSettings: actions.openLocalNetwork)
            }
        }
        .settingsPane()
    }
}

private struct PermissionRow: View {
    let title: String
    let state: PermissionState
    let openSettings: () -> Void

    var body: some View {
        LabeledContent(title) {
            switch state {
            case .allowed:
                Label(Copy.allowed, systemImage: "checkmark.circle.fill")
                    .foregroundStyle(.secondary, .green)
            case .checking:
                Text(Copy.checking).foregroundStyle(.secondary)
            case .unknown:
                Text(Copy.notSetUp).foregroundStyle(.secondary)
            case .denied:
                HStack(spacing: 10) {
                    Text(Copy.notAllowed).foregroundStyle(.secondary)
                    Button(Copy.openSettings, action: openSettings)
                }
            }
        }
    }
}
