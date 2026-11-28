import CastKit
import SwiftUI

struct MainWindowContent: View {
    let presentation: CastPresentation
    @Bindable var source: SourceModel
    let showsSetup: Bool
    var forceDropTarget = false
    let actions: CastActions
    var finishSetup: () -> Void = {}
    var chooseFile: () -> Void = {}
    var openPrivacy: () -> Void = PrivacySettings.openScreenRecording
    var searchAgain: () -> Void = {}

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var dropTargeted = false

    var body: some View {
        content
            .frame(minWidth: Metrics.windowMin.width, minHeight: Metrics.windowMin.height)
            .overlay { if dropTargeted || forceDropTarget { DropOverlay() } }
            .animation(.fade, value: dropTargeted)
            .onChange(of: source.kind) { source.castError = nil }
            .onChange(of: source.windowID) { source.castError = nil }
            .onChange(of: source.fileURL) { source.castError = nil }
            .onChange(of: source.address) { source.castError = nil }
            .dropDestination(for: URL.self) { urls, _ in
                guard let device = presentation.devices.first else { return false }
                guard let url = MediaDrop.first(in: urls) else {
                    source.castError = Copy.dropUnsupported
                    return false
                }
                actions.castDroppedFile(url, device)
                return true
            } isTargeted: { dropTargeted = $0 }
            .toolbar { toolbar }
            .navigationTitle(Copy.appName)
            .toolbar(removing: .title)
            .toolbarBackgroundVisibility(showsToolbarPicker ? .automatic : .hidden, for: .windowToolbar)
    }

    @ViewBuilder private var content: some View {
        if showsSetup {
            OnboardingView(
                localNetwork: presentation.discovery.permission,
                screenRecording: presentation.screenRecording,
                allowLocalNetwork: actions.startDiscovery,
                allowScreenRecording: actions.requestScreenRecording,
                openLocalNetworkSettings: PrivacySettings.openLocalNetwork,
                openScreenRecordingSettings: PrivacySettings.openScreenRecording,
                finish: finishSetup
            )
        } else if presentation.devices.isEmpty {
            DiscoveryPlaceholder(
                kind: DiscoveryPlaceholder.kind(for: presentation.discovery),
                searchAgain: searchAgain
            )
        } else {
            deviceForm
        }
    }

    private var deviceForm: some View {
        deviceList
            .safeAreaBar(edge: .bottom, spacing: 0) {
                if presentation.isActive, let device = presentation.activeDevice {
                    CastControlBar(
                        deviceName: device.name,
                        status: presentation.status(of: device),
                        sourceSummary: source.summary(displays: presentation.displays, windows: presentation.windows),
                        volume: presentation.volume,
                        isMuted: presentation.isMuted,
                        actions: actions
                    )
                    .transition(Motion.barTransition(reduced: reduceMotion))
                }
            }
            .scrollEdgeEffectStyle(.soft, for: .bottom)
            .animation(Motion.animation(.barEdge, reduced: reduceMotion), value: presentation.isActive)
    }

    private var deviceList: some View {
        Form {
            SourceSection(source: source, presentation: presentation, chooseFile: chooseFile, openPrivacy: openPrivacy, requestScreenRecording: actions.requestScreenRecording)
            Section(Copy.devices) {
                ForEach(presentation.listedDevices) { device in
                    DeviceRow(
                        device: device,
                        status: presentation.status(of: device),
                        blockedReason: source.blocker(in: presentation),
                        openPrivacy: openPrivacy,
                        drop: { actions.castDroppedFile($0, device); return true },
                        cast: { actions.cast(device) },
                        trustAgain: { actions.trustAgain(device) },
                        stop: actions.stop
                    )
                                        .transition(Motion.listTransition(reduced: reduceMotion))
                }
            }
        }
        .formStyle(.grouped)
        .animation(Motion.animation(.listDiff, reduced: reduceMotion), value: presentation.listedDevices.map(\.id))
    }

    private var showsToolbarPicker: Bool { !showsSetup && !presentation.devices.isEmpty }

    @ToolbarContentBuilder private var toolbar: some ToolbarContent {
        if showsToolbarPicker {
            ToolbarItem(placement: .principal) {
                Picker(Copy.sourceLabel, selection: $source.kind) {
                    ForEach(SourceKind.allCases) { Text($0.title).tag($0) }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .disabled(presentation.isActive)
            }
        }
    }
}
