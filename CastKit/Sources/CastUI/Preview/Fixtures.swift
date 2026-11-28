#if DEBUG
import CastKit
import Foundation

enum Fixtures {
    static let living = CastDeviceInfo(id: "living", name: "Living Room TV", model: "Chromecast", host: "192.168.1.20")
    static let bedroom = CastDeviceInfo(id: "bedroom", name: "Bedroom", model: "Chromecast with Google TV", host: "192.168.1.21")
    static let kitchen = CastDeviceInfo(id: "kitchen", name: "Kitchen Display", model: "Google Nest Hub", host: "192.168.1.22")
    static let office = CastDeviceInfo(id: "office", name: "Office Speaker", model: "Google Nest Mini", host: "192.168.1.23")
    static let longName = CastDeviceInfo(
        id: "long", name: "Conference Room on the Third Floor Next to the Kitchen", model: "Chromecast Ultra", host: "192.168.1.24"
    )

    static let four = [bedroom, kitchen, living, office]

    static let windows = [
        WindowOption(id: 11, app: "Keynote", title: "Q4 Plan"),
        WindowOption(id: 12, app: "Safari", title: "Apple"),
        WindowOption(id: 13, app: "Xcode", title: "Cast"),
    ]

    static let oneDisplay = [DisplayOption(id: 1, name: "Display 1", width: 3024, height: 1964)]
    static let twoDisplays = [
        DisplayOption(id: 1, name: "Display 1", width: 3024, height: 1964),
        DisplayOption(id: 2, name: "Display 2", width: 2560, height: 1440),
    ]

    static func many(_ count: Int) -> [CastDeviceInfo] {
        (0..<count).map { index in
            CastDeviceInfo(
                id: "device-\(index)", name: "Room \(index + 1)", model: index.isMultiple(of: 3) ? "Google Nest Mini" : "Chromecast",
                host: "192.168.1.\(30 + index)"
            )
        }
    }
}

struct MainScenario: Identifiable, Sendable, CustomStringConvertible {
    var description: String { id }

    var id: String
    var presentation: CastPresentation
    var showsSetup = false
    var dropTargeted = false
    var sourceKind: SourceKind = .screen
    var fileName: String?
    var windowID: UInt32?
    var usesSystemPicker = false
    var address = ""
    var size = Metrics.windowDefault

    @MainActor func makeSource() -> SourceModel {
        let source = SourceModel(kind: sourceKind)
        source.displayID = presentation.displays.first?.id
        source.fileURL = fileName.map { URL(fileURLWithPath: "/Users/demo/Movies/\($0)") }
        source.windowID = windowID
        source.usesSystemPicker = usesSystemPicker
        source.address = address
        return source
    }

    static func presentation(
        devices: [CastDeviceInfo] = Fixtures.four,
        phase: CastPhase = .idle,
        active: CastDeviceInfo? = nil,
        displays: [DisplayOption] = Fixtures.oneDisplay,
        windows: [WindowOption] = Fixtures.windows,
        discovery: DiscoveryPhase = .ready,
        screenRecording: PermissionState = .allowed,
        isMuted: Bool = false
    ) -> CastPresentation {
        CastPresentation(
            devices: devices, discovery: discovery, phase: phase, activeDeviceID: active?.id, volume: 0.6, isMuted: isMuted,
            displays: displays, windows: windows, screenRecording: screenRecording
        )
    }

