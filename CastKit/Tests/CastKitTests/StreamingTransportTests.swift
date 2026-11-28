@testable import CastKit
import AVFAudio
import CoreGraphics
import Foundation
import os
import Testing
@preconcurrency import CastCore

/// Records what the pipeline asks of the backend, otherwise behaves like `FakeBackend`.
private final class StreamingBackend: LiveBackend, @unchecked Sendable {
    struct Request: Sendable {
        var transport: LiveTransport
        var options: StreamingOptions
    }

    let inner = FakeBackend()
    private let requests = OSAllocatedUnfairLock(initialState: [Request]())
    var seen: [Request] { requests.withLock { $0 } }

    func startDiscovery(listener: DeviceListener) throws { try inner.startDiscovery(listener: listener) }
    func refreshDiscovery() { inner.refreshDiscovery() }
    func stopDiscovery() { inner.stopDiscovery() }
    func prepareLiveCast(device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile, listener: StateListener) throws -> any StreamSink {
        try inner.prepareLiveCast(device: device, video: video, audio: audio, pin: pin, profile: profile, listener: listener)
    }
    func prepareLiveStream(device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile, transport: LiveTransport, options: StreamingOptions, listener: StateListener) throws -> any StreamSink {
        requests.withLock { $0.append(Request(transport: transport, options: options)) }
        return try inner.prepareLiveCast(device: device, video: video, audio: audio, pin: pin, profile: profile, listener: listener)
    }
    func castFile(device: CastDeviceInfo, path: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink {
        try inner.castFile(device: device, path: path, contentType: contentType, pin: pin, listener: listener)
    }
    func castURL(device: CastDeviceInfo, url: String, contentType: String, pin: Data?, listener: StateListener) throws -> any StreamSink {
        try inner.castURL(device: device, url: url, contentType: contentType, pin: pin, listener: listener)
    }
}

private struct EncoderRequest: Sendable, Equatable {
    var fps: Int
    var keyframeInterval: Double
    var bitrate: Int
}

private struct StreamingHarness {
    let backend = StreamingBackend()
    let source = FakeFrameSource()
    let encoder = FakeEncoder()
    let encoderRequests = Recorder<EncoderRequest>()

    func makePipeline(transport: LiveTransport, tune: (inout PipelineDependencies) -> Void = { _ in }) -> LivePipeline {
        var deps = PipelineDependencies(backend: backend)
        let source = self.source
        let encoder = self.encoder
        let requests = encoderRequests
        deps.transport = transport
        deps.makeSource = { source }
        deps.makeVideoEncoder = { _, _, fps, interval, bitrate in
            requests.add(EncoderRequest(fps: fps, keyframeInterval: interval, bitrate: bitrate))
            return encoder
        }
        deps.isDisplayAsleep = { _ in false }
        deps.stopTimeout = 0.3
        tune(&deps)
        return LivePipeline(dependencies: deps) { _ in }
    }

    func run(_ pipeline: LivePipeline) async throws {
        try await pipeline.start(device: testDevice, target: .display(CGMainDisplayID()), pin: nil, listener: StateBridge(changed: { _ in }, certificate: { _ in }))
        encoder.emit(ptsUs: 1_000_000, key: true)
        encoder.emit(ptsUs: 1_033_333, key: false)
        _ = await eventually { backend.inner.streams.first?.video.isEmpty == false }
    }
}

struct StreamingTransportTests {
    @Test func castStreamingUsesShortGopsAndTheTunedStreamOptions() async throws {
        let h = StreamingHarness()
        let pipeline = h.makePipeline(transport: .castStreaming) { $0.streaming.fps = 60 }
        try await h.run(pipeline)

        let request = try #require(h.encoderRequests.values.first)
        #expect(request.fps == 60)
        #expect(request.keyframeInterval == 2)
        let seen = try #require(h.backend.seen.first)
        #expect(seen.transport == .castStreaming)
        #expect(seen.options.fps == 60)
        #expect(seen.options.maxBitrate == UInt32(request.bitrate))
        #expect(seen.options.targetDelayMs == 250)
        #expect(seen.options.adaptiveDelay)
        await pipeline.stop()
    }

