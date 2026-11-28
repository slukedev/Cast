@testable import CastKit
import CoreMedia
import CoreVideo
import Foundation
import os
@preconcurrency import ScreenCaptureKit
@preconcurrency import CastCore

/// Polls until `condition` holds. Tests use it where a background actor or task has to catch up.
nonisolated(nonsending) func eventually(timeout: Double = 3, _ condition: () -> Bool) async -> Bool {
    let deadline = ContinuousClock.now + .seconds(timeout)
    while ContinuousClock.now < deadline {
        if condition() { return true }
        try? await Task.sleep(for: .milliseconds(5))
    }
    return condition()
}

final class Recorder<Value: Sendable>: Sendable {
    private let lock = OSAllocatedUnfairLock(initialState: [Value]())
    func add(_ value: Value) { lock.withLock { $0.append(value) } }
    var values: [Value] { lock.withLock { $0 } }
    var count: Int { lock.withLock { $0.count } }
}

/// Parks callers of `wait()` until `open()`, so a test decides when an awaited step finishes.
final class Latch: Sendable {
    private struct State {
        var isOpen = false
        var waiters: [CheckedContinuation<Void, Never>] = []
    }
    private let state = OSAllocatedUnfairLock(initialState: State())

    func wait() async {
        await withCheckedContinuation { continuation in
            let resumeNow = state.withLock { state in
                if !state.isOpen { state.waiters.append(continuation) }
                return state.isOpen
            }
            if resumeNow { continuation.resume() }
        }
    }

    func open() {
        let waiters = state.withLock { state in
            state.isOpen = true
            defer { state.waiters = [] }
            return state.waiters
        }
        for waiter in waiters { waiter.resume() }
    }
}

final class FakeStream: StreamSink, @unchecked Sendable {
    private struct State {
        var video: [EncodedSample] = []
        var audio: [EncodedSample] = []
        var stops = 0
        var volumes: [Float] = []
        var mutes: [Bool] = []
        var acceptVideo = true
        var awaitingKey = false
        var keyframeRequest = false
        var networkNotifications = 0
        var taggedCodecs: [StreamAudioCodec] = []
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    var stopDelay: Double = 0

    var video: [EncodedSample] { state.withLock { $0.video } }
    var audio: [EncodedSample] { state.withLock { $0.audio } }
    var stops: Int { state.withLock { $0.stops } }
    var volumes: [Float] { state.withLock { $0.volumes } }
    var mutes: [Bool] { state.withLock { $0.mutes } }
    var networkNotifications: Int { state.withLock { $0.networkNotifications } }
    var acceptVideo: Bool {
        get { state.withLock { $0.acceptVideo } }
        set { state.withLock { $0.acceptVideo = newValue } }
    }

    func droppedSamples() -> UInt64 { 0 }
    func notifyNetworkChanged() { state.withLock { $0.networkNotifications += 1 } }
    func takeKeyframeRequest() -> Bool {
        state.withLock { state in
            defer { state.keyframeRequest = false }
            return state.keyframeRequest
        }
    }
    func pause() {}
    func play() {}
    func pushAudio(sample: EncodedSample) throws -> Bool {
        state.withLock { $0.audio.append(sample) }
        return true
    }
    var codec = StreamAudioCodec.aacLc
    var activeTransport = Transport.hls
    var taggedAudio: [StreamAudioCodec] { state.withLock { $0.taggedCodecs } }
    func audioCodec() -> StreamAudioCodec { codec }
    func transport() -> Transport { activeTransport }
    func streamingStats() -> StreamingStats? { nil }
    func pushAudioTagged(codec: StreamAudioCodec, sample: EncodedSample) throws -> Bool {
        guard codec == self.codec else { return false }
        state.withLock {
            $0.audio.append(sample)
            $0.taggedCodecs.append(codec)
        }
        return true
    }
    func pushVideo(sample: EncodedSample) throws -> Bool {
        state.withLock { state in
            guard state.acceptVideo else {
                state.awaitingKey = true
                state.keyframeRequest = true
                return false
            }
            if state.awaitingKey {
                guard sample.isKeyframe else { return false }
                state.awaitingKey = false
            }
            state.video.append(sample)
            return true
        }
    }
    func setMuted(muted: Bool) { state.withLock { $0.mutes.append(muted) } }
    func setVolume(level: Float) { state.withLock { $0.volumes.append(level) } }
    func stop() async {
        state.withLock { $0.stops += 1 }
        if stopDelay > 0 { try? await Task.sleep(for: .seconds(stopDelay)) }
    }
}

struct PrepareFailure: Error {}

final class FakeBackend: LiveBackend, @unchecked Sendable {
    private struct State {
        var streams: [FakeStream] = []
        var prepared: [(device: CastDeviceInfo, video: VideoParams)] = []
        var failPrepare = false
        var failDiscovery = false
        var listener: DeviceListener?
        var refreshes = 0
        var discoveryStops = 0
        var files: [String] = []
        var urls: [String] = []
        var profiles: [LatencyProfile] = []
        var failCast: CastError?
        var listeners: [StateListener] = []
    }
    private let state = OSAllocatedUnfairLock(initialState: State())