    static var all: [MainScenario] {
        let living = Fixtures.living
        return [
            MainScenario(id: "setup-first-run", presentation: presentation(devices: [], discovery: .idle, screenRecording: .unknown), showsSetup: true),
            MainScenario(id: "setup-checking", presentation: presentation(devices: [], discovery: .searching, screenRecording: .unknown), showsSetup: true),
            MainScenario(id: "setup-partial", presentation: presentation(devices: [], discovery: .ready, screenRecording: .unknown), showsSetup: true),
            MainScenario(id: "setup-denied", presentation: presentation(devices: [], discovery: .localNetworkDenied, screenRecording: .denied), showsSetup: true),
            MainScenario(id: "searching", presentation: presentation(devices: [], discovery: .searching)),
            MainScenario(id: "empty", presentation: presentation(devices: [], discovery: .ready)),
            MainScenario(id: "local-network-off", presentation: presentation(devices: [], discovery: .localNetworkDenied)),
            MainScenario(id: "found", presentation: presentation()),
            MainScenario(id: "found-two-displays", presentation: presentation(displays: Fixtures.twoDisplays)),
            MainScenario(id: "found-screen-recording-off", presentation: presentation(screenRecording: .denied)),
            MainScenario(id: "source-screen-picker", presentation: presentation(), usesSystemPicker: true),
            MainScenario(id: "source-window-recording-off", presentation: presentation(screenRecording: .denied), sourceKind: .window),
            MainScenario(id: "source-window-gone", presentation: presentation(), sourceKind: .window, windowID: 999),
            MainScenario(id: "source-window-empty", presentation: presentation(), sourceKind: .window),
            MainScenario(id: "source-window-chosen", presentation: presentation(), sourceKind: .window, windowID: 11),
            MainScenario(id: "source-file-empty", presentation: presentation(), sourceKind: .file),
            MainScenario(id: "source-file-chosen", presentation: presentation(), sourceKind: .file, fileName: "Summer Trip 2026 Final Cut.mov"),
            MainScenario(id: "source-url-empty", presentation: presentation(), sourceKind: .url),
            MainScenario(id: "source-url-invalid", presentation: presentation(), sourceKind: .url, address: "example"),
            MainScenario(id: "source-url-valid", presentation: presentation(), sourceKind: .url, address: "https://example.com/video.mp4"),
            MainScenario(id: "connecting", presentation: presentation(phase: .connecting(deviceName: living.name), active: living)),
            MainScenario(id: "casting", presentation: presentation(phase: .casting(deviceName: living.name, paused: false, buffering: false), active: living)),
            MainScenario(id: "muted", presentation: presentation(phase: .casting(deviceName: living.name, paused: false, buffering: false), active: living, isMuted: true)),
            MainScenario(id: "buffering", presentation: presentation(phase: .casting(deviceName: living.name, paused: false, buffering: true), active: living)),
            MainScenario(id: "paused", presentation: presentation(phase: .casting(deviceName: living.name, paused: true, buffering: false), active: living)),
            MainScenario(id: "busy", presentation: presentation(phase: .failed(.busy, deviceName: living.name))),
            MainScenario(id: "offline", presentation: presentation(phase: .failed(.unreachable, deviceName: living.name))),
            MainScenario(id: "permission-denied", presentation: presentation(phase: .failed(.permissionDenied, deviceName: living.name), screenRecording: .denied)),
            MainScenario(id: "failed-secure", presentation: presentation(phase: .failed(.certificateChanged, deviceName: living.name))),
            MainScenario(id: "drop-target", presentation: presentation(), dropTargeted: true),
            MainScenario(id: "many-devices", presentation: presentation(devices: Fixtures.many(14))),
            MainScenario(id: "long-name", presentation: presentation(devices: [Fixtures.longName] + Fixtures.four)),
            MainScenario(id: "min-size-casting", presentation: presentation(phase: .casting(deviceName: living.name, paused: false, buffering: false), active: living), size: Metrics.windowMin),
            MainScenario(
                id: "min-size-casting-many",
                presentation: presentation(devices: Fixtures.many(14), phase: .casting(deviceName: "Room 11", paused: false, buffering: false), active: Fixtures.many(14)[10]),
                size: Metrics.windowMin
            ),
            MainScenario(id: "wide-casting", presentation: presentation(phase: .casting(deviceName: living.name, paused: false, buffering: false), active: living), size: CGSize(width: 900, height: 700)),
        ]
    }
}

struct MenuScenario: Identifiable, Sendable, CustomStringConvertible {
    var description: String { id }

    var id: String
    var presentation: CastPresentation

    static var all: [MenuScenario] {
        let living = Fixtures.living
        return [
            MenuScenario(id: "menu-idle", presentation: MainScenario.presentation()),
            MenuScenario(id: "menu-muted", presentation: MainScenario.presentation(phase: .casting(deviceName: living.name, paused: false, buffering: false), active: living, isMuted: true)),
            MenuScenario(id: "menu-casting", presentation: MainScenario.presentation(phase: .casting(deviceName: living.name, paused: false, buffering: false), active: living)),
            MenuScenario(id: "menu-connecting", presentation: MainScenario.presentation(phase: .connecting(deviceName: living.name), active: living)),
            MenuScenario(id: "menu-failed", presentation: MainScenario.presentation(phase: .failed(.busy, deviceName: living.name))),
            MenuScenario(id: "menu-searching", presentation: MainScenario.presentation(devices: [], discovery: .searching)),
            MenuScenario(id: "menu-empty", presentation: MainScenario.presentation(devices: [], discovery: .ready)),
            MenuScenario(id: "menu-setup", presentation: MainScenario.presentation(devices: [], discovery: .idle)),
            MenuScenario(id: "menu-untrusted", presentation: MainScenario.presentation(phase: .failed(.certificateChanged, deviceName: living.name))),
            MenuScenario(id: "menu-local-network-off", presentation: MainScenario.presentation(devices: [], discovery: .localNetworkDenied)),
        ]
    }
}

struct SettingsScenario: Identifiable, Sendable, CustomStringConvertible {
    var description: String { id }

    var id: String
    var pane: SettingsContent.Pane
    var state: SettingsState

    static var all: [SettingsScenario] {
        let base = SettingsState(trustedDeviceCount: 3)
        return [
            SettingsScenario(id: "settings-general", pane: .general, state: base),
            SettingsScenario(id: "settings-general-approval", pane: .general, state: SettingsState(launchAtLogin: true, launchNeedsApproval: true, trustedDeviceCount: 3)),
            SettingsScenario(id: "settings-casting", pane: .casting, state: base),
            SettingsScenario(id: "settings-casting-denied", pane: .casting, state: SettingsState(screenRecording: .denied, localNetwork: .denied, trustedDeviceCount: 3)),
            SettingsScenario(id: "settings-advanced", pane: .advanced, state: base),
            SettingsScenario(id: "settings-advanced-empty", pane: .advanced, state: SettingsState()),
            SettingsScenario(id: "settings-about", pane: .about, state: base),
        ]
    }
}
#endif
