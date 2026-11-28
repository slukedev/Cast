import CastCore

public struct CastDeviceInfo: Identifiable, Hashable, Sendable, Codable {
    public let id: String
    public var name: String
    public var model: String
    public var host: String
    public var port: UInt16

    public init(id: String, name: String, model: String, host: String, port: UInt16 = 8009) {
        self.id = id
        self.name = name
        self.model = model
        self.host = host
        self.port = port
    }

    init(_ device: CastDevice) {
        self.init(id: device.id, name: device.name, model: device.model, host: device.host, port: device.port)
    }

    var ffi: CastDevice {
        CastDevice(id: id, name: name, model: model, host: host, port: port)
    }
}
