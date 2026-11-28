import SwiftUI

struct OnboardingView: View {
    let localNetwork: PermissionState
    let screenRecording: PermissionState
    let allowLocalNetwork: () -> Void
    let allowScreenRecording: () -> Void
    let openLocalNetworkSettings: () -> Void
    let openScreenRecordingSettings: () -> Void
    let finish: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 24)
            AppMark(size: 84)
                .accessibilityHidden(true)
            Text(Copy.setupTitle)
                .font(.title.weight(.semibold))
                .padding(.top, 16)
            Form {
                PermissionStepRow(
                    symbol: "wifi",
                    title: Copy.localNetwork,
                    detail: Copy.localNetworkDetail,
                    state: localNetwork,
                    allow: allowLocalNetwork,
                    openSettings: openLocalNetworkSettings
                )
                PermissionStepRow(
                    symbol: "display",
                    title: Copy.screenRecording,
                    detail: Copy.screenRecordingDetail,
                    state: screenRecording,
                    allow: allowScreenRecording,
                    openSettings: openScreenRecordingSettings
                )
            }
            .formStyle(.grouped)
            .scrollDisabled(true)
            .scrollContentBackground(.hidden)
            .frame(height: 170)
            .padding(.top, 8)
            Button(Copy.continueSetup, action: finish)
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .keyboardShortcut(.defaultAction)
                .disabled(localNetwork == .unknown)
            Spacer(minLength: 24)
        }
        .frame(maxWidth: .infinity)
    }
}
