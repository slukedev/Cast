import AVFAudio
import CoreMedia
import Foundation
@preconcurrency import CastCore

/// How a live cast reaches the device.
public enum LiveTransport: String, Sendable, CaseIterable, Codable {
    /// Cast Streaming, what Chrome uses for tab mirroring: a few hundred milliseconds of delay. The
    /// core falls back to HLS by itself when the device refuses it.
    case castStreaming
    /// HLS fragments on the Default Media Receiver: works everywhere, three to six seconds of delay.
    case hls

    /// The transport the app uses unless told otherwise: Cast Streaming, or HLS when the
    /// `castTransport` default (or the `CAST_TRANSPORT` environment variable) says `hls`.
    public static var preferred: LiveTransport {
        let override = ProcessInfo.processInfo.environment["CAST_TRANSPORT"]
            ?? UserDefaults.standard.string(forKey: "castTransport")
        return override.flatMap(LiveTransport.init(rawValue:)) ?? .castStreaming
    }
}

/// Encoder and receiver settings for the Cast Streaming transport.
public struct StreamingTuning: Sendable, Equatable {
    /// Seconds between forced keyframes. Keyframes also come on demand when the receiver asks.
    public var keyframeInterval: Double = 2
    /// Frame rate override for the capture and encoder, 30 or 60. `nil` keeps the pipeline's.
    public var fps: Int?
    /// Playout buffer the receiver starts with.
    public var targetDelayMs: UInt32 = 250
    /// Let the core raise and lower the playout delay with network conditions.
    public var adaptiveDelay = true

    public init() {}

    func options(fps: Int, bitrate: Int) -> StreamingOptions {
        StreamingOptions(
            fps: UInt32(max(1, min(fps, 120))), maxBitrate: UInt32(max(100_000, bitrate)),
            targetDelayMs: targetDelayMs, adaptiveDelay: adaptiveDelay
        )
    }
}

extension PipelineDependencies {
    /// What the app uses: the preferred transport, with the low latency encoder settings Cast Streaming wants.
    static func live(backend: any LiveBackend, transport: LiveTransport = .preferred) -> PipelineDependencies {
        var deps = PipelineDependencies(backend: backend)
        deps.transport = transport
        if transport == .castStreaming {
            deps.makeVideoEncoder = { try VideoEncoder(width: $0, height: $1, fps: $2, bitrate: $4, keyframeInterval: $3, lowLatency: true) }
        }
        return deps
    }
}

extension LiveBackend {
    /// Backends without Cast Streaming (test fakes) ignore the transport and use HLS.
    func prepareLiveStream(
        device: CastDeviceInfo, video: VideoParams, audio: AudioParams?, pin: Data?, profile: LatencyProfile,
        transport: LiveTransport, options: StreamingOptions, listener: StateListener
    ) throws -> any StreamSink {
        try prepareLiveCast(device: device, video: video, audio: audio, pin: pin, profile: profile, listener: listener)
    }
}

/// Encodes captured audio with the codec the stream wants right now: Opus for Cast Streaming, AAC for
/// HLS. Only the active encoder runs. The pipeline flips `codec` when the stream reports a fallback.
final class AudioRouter: @unchecked Sendable {
    let codec: LockedBox<StreamAudioCodec>
    private let aac: AudioEncoder
    private let opus: OpusEncoder

    init(transport: LiveTransport, aac: AudioEncoder = AudioEncoder(), opus: OpusEncoder = OpusEncoder()) {
        self.codec = LockedBox(transport == .castStreaming ? .opus : .aacLc)
        self.aac = aac
        self.opus = opus
    }

    /// Calls must come from one serial queue, like the encoders'.
    func encode(_ buffer: CMSampleBuffer, baseUs: Int64) -> (codec: StreamAudioCodec, packets: [EncodedSample]) {
        let active = codec.value
        switch active {
        case .opus: return (active, opus.encode(buffer, baseUs: baseUs))
        case .aacLc: return (active, aac.encode(buffer, baseUs: baseUs))
        }
    }
}
