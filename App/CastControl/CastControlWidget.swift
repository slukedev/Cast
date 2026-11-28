import AppIntents
import CastKit
import SwiftUI
import WidgetKit

struct CastControlConfiguration: ControlConfigurationIntent {
    static let title: LocalizedStringResource = "Cast"

    @Parameter(title: "Device")
    var device: DeviceEntity?
}

struct CastToggleIntent: SetValueIntent {
    static let title: LocalizedStringResource = "Cast"

    @Parameter(title: "Device")
    var device: DeviceEntity?

    @Parameter(title: "Casting")
    var value: Bool

    init() {}
    init(device: DeviceEntity?) { self.device = device }

    @MainActor
    func perform() async throws -> some IntentResult {
        if value {
            guard let id = device?.id ?? AppGroup.store.snapshot().devices.first?.id else {
                ControlCenter.shared.reloadControls(ofKind: CastSharedStore.controlKind)
                return .result()
            }
            CastBridge.send(.cast(deviceID: id))
        } else {
            CastBridge.send(.stop)
        }
        return .result()
    }
}

struct CastControlValue {
    var device: DeviceEntity?
    var phase: CastPhase
    var muted = false

    var isOn: Bool { phase.isActive }

    var title: String { device?.name ?? phase.deviceName ?? "Cast" }

    var status: String {
        switch phase {
        case .idle: "Off"
        case .connecting: "Connecting"
        case .casting(let name, _, _): muted ? "Casting to \(name), muted" : "Casting to \(name)"
        case .failed: "Failed"
        }
    }

    var symbol: String {
        switch phase {
        case .casting: muted ? "speaker.slash.circle.fill" : "airplayvideo.circle.fill"
        case .failed: "exclamationmark.triangle"
        default: "airplayvideo"
        }
    }
}

struct CastControlProvider: AppIntentControlValueProvider {
    func previewValue(configuration: CastControlConfiguration) -> CastControlValue {
        CastControlValue(device: configuration.device, phase: .idle)
    }

    func currentValue(configuration: CastControlConfiguration) async throws -> CastControlValue {
        let snapshot = AppGroup.store.snapshot()
        return CastControlValue(device: configuration.device, phase: snapshot.phase, muted: snapshot.muted)
    }
}

struct CastControl: ControlWidget {
    var body: some ControlWidgetConfiguration {
        AppIntentControlConfiguration(kind: CastSharedStore.controlKind, provider: CastControlProvider()) { value in
            ControlWidgetToggle(
                value.title,
                isOn: value.isOn,
                action: CastToggleIntent(device: value.device)
            ) { _ in
                Label(value.status, systemImage: value.symbol)
                    .controlWidgetActionHint("Cast")
            }
        }
        .displayName("Cast")
        .description("Cast your screen to a device.")
        .promptsForUserConfiguration()
    }
}

@main
struct CastControlBundle: WidgetBundle {
    var body: some Widget {
        CastControl()
    }
}
