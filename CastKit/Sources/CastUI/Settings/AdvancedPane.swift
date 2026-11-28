import SwiftUI

struct AdvancedPane: View {
    let state: SettingsState
    let actions: SettingsActions
    let store: UserDefaults
    @State private var confirmingForget = false

    var body: some View {
        Form {
            Section {
                LabeledContent(Copy.trustedDevices) {
                    HStack(spacing: 12) {
                        Text(Copy.deviceCount(state.trustedDeviceCount)).foregroundStyle(.secondary)
                        Button(Copy.forgetAll, role: .destructive) { confirmingForget = true }
                            .disabled(state.trustedDeviceCount == 0)
                    }
                }
            } footer: {
                Text(Copy.forgetFooter)
            }
            Section {
                LabeledContent(Copy.setup) {
                    Button(Copy.showAgain) { store.set(false, forKey: "onboardingComplete") }
                }
            }
        }
        .settingsPane()
        .confirmationDialog(
            Copy.forgetTitle(count: state.trustedDeviceCount),
            isPresented: $confirmingForget,
            titleVisibility: .visible
        ) {
            Button(Copy.forgetButton(count: state.trustedDeviceCount), role: .destructive, action: actions.forgetDevices)
            Button(Copy.cancel, role: .cancel) {}
        }
    }
}