    var streams: [FakeStream] { state.withLock { $0.streams } }
    var prepareCount: Int { state.withLock { $0.prepared.count } }
    var preparedVideo: [VideoParams] { state.withLock { $0.prepared.map(\.video) } }
    var refreshes: Int { state.withLock { $0.refreshes } }
    var listener: DeviceListener? { state.withLock { $0.listener } }
    var files: [String] { state.withLock { $0.files } }
    var urls: [String] { state.withLock { $0.urls } }
    var profiles: [LatencyProfile] { state.withLock { $0.profiles } }
    var listeners: [StateListener] { state.withLock { $0.listeners } }
    var failCast: CastError? {
        get { state.withLock { $0.failCast } }
        set { state.withLock { $0.failCast = newValue } }
    }
    var failPrepare: Bool {
        get { state.withLock { $0.failPrepare } }
        set { state.withLock { $0.failPrepare = newValue } }
    }
    var failDiscovery: Bool {
        get { state.withLock { $0.failDiscovery } }
        set { state.withLock { $0.failDiscovery = newValue } }
    }

    func startDiscovery(listener: DeviceListener) throws {
        try state.withLock { state in
            if state.failDiscovery { throw PrepareFailure() }
            state.listener = listener
        }
    }
    func refreshDiscovery() { state.withLock { $0.refreshes += 1 } }
    func stopDiscovery() { state.withLock { $0.discoveryStops += 1 } }

    func prepareLiveCast(device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile, listener: StateListener) throws -> any StreamSink {
        try state.withLock { state in
            if let error = state.failCast { throw error }
            if state.failPrepare { throw PrepareFailure() }
            state.profiles.append(profile)
            state.listeners.append(listener)
            let stream = FakeStream()
            state.streams.append(stream)
            state.prepared.append((device, video))
            return stream
        }
    }

