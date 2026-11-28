@testable import CastKit
import CoreGraphics
import Foundation
import Testing
@preconcurrency import CastCore

private struct Harness {
    let backend = FakeBackend()
    let source = FakeFrameSource()
    let encoder = FakeEncoder()
    let events = Recorder<LivePipeline.Event>()

    func makePipeline(_ configure: (inout PipelineDependencies) -> Void = { _ in }) -> LivePipeline {
        var deps = PipelineDependencies(backend: backend)
        let source = self.source
        let encoder = self.encoder
        deps.makeSource = { source }
        deps.makeVideoEncoder = { _, _, _, _, _ in encoder }
        deps.isDisplayAsleep = { _ in false }
        deps.startupTimeout = 5
        deps.restartDelays = [0.01, 0.01]
        deps.displayDebounce = 0.02
        deps.stopTimeout = 0.3
        configure(&deps)
        let events = self.events
        return LivePipeline(dependencies: deps) { events.add($0) }
    }

    func start(_ pipeline: LivePipeline, target: CaptureTarget = .display(CGMainDisplayID())) async throws {
        try await pipeline.start(
            device: testDevice, target: target, pin: nil, listener: StateBridge(changed: { _ in }, certificate: { _ in })
        )
    }

    func feedKeyframeThenDelta() async {
        encoder.emit(ptsUs: 1_000_000, key: true)
        encoder.emit(ptsUs: 1_033_333, key: false)
        _ = await eventually { backend.streams.first?.video.isEmpty == false }
    }
}

struct LivePipelineTests {
    @Test func firstKeyframePreparesTheStreamWithItsParameters() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        await h.feedKeyframeThenDelta()

