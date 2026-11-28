import Foundation
@preconcurrency import CastCore

/// A running stream in the Rust core. `CastStream` conforms as is; tests use fakes.
protocol StreamSink: CastStreamProtocol {}
extension CastStream: StreamSink {}

/// The boundary to the Rust engine. Everything the Swift side needs from `CastEngine`, so the
/// pipeline and controller can be tested without a network.
protocol LiveBackend: Sendable {
    func startDiscovery(listener: DeviceListener) throws
    func refreshDiscovery()
    func stopDiscovery()
    func prepareLiveCast(device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile, listener: StateListener) throws -> any StreamSink
    /// Like `prepareLiveCast` with a choice of transport. Backends that only know HLS get a default (see `StreamingTransport.swift`).
    func prepareLiveStream(device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile, transport: LiveTransport, options: StreamingOptions, listener: StateListener) throws -> any StreamSink
    func castFile(device: CastDeviceInfo, path: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink
    func castURL(device: CastDeviceInfo, url: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink
}

struct RustBackend: LiveBackend {
    let engine = CastEngine()

    func startDiscovery(listener: DeviceListener) throws { try engine.startDiscovery(listener: listener) }
    func refreshDiscovery() { engine.refreshDiscovery() }
    func stopDiscovery() { engine.stopDiscovery() }

    func prepareLiveCast(device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile, listener: StateListener) throws -> any StreamSink {
        try engine.prepareLiveCastTuned(device: device.ffi, video: video, audio: audio, pin: pin, profile: profile, listener: listener)
    }

    func prepareLiveStream(device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile, transport: LiveTransport, options: StreamingOptions, listener: StateListener) throws -> any StreamSink {
        try engine.prepareLiveCastWithTransport(
            device: device.ffi, video: video, audio: audio, pin: pin, transport: transport == .castStreaming ? .castStreaming : .hls,
            options: options, profile: profile, listener: listener
        )
    }

    func castURL(device: CastDeviceInfo, url: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink {
        try engine.castUrl(device: device.ffi, url: url, contentType: contentType, pin: pin, listener: listener)
    }

    func castFile(device: CastDeviceInfo, path: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink {
        try engine.castFile(device: device.ffi, path: path, contentType: contentType, pin: pin, listener: listener)
    }
}

/// Resumes once, whichever of several racing paths gets there first.
final class OneShot: @unchecked Sendable {
    private let lock = NSLock()
    private var continuation: CheckedContinuation<Void, Never>?
    private var fired = false

    func install(_ continuation: CheckedContinuation<Void, Never>) {
        lock.lock()
        if fired {
            lock.unlock()
            continuation.resume()
        } else {
            self.continuation = continuation
            lock.unlock()
        }
    }

    func fire() {
        lock.lock()
        fired = true
        let continuation = self.continuation
        self.continuation = nil
        lock.unlock()
        continuation?.resume()
    }
}

/// Awaits `operation` for at most `seconds`. The operation keeps running if it overruns; the caller just stops waiting.
/// Used for network calls that must not hold up sleep, quit or a new cast.
func boundedAwait(_ seconds: Double, _ operation: @escaping @Sendable () async -> Void) async {
    let shot = OneShot()
    Task {
        await operation()
        shot.fire()
    }
    Task {
        try? await Task.sleep(for: .seconds(seconds))
        shot.fire()
    }
    await withCheckedContinuation { shot.install($0) }
}