    func castFile(device: CastDeviceInfo, path: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink {
        try state.withLock { state in
            if let error = state.failCast { throw error }
            let stream = FakeStream()
            state.streams.append(stream)
            state.files.append(path)
            state.listeners.append(listener)
            return stream
        }
    }

    func castURL(device: CastDeviceInfo, url: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink {
        try state.withLock { state in
            if let error = state.failCast { throw error }
            let stream = FakeStream()
            state.streams.append(stream)
            state.urls.append(url)
            state.listeners.append(listener)
            return stream
        }
    }
}

final class FakeEncoder: VideoEncoding, @unchecked Sendable {
    private struct State {
        var outcome = EncodeOutcome.submitted
        var encoded: [CMTime] = []
        var keyframeRequests = 0
        var flushes = 0
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    var onEncoded: (@Sendable (EncodedVideo) -> Void)?

    var outcome: EncodeOutcome {
        get { state.withLock { $0.outcome } }
        set { state.withLock { $0.outcome = newValue } }
    }
    var encodedPTS: [CMTime] { state.withLock { $0.encoded } }
    var keyframeRequests: Int { state.withLock { $0.keyframeRequests } }
    var flushes: Int { state.withLock { $0.flushes } }

    func encode(pixels: CVPixelBuffer, pts: CMTime, duration: CMTime) -> EncodeOutcome {
        state.withLock { state in
            if state.outcome == .submitted { state.encoded.append(pts) }
            return state.outcome
        }
    }
    func requestKeyframe() { state.withLock { $0.keyframeRequests += 1 } }
    func flush() { state.withLock { $0.flushes += 1 } }

    static let params = VideoParams(width: 1920, height: 1080, sps: Data([0x67, 1, 2]), pps: Data([0x68, 3]))

    func emit(ptsUs: Int64, key: Bool) {
        let sample = EncodedSample(data: Data([0, 0, 0, 1, key ? 0x65 : 0x41]), ptsUs: ptsUs, durationUs: 33_333, isKeyframe: key)
        onEncoded?(EncodedVideo(sample: sample, parameters: key ? Self.params : nil))
    }
}

final class FakeFrameSource: FrameSource, @unchecked Sendable {
    private struct State {
        var starts: [(target: CaptureTarget, size: (width: Int, height: Int)?, max: (width: Int, height: Int))] = []
        var stops = 0
        var startErrors: [Error] = []
        var size = (width: 1920, height: 1080)
        var startDelay: Double = 0
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    let videoQueue = DispatchQueue(label: "test.capture")
    var onVideo: (@Sendable (CMSampleBuffer) -> Void)?
    var onAudio: (@Sendable (CMSampleBuffer) -> Void)?
    var onActivity: (@Sendable () -> Void)?
    var onStopped: (@Sendable (Error?) -> Void)?

    var startCount: Int { state.withLock { $0.starts.count } }
    var targets: [CaptureTarget] { state.withLock { $0.starts.map(\.target) } }
    var requestedSizes: [(width: Int, height: Int)?] { state.withLock { $0.starts.map(\.size) } }
    var maxSizes: [(width: Int, height: Int)] { state.withLock { $0.starts.map(\.max) } }
    var stopCount: Int { state.withLock { $0.stops } }
    func failNextStarts(_ errors: [Error]) { state.withLock { $0.startErrors = errors } }
    var startDelay: Double {
        get { state.withLock { $0.startDelay } }
        set { state.withLock { $0.startDelay = newValue } }
    }

    func start(target: CaptureTarget, outputSize: (width: Int, height: Int)?, maxSize: (width: Int, height: Int), fps: Int, captureAudio: Bool) async throws -> (width: Int, height: Int) {
        let delay = startDelay
        if delay > 0 { try? await Task.sleep(for: .seconds(delay)) }
        return try state.withLock { state in
            state.starts.append((target, outputSize, maxSize))
            if !state.startErrors.isEmpty { throw state.startErrors.removeFirst() }
            return outputSize ?? state.size
        }
    }

    func stop() async { state.withLock { $0.stops += 1 } }

    func simulateStop(_ error: Error?) { onStopped?(error) }
}

final class FakeSystemEvents: SystemEventSource, @unchecked Sendable {
    private let continuation = OSAllocatedUnfairLock<AsyncStream<SystemEvent>.Continuation?>(initialState: nil)
    func events() -> AsyncStream<SystemEvent> {
        AsyncStream { c in continuation.withLock { $0 = c } }
    }
    func send(_ event: SystemEvent) { continuation.withLock { _ = $0?.yield(event) } }
}

final class FakeNetwork: NetworkMonitoring, @unchecked Sendable {
    private let continuation = OSAllocatedUnfairLock<AsyncStream<NetworkStatus>.Continuation?>(initialState: nil)
    func updates() -> AsyncStream<NetworkStatus> {
        AsyncStream { c in continuation.withLock { $0 = c } }
    }
    func send(_ status: NetworkStatus) { continuation.withLock { _ = $0?.yield(status) } }
}

final class FakeDiscovery: DiscoveryProvider, @unchecked Sendable {
    let name = "fake"
    private struct State {
        var found: (@Sendable (CastDeviceInfo, String) -> Void)?
        var lost: (@Sendable (String) -> Void)?
        var health: (@Sendable (DiscoveryHealth) -> Void)?
        var starts = 0
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    var starts: Int { state.withLock { $0.starts } }

    func start(found: @escaping @Sendable (CastDeviceInfo, String) -> Void, lost: @escaping @Sendable (String) -> Void, health: @escaping @Sendable (DiscoveryHealth) -> Void) throws {
        state.withLock { state in
            state.found = found
            state.lost = lost
            state.health = health
            state.starts += 1
        }
    }
    func refresh() {}
    func stop() {}
    func emitFound(_ device: CastDeviceInfo, instance: String) { state.withLock { $0.found }?(device, instance) }
    func emitHealth(_ health: DiscoveryHealth) { state.withLock { $0.health }?(health) }
}

func makePixelBuffer(width: Int = 64, height: Int = 64, format: OSType = kCVPixelFormatType_32BGRA) -> CVPixelBuffer {
    var buffer: CVPixelBuffer?
    let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary
    CVPixelBufferCreate(nil, width, height, format, attributes, &buffer)
    return buffer!
}

let testDevice = CastDeviceInfo(id: "tv", name: "Living Room", model: "Chromecast", host: "192.168.1.20")

func scError(_ code: SCStreamError.Code) -> NSError {
    NSError(domain: SCStreamError.errorDomain, code: code.rawValue)
}

final class FakeSleepAssertion: SleepAssertion, @unchecked Sendable {
    private struct State {
        var holds: [Bool] = []
        var releases = 0
        var held = false
    }
    private let state = OSAllocatedUnfairLock(initialState: State())
    var holds: [Bool] { state.withLock { $0.holds } }
    var releases: Int { state.withLock { $0.releases } }
    var isHeld: Bool { state.withLock { $0.held } }

    func hold(reason: String, includingDisplay: Bool) {
        state.withLock {
            $0.holds.append(includingDisplay)
            $0.held = true
        }
    }

    func release() {
        state.withLock {
            $0.releases += 1
            $0.held = false
        }
    }
}

final class FakeSleepGate: SleepGate, @unchecked Sendable {
    private let installed = OSAllocatedUnfairLock<(@Sendable () async -> Void)?>(initialState: nil)
    func install(_ beforeSleep: @escaping @Sendable () async -> Void) { installed.withLock { $0 = beforeSleep } }
    func sleep() async { await installed.withLock { $0 }?() }
    var isInstalled: Bool { installed.withLock { $0 != nil } }
}