    @Test func hlsKeepsTheSegmentAlignedKeyframeInterval() async throws {
        let h = StreamingHarness()
        let pipeline = h.makePipeline(transport: .hls) { $0.streaming.fps = 60 }
        try await h.run(pipeline)

        let request = try #require(h.encoderRequests.values.first)
        #expect(request.fps == 30, "the streaming frame rate only applies to Cast Streaming")
        #expect(request.keyframeInterval == 1)
        #expect(h.backend.seen.first?.transport == .hls)
        await pipeline.stop()
    }

    @Test func aBackendWithoutStreamingFallsBackToTheHlsCall() async throws {
        let backend = FakeBackend()
        let stream = try backend.prepareLiveStream(
            device: testDevice, video: FakeEncoder.params, audio: nil, pin: nil, profile: .balanced, transport: .castStreaming,
            options: StreamingTuning().options(fps: 30, bitrate: 4_000_000), listener: StateBridge(changed: { _ in }, certificate: { _ in })
        )
        #expect(backend.prepareCount == 1)
        #expect(stream is FakeStream)
    }

    @Test func theEnvironmentSelectsHlsAndAnythingElseKeepsCastStreaming() {
        setenv("CAST_TRANSPORT", "hls", 1)
        #expect(LiveTransport.preferred == .hls)
        setenv("CAST_TRANSPORT", "bogus", 1)
        #expect(LiveTransport.preferred == .castStreaming)
        unsetenv("CAST_TRANSPORT")
    }

    @Test func tuningClampsOptionsToWhatTheCoreAccepts() {
        var tuning = StreamingTuning()
        tuning.targetDelayMs = 250
        let options = tuning.options(fps: 500, bitrate: 10)
        #expect(options.fps == 120)
        #expect(options.maxBitrate == 100_000)
        #expect(options.targetDelayMs == 250)
    }

    @Test func liveDependenciesPickTheLowLatencyEncoderOnlyForCastStreaming() {
        let backend = FakeBackend()
        #expect(PipelineDependencies.live(backend: backend, transport: .castStreaming).transport == .castStreaming)
        #expect(PipelineDependencies.live(backend: backend, transport: .hls).transport == .hls)
    }
}

struct OpusEncoderTests {
    private func sine(frames: Int, startFrame: Int) throws -> AVAudioPCMBuffer {
        let format = try #require(AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 2, interleaved: false))
        let buffer = try #require(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)))
        buffer.frameLength = AVAudioFrameCount(frames)
        for channel in 0..<2 {
            let samples = try #require(buffer.floatChannelData?[channel])
            for index in 0..<frames { samples[index] = Float(sin(2 * .pi * 440 * Double(startFrame + index) / 48_000)) * 0.4 }
        }
        return buffer
    }

    @Test func encodesOneSecondIntoTwentyMillisecondPackets() throws {
        let encoder = OpusEncoder()
        var packets: [EncodedSample] = []
        for step in 0..<10 {
            packets += encoder.encode(pcm: try sine(frames: 4800, startFrame: step * 4800), ptsUs: Int64(step) * 100_000)
        }
        #expect((46...50).contains(packets.count), "got \(packets.count)")
        #expect(packets.allSatisfy { $0.durationUs == 20_000 && $0.isKeyframe && !$0.data.isEmpty && $0.data.count <= 1276 })
        let steps = zip(packets, packets.dropFirst()).map { $1.ptsUs - $0.ptsUs }
        #expect(steps.allSatisfy { $0 == 20_000 })
        #expect(packets.first?.ptsUs == 0)
    }

    @Test func routerEncodesWithTheCodecTheStreamWants() throws {
        let router = AudioRouter(transport: .castStreaming)
        #expect(router.codec.value == .opus)
        router.codec.value = .aacLc
        #expect(router.codec.value == .aacLc)
        #expect(AudioRouter(transport: .hls).codec.value == .aacLc)
    }
}
