import CastKit
import Foundation

struct CastActions {
    var cast: (CastDeviceInfo) -> Void = { _ in }
    var castDroppedFile: (URL, CastDeviceInfo) -> Void = { _, _ in }
    var trustAgain: (CastDeviceInfo) -> Void = { _ in }
    var stop: () -> Void = {}
    var setVolume: (Double) -> Void = { _ in }
    var setMuted: (Bool) -> Void = { _ in }
    var setPaused: (Bool) -> Void = { _ in }
    var refresh: () -> Void = {}
    var requestScreenRecording: () -> Void = {}
    var startDiscovery: () -> Void = {}
}