        #expect(h.backend.prepareCount == 1)
        #expect(h.backend.preparedVideo.first == FakeEncoder.params)
        let first = try #require(h.backend.streams.first?.video.first)
        #expect(first.isKeyframe)
        #expect(first.ptsUs == 0)
        #expect(first.durationUs == 33_333)
        await pipeline.stop()
    }

    @Test func deltaFramesBeforeAnyKeyframeAreIgnored() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        h.encoder.emit(ptsUs: 10, key: false)
        h.encoder.emit(ptsUs: 20, key: false)
        try await Task.sleep(for: .milliseconds(50))
        #expect(h.backend.prepareCount == 0)
        await pipeline.stop()
    }

    @Test func theCoresKeyframeRequestForcesAnEncoderKeyframe() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        await h.feedKeyframeThenDelta()
        let stream = try #require(h.backend.streams.first)
        let before = h.encoder.keyframeRequests

        stream.acceptVideo = false
        h.encoder.emit(ptsUs: 1_066_666, key: false)
        h.encoder.emit(ptsUs: 1_100_000, key: false)
        #expect(await eventually { h.encoder.keyframeRequests > before })
        stream.acceptVideo = true

        let pushed = stream.video.count
        h.encoder.emit(ptsUs: 1_200_000, key: true)
        h.encoder.emit(ptsUs: 1_233_333, key: false)
        #expect(await eventually { stream.video.count > pushed })
        #expect(stream.video.last?.isKeyframe == true)
        #expect(await pipeline.statistics().samplesDroppedByCore >= 1)
        await pipeline.stop()
    }

    @Test func liveCastsUseTheBalancedProfileByDefault() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        await h.feedKeyframeThenDelta()
        #expect(h.backend.profiles == [.balanced])
        await pipeline.stop()
    }

    @Test func networkChangesAreForwardedToTheStream() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        await h.feedKeyframeThenDelta()
        await pipeline.networkChanged()
        #expect(h.backend.streams.first?.networkNotifications == 1)
        await pipeline.stop()
    }

    @Test func aPinTheCoreRejectsIsReportedAsAChangedCertificate() async throws {
        let h = Harness()
        h.backend.failCast = .BadPin
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        h.encoder.emit(ptsUs: 0, key: true)
        #expect(await eventually { h.events.values.contains(.streamFailed(.certificateChanged)) })
        await pipeline.stop()
    }

    @Test func recoverableStreamStopRestartsCaptureOnTheSameSize() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline, target: .display(CGMainDisplayID()))
        let before = h.encoder.keyframeRequests

        h.source.simulateStop(scError(.systemStoppedStream))
        #expect(await eventually { h.events.values.contains(.captureRestarted(.streamStopped)) })
        #expect(h.source.startCount == 2)
        let size = try #require(h.source.requestedSizes.last ?? nil)
        #expect(size.width == 1920 && size.height == 1080)
        #expect(h.encoder.keyframeRequests > before)
        #expect(await pipeline.statistics().captureRestarts == 1)
        await pipeline.stop()
    }

    @Test func revokedPermissionFailsWithoutRetrying() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        h.source.simulateStop(CaptureError.permissionDenied)
        #expect(await eventually { h.events.values.contains(.captureFailed(.permissionDenied)) })
        #expect(h.source.startCount == 1)
        await pipeline.stop()
    }

    @Test func userStopFromSystemUIIsReportedAsUserStop() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        h.source.simulateStop(CaptureError.stoppedByUser)
        #expect(await eventually { h.events.values.contains(.captureFailed(.stoppedByUser)) })
        await pipeline.stop()
    }

    @Test func vanishedDisplayFallsBackToTheMainDisplay() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        let gone: CGDirectDisplayID = 0xDEAD
        try await h.start(pipeline, target: .display(gone))
        h.source.failNextStarts([CaptureError.displayNotFound])
        h.source.simulateStop(scError(.systemStoppedStream))
        #expect(await eventually { h.events.values.contains(.captureRestarted(.streamStopped)) })
        #expect(h.source.targets.last == .display(CGMainDisplayID()))
        await pipeline.stop()
    }

    @Test func gaveUpAfterRepeatedRestartFailures() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        h.source.failNextStarts(Array(repeating: CaptureError.systemStopped, count: 5))
        h.source.simulateStop(CaptureError.systemStopped)
        #expect(await eventually { h.events.values.contains(.captureFailed(.systemStopped)) })
        #expect(h.source.startCount == 4)
        await pipeline.stop()
    }

    @Test func noEncodedFramesWithinTheTimeoutIsAFailure() async throws {
        let h = Harness()
        let pipeline = h.makePipeline { $0.startupTimeout = 0.05 }
        try await h.start(pipeline)
        #expect(await eventually { h.events.values.contains(.captureFailed(.noFrames)) })
        await pipeline.stop()
    }

    @Test func coreRefusingTheStreamIsReported() async throws {
        let h = Harness()
        h.backend.failPrepare = true
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        h.encoder.emit(ptsUs: 0, key: true)
        #expect(await eventually { h.events.values.contains(.streamFailed(.unknown)) })
        await pipeline.stop()
    }

    @Test func failedCaptureStartTearsDownAndThrows() async throws {
        let h = Harness()
        h.source.failNextStarts([CaptureError.permissionDenied])
        let pipeline = h.makePipeline()
        await #expect(throws: CaptureError.permissionDenied) { try await h.start(pipeline) }
        #expect(h.source.stopCount >= 1)
    }

    @Test func stopTellsTheDeviceAndReleasesCapture() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        await h.feedKeyframeThenDelta()
        let stream = try #require(h.backend.streams.first)
        await pipeline.stop()

        #expect(stream.stops == 1)
        #expect(h.source.stopCount >= 1)
        #expect(h.source.onVideo == nil && h.source.onAudio == nil && h.source.onStopped == nil)
        #expect(h.encoder.onEncoded == nil)
        await pipeline.stop()
        #expect(stream.stops == 1)
    }

    @Test func stopDoesNotWaitForeverOnADeadNetwork() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        await h.feedKeyframeThenDelta()
        h.backend.streams.first?.stopDelay = 30
        let started = ContinuousClock.now
        await pipeline.stop()
        #expect(ContinuousClock.now - started < .seconds(2))
    }

    @Test func displayLayoutChangesRestartOnceAfterTheyShouldHaveSettled() async throws {
        let h = Harness()
        let pipeline = h.makePipeline()
        try await h.start(pipeline)
        await pipeline.displayConfigurationChanged()
        await pipeline.displayConfigurationChanged()
        await pipeline.displayConfigurationChanged()
        #expect(await eventually { h.events.values.contains(.captureRestarted(.displayChanged)) })
        try await Task.sleep(for: .milliseconds(100))
        #expect(h.source.startCount == 2)
        await pipeline.stop()
    }

    @Test func nothingKeepsThePipelineAliveAfterStop() async throws {
        weak var weakPipeline: LivePipeline?
        weak var weakSource: FakeFrameSource?
        weak var weakEncoder: FakeEncoder?
        do {
            let h = Harness()
            let pipeline = h.makePipeline()
            weakPipeline = pipeline
            weakSource = h.source
            weakEncoder = h.encoder
            try await h.start(pipeline)
            await h.feedKeyframeThenDelta()
            await pipeline.stop()
        }
        #expect(await eventually { weakPipeline == nil && weakSource == nil && weakEncoder == nil })
    }
}
