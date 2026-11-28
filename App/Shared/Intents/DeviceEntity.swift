import AppIntents
import CastKit
import CoreSpotlight

struct DeviceEntity: AppEntity, IndexedEntity {
    static let typeDisplayRepresentation: TypeDisplayRepresentation = "Cast Device"
    static let defaultQuery = DeviceQuery()

    let id: String
    let name: String
    let model: String

    init(id: String, name: String, model: String = "") {
        self.id = id
        self.name = name
        self.model = model
    }

    init(_ device: CastDeviceInfo) {
        self.init(id: device.id, name: device.name, model: device.model)
    }

    var displayRepresentation: DisplayRepresentation {
        DisplayRepresentation(
            title: "\(name)",
            subtitle: model.isEmpty ? nil : "\(model)",
            image: .init(systemName: "tv")
        )
    }

    var attributeSet: CSSearchableItemAttributeSet {
        let attributes = CSSearchableItemAttributeSet(contentType: .content)
        attributes.displayName = name
        attributes.contentDescription = model.isEmpty ? "Cast device" : "\(model), Cast device"
        attributes.keywords = ["cast", "chromecast", "tv", name]
        return attributes
    }
}

enum KnownDevices {
    private static let key = "knownDevices"

    static func remember(_ devices: [CastDeviceInfo]) {
        guard !devices.isEmpty else { return }
        var known = load()
        for device in devices { known[device.id] = DeviceEntity(device).stored }
        if let data = try? JSONEncoder().encode(known) {
            UserDefaults(suiteName: AppGroup.id)?.set(data, forKey: key)
        }
    }

    static func load() -> [String: StoredDevice] {
        guard let data = UserDefaults(suiteName: AppGroup.id)?.data(forKey: key),
              let value = try? JSONDecoder().decode([String: StoredDevice].self, from: data) else { return [:] }
        return value
    }
}

struct StoredDevice: Codable {
    var name: String
    var model: String
}

extension DeviceEntity {
    fileprivate var stored: StoredDevice { StoredDevice(name: name, model: model) }
}

struct DeviceQuery: EntityQuery {
    func entities(for identifiers: [String]) async throws -> [DeviceEntity] {
        let live = AppGroup.store.snapshot().devices
        let known = KnownDevices.load()
        return identifiers.compactMap { id in
            if let device = live.first(where: { $0.id == id }) { return DeviceEntity(device) }
            return known[id].map { DeviceEntity(id: id, name: $0.name, model: $0.model) }
        }
    }

    func suggestedEntities() async throws -> [DeviceEntity] {
        AppGroup.store.snapshot().devices.map(DeviceEntity.init)
    }
}
