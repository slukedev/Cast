import AppKit
import CastKit
import SwiftUI
import UniformTypeIdentifiers

public struct MainWindowView: View {
    @Bindable var controller: CastController
    @State private var source: SourceModel
    @State private var screenRecording: PermissionState = Self.currentScreenRecording()
    @State private var importing = false
    @State private var openedFile: URL?
    @AppStorage("onboardingComplete") private var onboarded = false
    @AppStorage("screenRecordingRequested") private var screenRecordingRequested = false

    public init(controller: CastController) {
        self.controller = controller
        let defaults = UserDefaults.standard
        let kind = SourceKind(rawValue: defaults.string(forKey: "startSource") ?? "") ?? .screen
        let quality = CastQuality(rawValue: defaults.string(forKey: "defaultQuality") ?? "") ?? .automatic
        _source = State(initialValue: SourceModel(kind: kind, quality: quality))
    }

    public var body: some View {
        MainWindowContent(
            presentation: presentation,
            source: source,
            showsSetup: !onboarded,
            actions: actions,
            finishSetup: finishSetup,
            chooseFile: { importing = true },
            searchAgain: { controller.refreshDiscovery() }
        )
        .fileImporter(isPresented: $importing, allowedContentTypes: [.audiovisualContent]) { result in
            if case .success(let url) = result { choose(url) }
        }
        .onDisappear { releaseOpenedFile() }
        .task { await controller.reloadDisplays() }
        .task(id: source.kind) { if source.kind == .window { await controller.reloadWindows() } }
        .onAppear { syncDisplay() }
        .onChange(of: displayOptions.map(\.id)) { syncDisplay() }
        .onChange(of: controller.phase) { _, phase in announce(phase) }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            screenRecording = Self.currentScreenRecording(requested: screenRecordingRequested)
            if controller.devices.isEmpty { controller.refreshDiscovery() }
        }
    }

    private static func currentScreenRecording(requested: Bool = UserDefaults.standard.bool(forKey: "screenRecordingRequested")) -> PermissionState {
        .screenRecording(requested: requested)
    }

    private var presentation: CastPresentation {
        CastPresentation(
            devices: controller.devices,
            discovery: DiscoveryPhase(controller.discovery),
            phase: controller.phase,
            activeDeviceID: controller.activeDevice?.id,
            volume: controller.volume,
            isMuted: controller.isMuted,
            displays: displayOptions,
            windows: controller.windows.map { WindowOption(id: $0.id, app: $0.appName, title: $0.title) },
            screenRecording: screenRecording,
            systemPickerAvailable: controller.isPickerAvailable
        )
    }

    private var actions: CastActions {
        CastActions(
            cast: { device in Task { await castSelection(to: device) } },
            castDroppedFile: { url, device in Task { await controller.castFile(url, to: device) } },
            trustAgain: { device in Task { await controller.trustAgain(device) } },
            stop: { controller.handle(.stop) },
            setVolume: { controller.setVolume($0) },
            setMuted: { controller.setMuted($0) },
            setPaused: { controller.setPaused($0) },
            refresh: { controller.refreshDiscovery() },
            requestScreenRecording: {
                screenRecordingRequested = true
                ScreenRecordingPermission.request()
                screenRecording = Self.currentScreenRecording(requested: true)
            },
            startDiscovery: { controller.startDiscovery() }
        )
    }

    private func finishSetup() {
        if controller.discovery == .idle { controller.startDiscovery() }
        withAnimation(.fade) { onboarded = true }
    }

    private func choose(_ url: URL) {
        releaseOpenedFile()
        if url.startAccessingSecurityScopedResource() { openedFile = url }
        source.fileURL = url
    }

    private func releaseOpenedFile() {
        openedFile?.stopAccessingSecurityScopedResource()
        openedFile = nil
    }

    private func castSelection(to device: CastDeviceInfo) async {
        await controller.cast(using: source, in: presentation, to: device)
        screenRecordingRequested = screenRecordingRequested || !ScreenRecordingPermission.isGranted
        screenRecording = Self.currentScreenRecording(requested: screenRecordingRequested)
    }

    private var displayOptions: [DisplayOption] { controller.displayOptions }

    private func syncDisplay() {
        let options = displayOptions
        source.displayID = source.effectiveDisplayID(options) ?? controller.selectedDisplayID
    }

    private func announce(_ phase: CastPhase) {
        let text: String? = switch phase {
        case .idle: nil
        case .connecting(let name): "\(Copy.connecting) \(name)"
        case .casting(let name, let paused, _): "\(paused ? Copy.paused : Copy.casting) \(name)"
        case .failed(let failure, _): Copy.status(for: .failed(failure))
        }
        if let text { AccessibilityNotification.Announcement(text).post() }
    }
}
