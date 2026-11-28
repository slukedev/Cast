import Foundation

public struct CastSnapshot: Sendable, Codable, Equatable {
    public var devices: [CastDeviceInfo]
    public var phase: CastPhase
    public var volume: Double
    /// Whether the device is muted. Separate from `volume`, which keeps the level to return to.
    public var muted: Bool
    /// The process that wrote this snapshot. A reader that finds it gone must not show its state.
    public var pid: Int32

    public static let empty = CastSnapshot(devices: [], phase: .idle, volume: 1)

    public init(devices: [CastDeviceInfo], phase: CastPhase, volume: Double, muted: Bool = false, pid: Int32 = ProcessInfo.processInfo.processIdentifier) {
        self.devices = devices
        self.phase = phase
        self.volume = volume
        self.muted = muted
        self.pid = pid
    }

    public init(from decoder: any Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        devices = try container.decode([CastDeviceInfo].self, forKey: .devices)
        phase = try container.decode(CastPhase.self, forKey: .phase)
        volume = try container.decode(Double.self, forKey: .volume)
        muted = try container.decodeIfPresent(Bool.self, forKey: .muted) ?? false
        pid = try container.decode(Int32.self, forKey: .pid)
    }

    var writerIsGone: Bool { kill(pid, 0) != 0 && errno == ESRCH }
}

public enum CastCommand: Sendable, Codable, Equatable {
    case cast(deviceID: String)
    case stop
    case setVolume(Double)
    case castFile(URL, deviceID: String?)

    /// Commands arrive from other processes, so anything outside the expected shape is dropped.
    public var isValid: Bool {
        switch self {
        case .cast(let id): Self.validID(id)
        case .stop: true
        case .setVolume(let level): level.isFinite
        case .castFile(let url, let id):
            (url.isFileURL || ["http", "https"].contains(url.scheme?.lowercased() ?? "")) && (id.map(Self.validID) ?? true)
        }
    }

    private static func validID(_ id: String) -> Bool { !id.isEmpty && id.utf8.count <= 128 }
}

/// State shared between the app, the Control Center control, and the share extension.
/// The app writes snapshots; extensions only read them and send commands.
public struct CastSharedStore: Sendable {
    static let fallbackGroupID = "group.app.cast.shared"
    public static let groupID: String = Bundle.main.object(forInfoDictionaryKey: "CastAppGroupID") as? String ?? fallbackGroupID
    public static let controlKind = "app.cast.control"
    static let snapshotKey = "snapshot"
    static let commandKey = "command"
    static let darwinName = "app.cast.command"

    private let suiteName: String?

    public init(suiteName: String? = CastSharedStore.groupID) {
        self.suiteName = suiteName
    }

    private var defaults: UserDefaults { suiteName.flatMap(UserDefaults.init(suiteName:)) ?? .standard }

    public func snapshot() -> CastSnapshot {
        guard let data = defaults.data(forKey: Self.snapshotKey),
              let value = try? JSONDecoder().decode(CastSnapshot.self, from: data), !value.writerIsGone else { return .empty }
        return value
    }

    public func save(_ snapshot: CastSnapshot) {
        guard let data = try? JSONEncoder().encode(snapshot) else { return }
        defaults.set(data, forKey: Self.snapshotKey)
    }

    /// Queues a command and wakes the app. Commands are consumed once by `takeCommand()`.
    public func send(_ command: CastCommand) {
        guard let data = try? JSONEncoder().encode(command) else { return }
        defaults.set(data, forKey: Self.commandKey)
        CFNotificationCenterPostNotification(
            CFNotificationCenterGetDarwinNotifyCenter(),
            CFNotificationName(Self.darwinName as CFString), nil, nil, true
        )
    }

    public func takeCommand() -> CastCommand? {
        guard let data = defaults.data(forKey: Self.commandKey) else { return nil }
        defaults.removeObject(forKey: Self.commandKey)
        guard let command = try? JSONDecoder().decode(CastCommand.self, from: data), command.isValid else { return nil }
        return command
    }
}
