/// Merges devices reported by several discovery sources. A device stays listed while any source still sees it.
struct DeviceRegistry: Equatable {
    private var byID: [String: CastDeviceInfo] = [:]
    private var instances: [String: String] = [:]

    /// A host on the network can announce any number of fake devices, so the list stops growing here.
    static let limit = 64

    var devices: [CastDeviceInfo] {
        byID.values.sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    /// `instance` must be unique per source, for example prefixed with the source name.
    mutating func found(_ device: CastDeviceInfo, instance: String) {
        guard byID[device.id] != nil || byID.count < Self.limit else { return }
        instances[instance] = device.id
        byID[device.id] = device
    }

    /// Returns true when the list changed.
    mutating func lost(instance: String) -> Bool {
        guard let id = instances.removeValue(forKey: instance) else { return false }
        guard !instances.values.contains(id) else { return false }
        byID[id] = nil
        return true
    }

    mutating func removeAll(source prefix: String) {
        for instance in instances.keys where instance.hasPrefix(prefix) { _ = lost(instance: instance) }
    }
}
