@testable import CastKit
import CoreMedia
import Foundation
import Testing
import os
@preconcurrency import CastCore

private final class ManualClock: Sendable {
    private let seconds = OSAllocatedUnfairLock(initialState: 100.0)
    var now: CMTime { CMTime(seconds: seconds.withLock { $0 }, preferredTimescale: 90_000) }
    func advance(_ delta: Double) { seconds.withLock { $0 += delta } }
}

private struct FeederHarness {
    let clock = ManualClock()
    let encoder = FakeEncoder()
    let queue = DispatchQueue(label: "test.feeder")
    let stalls = Recorder<Int>()
    let asleep = OSAllocatedUnfairLock(initialState: false)
    let pixels = makePixelBuffer()

    func makeFeeder(idleRepeat: Double = 0.25) -> FrameFeeder {
        let clock = self.clock
        let stalls = self.stalls
        let asleep = self.asleep
        return FrameFeeder(
            queue: queue, encoder: encoder, fps: 30, idleRepeat: idleRepeat,
            now: { clock.now }, isDisplayAsleep: { asleep.withLock { $0 } }, onStall: { stalls.add(1) }
        )
    }
}

struct FrameFeederTests {
    @Test func staticScreenKeepsTheStreamFedWithRepeats() {
        let h = FeederHarness()
        let feeder = h.makeFeeder()
        feeder.ingest(pixels: h.pixels, pts: h.clock.now)

        h.clock.advance(0.1)
        feeder.tick()
        #expect(feeder.snapshot.repeated == 0)

        h.clock.advance(0.2)
        feeder.tick()
        #expect(feeder.snapshot.repeated == 1)
        #expect(h.encoder.encodedPTS.count == 2)
        #expect(h.encoder.encodedPTS[1] > h.encoder.encodedPTS[0])
    }

    @Test func timestampsAlwaysIncrease() {
        let h = FeederHarness()
        let feeder = h.makeFeeder()
        let t = h.clock.now
        for offset in [0.0, 0.0, -0.05, 0.033, 0.033, 0.07] {
            feeder.ingest(pixels: h.pixels, pts: t + CMTime(seconds: offset, preferredTimescale: 90_000))
        }
        let pts = h.encoder.encodedPTS.map(\.seconds)
        #expect(pts.count == 6)
        #expect(zip(pts, pts.dropFirst()).allSatisfy { $0 < $1 })
    }

    @Test func saturatedEncoderDropsInsteadOfQueueing() {
        let h = FeederHarness()
        let feeder = h.makeFeeder()
        h.encoder.outcome = .droppedBackpressure
        for _ in 0..<10 { feeder.ingest(pixels: h.pixels, pts: h.clock.now) }
        #expect(feeder.snapshot.received == 10)
        #expect(feeder.snapshot.droppedBackpressure == 10)
        #expect(feeder.snapshot.encoded == 0)
    }

    @Test func silentCaptureIsReportedOnceThenBacksOff() {
        let h = FeederHarness()
        let feeder = h.makeFeeder()
        h.clock.advance(11)
        feeder.tick()
        feeder.tick()
        #expect(h.stalls.count == 1)

        feeder.didRestartCapture()
        h.queue.sync {}
        h.clock.advance(11)
        feeder.tick()
        #expect(h.stalls.count == 1)
        h.clock.advance(10)
        feeder.tick()
        #expect(h.stalls.count == 2)
    }

    @Test func aSleepingDisplayIsNotAStall() {
        let h = FeederHarness()
        let feeder = h.makeFeeder()
        h.asleep.withLock { $0 = true }
        h.clock.advance(120)
        feeder.tick()
        #expect(h.stalls.count == 0)
        h.asleep.withLock { $0 = false }
        feeder.tick()
        #expect(h.stalls.count == 1)
    }

    @Test func framesResetTheBackoff() {
        var policy = StallPolicy()
        policy.didRestart()
        policy.didRestart()
        #expect(policy.threshold == 40)
        policy.didRestart()
        policy.didRestart()
        #expect(policy.threshold == 60)
        policy.didRecover()
        #expect(policy.threshold == 10)
    }
}

struct DurationFixerTests {
    private func sample(_ pts: Int64) -> EncodedSample {
        EncodedSample(data: Data([1]), ptsUs: pts, durationUs: 33_333, isKeyframe: false)
    }

    @Test func durationBecomesTheGapToTheNextFrame() throws {
        var fixer = DurationFixer()
        let none = fixer.push(sample(0))
        #expect(none == nil)
        let firstOut = fixer.push(sample(250_000))
        let first = try #require(firstOut)
        #expect(first.ptsUs == 0 && first.durationUs == 250_000)
        let secondOut = fixer.push(sample(250_500))
        let second = try #require(secondOut)
        #expect(second.durationUs == 1_000)
    }

    @Test func longGapsAreClamped() throws {
        var fixer = DurationFixer()
        _ = fixer.push(sample(0))
        let out = fixer.push(sample(60_000_000))
        let first = try #require(out)
        #expect(first.durationUs == 1_000_000)
    }
}
