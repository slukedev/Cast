import AVFAudio
import CoreMedia
@preconcurrency import CastCore

/// Opus encoder for `ScreenCaptureKit` PCM audio: 48 kHz, 20 ms packets, one sample per packet.
/// Calls must come from one serial queue.
public final class OpusEncoder: @unchecked Sendable {
    /// Samples per channel in one Opus packet (20 ms at 48 kHz).
    static let framesPerPacket: Int64 = 960
    static let sampleRate: Double = 48_000

    public let channels: AVAudioChannelCount
    public let bitrate: Int

    private var converter: AVAudioConverter?
    private var encodedPackets: Int64 = 0
    private var fedFrames: Int64 = 0
    private var startPtsUs: Int64?

    public init(channels: AVAudioChannelCount = 2, bitrate: Int = 128_000) {
        self.channels = channels
        self.bitrate = bitrate
    }

    /// Converts one captured buffer. `baseUs` is the video timeline origin in microseconds.
    public func encode(_ sampleBuffer: CMSampleBuffer, baseUs: Int64) -> [EncodedSample] {
        guard let pcm = AudioEncoder.pcmBuffer(from: sampleBuffer) else { return [] }
        let ptsUs = Int64((CMSampleBufferGetPresentationTimeStamp(sampleBuffer).seconds * 1_000_000).rounded())
        return encode(pcm: pcm, ptsUs: ptsUs - baseUs)
    }

    /// `ptsUs` is the capture time of the buffer's first frame on the shared timeline.
    func encode(pcm: AVAudioPCMBuffer, ptsUs: Int64) -> [EncodedSample] {
        let converter = self.converter ?? makeConverter(from: pcm.format)
        self.converter = converter
        guard let converter else { return [] }

        let start = AudioEncoder.resyncedStart(
            current: startPtsUs, arrivalUs: ptsUs, fedFrames: fedFrames, sampleRate: Self.sampleRate,
            threshold: AudioEncoder.resyncThresholdUs
        )
        startPtsUs = start
        fedFrames += Int64(pcm.frameLength)

        var out: [EncodedSample] = []
        var supplied = false
        let packetUs = UInt32(Double(Self.framesPerPacket) / Self.sampleRate * 1_000_000)
        while true {
            let compressed = AVAudioCompressedBuffer(
                format: converter.outputFormat, packetCapacity: 8, maximumPacketSize: converter.maximumOutputPacketSize
            )
            var error: NSError?
            let status = converter.convert(to: compressed, error: &error) { _, inputStatus in
                if supplied {
                    inputStatus.pointee = .noDataNow
                    return nil
                }
                supplied = true
                inputStatus.pointee = .haveData
                return pcm
            }
            if status == .error {
                self.converter = nil
                break
            }
            guard compressed.packetCount > 0, let descriptions = compressed.packetDescriptions else { break }
            for index in 0..<Int(compressed.packetCount) {
                let description = descriptions[index]
                let data = Data(bytes: compressed.data.advanced(by: Int(description.mStartOffset)), count: Int(description.mDataByteSize))
                let pts = start + encodedPackets * Self.framesPerPacket * 1_000_000 / Int64(Self.sampleRate)
                out.append(EncodedSample(data: data, ptsUs: pts, durationUs: packetUs, isKeyframe: true))
                encodedPackets += 1
            }
            if status != .haveData { break }
        }
        return out
    }

    private func makeConverter(from input: AVAudioFormat) -> AVAudioConverter? {
        var description = AudioStreamBasicDescription(
            mSampleRate: Self.sampleRate, mFormatID: kAudioFormatOpus, mFormatFlags: 0, mBytesPerPacket: 0,
            mFramesPerPacket: UInt32(Self.framesPerPacket), mBytesPerFrame: 0, mChannelsPerFrame: channels,
            mBitsPerChannel: 0, mReserved: 0
        )
        guard let output = AVAudioFormat(streamDescription: &description) else { return nil }
        let converter = AVAudioConverter(from: input, to: output)
        converter?.bitRate = bitrate
        return converter
    }
}
