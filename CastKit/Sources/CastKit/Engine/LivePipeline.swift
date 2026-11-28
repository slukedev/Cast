import CoreGraphics
import CoreMedia
import os
@preconcurrency import CastCore

enum PipelineSample: @unchecked Sendable {
    case video(EncodedVideo)
    case audio([EncodedSample], StreamAudioCodec)
}

/// Shared time origin: the first video frame defines zero for both tracks.
final class Timeline: Sendable {
    private let origin = OSAllocatedUnfairLock<Int64?>(initialState: nil)

    var current: Int64? { origin.withLock { $0 } }

    func rebase(_ ptsUs: Int64) -> Int64 {
        origin.withLock { value in
            if value == nil { value = ptsUs }
            return ptsUs - (value ?? ptsUs)
        }
    }
}

final class LockedBox<Value: Sendable>: @unchecked Sendable {
    private let lock: OSAllocatedUnfairLock<Value>
    init(_ value: Value) { lock = OSAllocatedUnfairLock(initialState: value) }
    var value: Value {
        get { lock.withLock { $0 } }
        set { lock.withLock { $0 = newValue } }
    }
}

public struct PipelineStats: Sendable, Equatable {
    public var framesReceived = 0
    public var framesEncoded = 0
    public var framesRepeated = 0
    public var framesDroppedByEncoder = 0
    public var samplesDroppedByCore: Int = 0
    public var captureRestarts = 0
    public var keyframeRequests = 0
}

struct PipelineDependencies: Sendable {
    var backend: any LiveBackend
    var makeSource: @Sendable () -> any FrameSource = { ScreenCaptureSource() }
    var makeVideoEncoder: @Sendable (_ width: Int, _ height: Int, _ fps: Int, _ keyframeInterval: Double, _ bitrate: Int) throws -> any VideoEncoding = {
        try VideoEncoder(width: $0, height: $1, fps: $2, bitrate: $4, keyframeInterval: $3)
    }
    var latency = LatencyProfile.balanced
    var makeAudioEncoder: @Sendable () -> AudioEncoder = { AudioEncoder() }
    var transport = LiveTransport.hls
    var streaming = StreamingTuning()
    var isDisplayAsleep: @Sendable (CaptureTarget) -> Bool = { target in
        if case .display(let id) = target { CGDisplayIsAsleep(id) != 0 } else { false }
    }
    var fps = 30
    var startupTimeout: TimeInterval = 10
    var restartDelays: [Double] = [0.5, 1, 2]
    var displayDebounce: TimeInterval = 1
    var stopTimeout: TimeInterval = 3
    var stall = StallPolicy()
    var idleRepeat: TimeInterval = 0.25
}

