import CoreMedia
import Dispatch
import os

struct FeederStats: Sendable, Equatable {
    var received = 0
    var encoded = 0
    var repeated = 0
    var droppedBackpressure = 0
    var failed = 0
}

/// Decides when a quiet capture stream counts as stalled. The threshold doubles after every restart
/// (up to a cap) so a static screen cannot cause a restart loop, and resets once frames flow again.
struct StallPolicy: Sendable, Equatable {
    var baseThreshold: TimeInterval = 10
    var maxThreshold: TimeInterval = 60
    private(set) var restarts = 0

    var threshold: TimeInterval { min(maxThreshold, baseThreshold * pow(2, Double(restarts))) }

    func isStalled(quietFor quiet: TimeInterval, displayAsleep: Bool) -> Bool {
        !displayAsleep && quiet >= threshold
    }

    mutating func didRestart() { restarts += 1 }
    mutating func didRecover() { restarts = 0 }
}

func hostTimeNow() -> CMTime { CMClockGetTime(CMClockGetHostTimeClock()) }

/// Feeds the encoder from one serial queue, the same queue the capture source delivers frames on.
/// - Keeps timestamps strictly increasing.
/// - Repeats the last frame when the screen is static so the HLS stream never starves.
/// - Drops frames when the encoder is saturated instead of queueing them.
/// - Reports a stall when the capture stream goes silent.
final class FrameFeeder: @unchecked Sendable {
    private let queue: DispatchQueue
    private let encoder: any VideoEncoding
    private let frameDuration: CMTime
    private let idleRepeat: TimeInterval
    private let now: @Sendable () -> CMTime
    private let isDisplayAsleep: @Sendable () -> Bool
    private let onStall: @Sendable () -> Void

    // Confined to `queue` except where noted.
    private var lastPixels: CVPixelBuffer?
    private var lastPTS: CMTime = .invalid
    private var lastRepeatCheck: CMTime = .invalid
    private var policy: StallPolicy
    private var stallReported = false
    private var timer: DispatchSourceTimer?

    deinit { timer?.cancel() }

    private let stats = OSAllocatedUnfairLock(initialState: FeederStats())
    private let activity: OSAllocatedUnfairLock<CMTime>

    init(
        queue: DispatchQueue,
        encoder: any VideoEncoding,
        fps: Int,
        idleRepeat: TimeInterval = 0.25,
        policy: StallPolicy = StallPolicy(),
        now: @escaping @Sendable () -> CMTime = hostTimeNow,
        isDisplayAsleep: @escaping @Sendable () -> Bool = { false },
        onStall: @escaping @Sendable () -> Void
    ) {
        self.queue = queue
        self.encoder = encoder
        self.frameDuration = CMTime(value: 1, timescale: CMTimeScale(fps))
        self.idleRepeat = idleRepeat
        self.policy = policy
        self.now = now
        self.isDisplayAsleep = isDisplayAsleep
        self.onStall = onStall
        self.activity = OSAllocatedUnfairLock(initialState: now())
    }

    var snapshot: FeederStats { stats.withLock { $0 } }

    func start() {
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now() + 0.1, repeating: .milliseconds(100), leeway: .milliseconds(20))
        timer.setEventHandler { [weak self] in self?.tick() }
        self.timer = timer
        timer.resume()
    }

    func stop() {
        timer?.cancel()
        timer = nil
        queue.sync {
            lastPixels = nil
        }
    }

    /// Any sign of life from the capture stream, including idle frames. Callable from any thread.
    func noteActivity() {
        let current = now()
        activity.withLock { $0 = current }
    }

    /// Call after a capture restart so the stall clock starts over.
    func didRestartCapture() {
        noteActivity()
        queue.async { [self] in
            policy.didRestart()
            stallReported = false
        }
    }

    func ingest(_ buffer: CMSampleBuffer) {
        guard let pixels = CMSampleBufferGetImageBuffer(buffer) else { return }
        ingest(pixels: pixels, pts: CMSampleBufferGetPresentationTimeStamp(buffer))
    }

    func ingest(pixels: CVPixelBuffer, pts: CMTime) {
        noteActivity()
        policy.didRecover()
        stallReported = false
        stats.withLock { $0.received += 1 }
        lastPixels = pixels
        submit(pixels, pts: pts, isRepeat: false)
    }

    /// Runs on the timer. Also callable directly with a controlled clock in tests.
    func tick() {
        let current = now()
        if let pixels = lastPixels, lastPTS.isValid, (current - lastPTS).seconds >= idleRepeat {
            submit(pixels, pts: current, isRepeat: true)
        }
        let quiet = (current - activity.withLock { $0 }).seconds
        if !stallReported, policy.isStalled(quietFor: quiet, displayAsleep: isDisplayAsleep()) {
            stallReported = true
            onStall()
        }
    }

    private func submit(_ pixels: CVPixelBuffer, pts requested: CMTime, isRepeat: Bool) {
        var pts = requested
        if lastPTS.isValid {
            let minimum = lastPTS + CMTime(value: 1, timescale: 1000)
            if pts < minimum { pts = minimum }
        }
        switch encoder.encode(pixels: pixels, pts: pts, duration: frameDuration) {
        case .submitted:
            lastPTS = pts
            stats.withLock {
                $0.encoded += 1
                if isRepeat { $0.repeated += 1 }
            }
        case .droppedBackpressure:
            stats.withLock { $0.droppedBackpressure += 1 }
        case .failed:
            stats.withLock { $0.failed += 1 }
        }
    }
}
