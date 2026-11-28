import AppIntents
import CastKit

struct CastToDeviceIntent: AppIntent {
    static let title: LocalizedStringResource = "Cast to Device"
    static let description = IntentDescription("Casts your screen to a device.")

    @Parameter(title: "Device")
    var device: DeviceEntity

    static var parameterSummary: some ParameterSummary {
        Summary("Cast to \(\.$device)")
    }

    init() {}
    init(device: DeviceEntity) { self.device = device }

    @MainActor
    func perform() async throws -> some IntentResult {
        CastBridge.send(.cast(deviceID: device.id))
        return .result()
    }
}

struct StopCastIntent: AppIntent {
    static let title: LocalizedStringResource = "Stop Casting"
    static let description = IntentDescription("Stops the current cast.")

    @MainActor
    func perform() async throws -> some IntentResult {
        CastBridge.send(.stop)
        return .result()
    }
}

struct SetCastVolumeIntent: AppIntent {
    static let title: LocalizedStringResource = "Set Cast Volume"
    static let description = IntentDescription("Sets the volume of the device you are casting to.")

    @Parameter(title: "Volume", default: 50, inclusiveRange: (0, 100))
    var percent: Int

    static var parameterSummary: some ParameterSummary {
        Summary("Set cast volume to \(\.$percent)")
    }

    @MainActor
    func perform() async throws -> some IntentResult {
        CastBridge.send(.setVolume(Double(min(max(percent, 0), 100)) / 100))
        return .result()
    }
}