/// Capture, encode, and hand samples to the Rust core.
///
/// Threads: the capture queue ingests frames and drives the encoder through `FrameFeeder`; the encoder
/// callback and audio queue only yield into one bounded ordered stream; this actor owns the Rust stream,
/// restarts and everything else mutable. Nothing here runs on the main actor.
actor LivePipeline {
    enum RestartReason: Sendable, Equatable { case stalled, streamStopped, displayChanged, displayWake }

    enum Event: Sendable, Equatable {
        case captureRestarted(RestartReason)
        case captureFailed(CaptureError)
        case streamFailed(CastFailure)
    }

    private let deps: PipelineDependencies
    private let onEvent: @Sendable (Event) -> Void

    private var source: (any FrameSource)?
    private var encoder: (any VideoEncoding)?
    private var feeder: FrameFeeder?
    private var stream: (any StreamSink)?
    private var consumer: Task<Void, Never>?
    private var startupWatchdog: Task<Void, Never>?
    private var statsLogger: Task<Void, Never>?
    private var debounce: Task<Void, Never>?
    private var continuation: AsyncStream<PipelineSample>.Continuation?

    private var target: CaptureTarget = .display(CGMainDisplayID())
    private var outputSize: (width: Int, height: Int)?
    private var quality = CastQuality.Profile.full
    private var stopped = false
    private var restarting = false
    private var awaitingKeyframe = false
    private var streamFailed = false
    private var durations = DurationFixer()
    private var audioRouter: AudioRouter?
    private var fps: Int { deps.transport == .castStreaming ? (deps.streaming.fps ?? deps.fps) : deps.fps }
    private var restarts = 0
    private var coreDrops = 0
    private var keyframeRequests = 0
    private let gap = LockedBox(false)

    init(dependencies: PipelineDependencies, onEvent: @escaping @Sendable (Event) -> Void) {
        self.deps = dependencies
        self.onEvent = onEvent
    }

    var currentStream: (any StreamSink)? { stream }

    func statistics() -> PipelineStats {
        let feed = feeder?.snapshot ?? FeederStats()
        return PipelineStats(
            framesReceived: feed.received, framesEncoded: feed.encoded, framesRepeated: feed.repeated,
            framesDroppedByEncoder: feed.droppedBackpressure, samplesDroppedByCore: coreDrops,
            captureRestarts: restarts, keyframeRequests: keyframeRequests
        )
    }

    func start(device: CastDeviceInfo, target: CaptureTarget, quality: CastQuality = .automatic, pin: Data?, listener: StateBridge) async throws {
        guard source == nil, !stopped else { return }
        self.target = target
        self.quality = quality.profile(forModel: device.model)
        let (samples, continuation) = AsyncStream.makeStream(of: PipelineSample.self, bufferingPolicy: .bufferingNewest(64))
        self.continuation = continuation
        let timeline = Timeline()
        let feederBox = LockedBox<FrameFeeder?>(nil)
        let encoderBox = LockedBox<(any VideoEncoding)?>(nil)
        let audioRouter = AudioRouter(transport: deps.transport, aac: deps.makeAudioEncoder())
        self.audioRouter = audioRouter
        let gap = self.gap

        let source = deps.makeSource()
        source.onActivity = { feederBox.value?.noteActivity() }
        source.onVideo = { buffer in feederBox.value?.ingest(buffer) }
        source.onAudio = { buffer in
            guard let base = timeline.current else { return }
            let (codec, packets) = audioRouter.encode(buffer, baseUs: base)
            if !packets.isEmpty { continuation.yield(.audio(packets, codec)) }
        }
        source.onStopped = { [weak self] error in
            Task { await self?.captureStopped(error) }
        }
        self.source = source

        CastLog.pipeline.info("capture starting target=\(CastLog.describe(target), privacy: .public)")
        do {
            let size = try await source.start(target: target, outputSize: nil, maxSize: (self.quality.maxWidth, self.quality.maxHeight), fps: fps, captureAudio: true)
            if stopped {
                await source.stop()
                await teardown()
                throw CancellationError()
            }
            outputSize = size
            CastLog.pipeline.info("capture started \(size.width, privacy: .public)x\(size.height, privacy: .public)")
            let keyframeInterval = deps.transport == .castStreaming ? deps.streaming.keyframeInterval : Double(recommendedKeyframeIntervalMs(profile: deps.latency)) / 1000
            let encoder = try deps.makeVideoEncoder(size.width, size.height, fps, keyframeInterval, self.quality.bitrate)
            encoder.onEncoded = { encoded in
                var sample = encoded.sample
                sample.ptsUs = timeline.rebase(sample.ptsUs)
                if case .dropped = continuation.yield(.video(EncodedVideo(sample: sample, parameters: encoded.parameters))) {
                    gap.value = true
                    encoderBox.value?.requestKeyframe()
                }
            }
            encoderBox.value = encoder
            self.encoder = encoder

            let isAsleep = deps.isDisplayAsleep
            let feeder = FrameFeeder(
                queue: source.videoQueue, encoder: encoder, fps: fps, idleRepeat: deps.idleRepeat, policy: deps.stall,
                isDisplayAsleep: { isAsleep(target) },
                onStall: { [weak self] in Task { await self?.restartCapture(reason: .stalled) } }
            )
            feederBox.value = feeder
            self.feeder = feeder
            feeder.start()
        } catch {
            CastLog.pipeline.error("capture or encoder start failed: \(String(describing: error), privacy: .public)")
            await teardown()
            throw error
        }

        consumer = Task { [weak self] in
            for await sample in samples {
                guard let self else { return }
                await self.consume(sample, device: device, pin: pin, listener: listener)
            }
        }
        statsLogger = Task { [weak self] in
            var previous = PipelineStats()
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(5))
                guard !Task.isCancelled, let stats = await self?.statistics() else { return }
                CastLog.pipeline.info("""
                    5s: received \(stats.framesReceived - previous.framesReceived, privacy: .public) \
                    encoded \(stats.framesEncoded - previous.framesEncoded, privacy: .public) \
                    repeated \(stats.framesRepeated - previous.framesRepeated, privacy: .public) \
                    encoderDrops \(stats.framesDroppedByEncoder - previous.framesDroppedByEncoder, privacy: .public) \
                    coreDrops \(stats.samplesDroppedByCore - previous.samplesDroppedByCore, privacy: .public) \
                    keyframeRequests \(stats.keyframeRequests - previous.keyframeRequests, privacy: .public) \
                    restarts \(stats.captureRestarts - previous.captureRestarts, privacy: .public)
                    """)
                previous = stats
            }
        }
        startupWatchdog = Task { [weak self, timeout = deps.startupTimeout] in
            try? await Task.sleep(for: .seconds(timeout))
            guard !Task.isCancelled else { return }
            await self?.startupTimedOut()
        }
    }

    func networkChanged() {
        stream?.notifyNetworkChanged()
    }

    func requestKeyframe() {
        keyframeRequests += 1
        encoder?.requestKeyframe()
    }

    /// The display layout changed. Restarts after the layout settles.
    func displayConfigurationChanged() {
        scheduleRestart(reason: .displayChanged)
    }

    func displayDidWake() {
        scheduleRestart(reason: .displayWake)
    }

    private func scheduleRestart(reason: RestartReason) {
        guard !stopped, source != nil else { return }
        debounce?.cancel()
        debounce = Task { [weak self, delay = deps.displayDebounce] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            await self?.restartCapture(reason: reason)
        }
    }

    func restartCapture(reason: RestartReason) async {
        guard !stopped, !restarting, let source, let size = outputSize else { return }
        restarting = true
        defer { restarting = false }
        await source.stop()

        var failure = CaptureError.systemStopped
        for delay in [0] + deps.restartDelays {
            if delay > 0 { try? await Task.sleep(for: .seconds(delay)) }
            if stopped || Task.isCancelled { return }
            do {
                _ = try await source.start(target: target, outputSize: size, maxSize: (quality.maxWidth, quality.maxHeight), fps: fps, captureAudio: true)
                if stopped {
                    await source.stop()
                    return
                }
                restarts += 1
                feeder?.didRestartCapture()
                requestKeyframe()
                onEvent(.captureRestarted(reason))
                return
            } catch {
                failure = CaptureError.classify(error)
                if failure == .displayNotFound, let fallback = target.fallback {
                    target = fallback
                } else if !failure.isRecoverable {
                    break
                }
            }
        }
        if !stopped {
            CastLog.pipeline.error("capture restart gave up: \(String(describing: failure), privacy: .public)")
            onEvent(.captureFailed(failure))
        }
    }

    private func captureStopped(_ error: Error?) async {
        guard !stopped else { return }
        let classified = error.map(CaptureError.classify) ?? .systemStopped
        if classified.isRecoverable {
            await restartCapture(reason: .streamStopped)
        } else {
            onEvent(.captureFailed(classified))
        }
    }

    private func startupTimedOut() {
        guard !stopped, stream == nil, !streamFailed else { return }
        CastLog.pipeline.error("no encoded frames within the startup timeout")
        onEvent(.captureFailed(.noFrames))
    }

    private func consume(_ sample: PipelineSample, device: CastDeviceInfo, pin: Data?, listener: StateBridge) {
        guard !stopped, !streamFailed else { return }
        switch sample {
        case .video(let encoded):
            if gap.value {
                gap.value = false
                awaitingKeyframe = true
                durations.reset()
            }
            if awaitingKeyframe {
                guard encoded.sample.isKeyframe else { return }
                awaitingKeyframe = false
            }
            if stream == nil {
                guard let params = encoded.parameters else { return }
                do {
                    stream = try deps.backend.prepareLiveStream(
                        device: device, video: params, audio: AudioParams(sampleRate: 48_000, channels: 2),
                        pin: pin, profile: deps.latency, transport: deps.transport,
                        options: deps.streaming.options(fps: fps, bitrate: quality.bitrate), listener: listener
                    )
                    startupWatchdog?.cancel()
                    CastLog.pipeline.info("core stream prepared")
                } catch {
                    CastLog.pipeline.error("prepareLiveCast failed: \(String(describing: error), privacy: .public)")
                    streamFailed = true
                    onEvent(.streamFailed(CastFailure(thrown: error)))
                    return
                }
            }
            guard let ready = durations.push(encoded.sample), let stream else { return }
            if (try? stream.pushVideo(sample: ready)) != true { coreDrops += 1 }
            if stream.takeKeyframeRequest() { requestKeyframe() }
            audioRouter?.codec.value = stream.audioCodec()
        case .audio(let packets, let codec):
            guard let stream else { return }
            for packet in packets where (try? stream.pushAudioTagged(codec: codec, sample: packet)) != true && codec == stream.audioCodec() { coreDrops += 1 }
        }
    }

    func stop() async {
        guard !stopped else { return }
        stopped = true
        await teardown()
        if let stream {
            self.stream = nil
            let timeout = deps.stopTimeout
            let sink = stream
            await boundedAwait(timeout) { await sink.stop() }
        }
    }

    private func teardown() async {
        stopped = true
        debounce?.cancel()
        startupWatchdog?.cancel()
        statsLogger?.cancel()
        statsLogger = nil
        consumer?.cancel()
        debounce = nil
        startupWatchdog = nil
        consumer = nil
        let source = self.source
        source?.onVideo = nil
        source?.onAudio = nil
        source?.onActivity = nil
        source?.onStopped = nil
        feeder?.stop()
        await source?.stop()
        encoder?.flush()
        encoder?.onEncoded = nil
        continuation?.finish()
        continuation = nil
        feeder = nil
        encoder = nil
        self.source = nil
    }
}
