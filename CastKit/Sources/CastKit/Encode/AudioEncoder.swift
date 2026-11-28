import AVFAudio
import CoreMedia
@preconcurrency import CastCore

/// AAC-LC encoder for `ScreenCaptureKit` PCM audio. Calls must come from one serial queue.
public final class AudioEncoder: @unchecked Sendable {
    /// Capture gaps longer than this shift the audio timeline instead of accumulating drift.
    static let resyncThresholdUs: Int64 = 100_000

    public let sampleRate: Double
    public let channels: AVAudioChannelCount

    private var converter: AVAudioConverter?
    private var encodedFrames: Int64 = 0
    private var fedFrames: Int64 = 0
    private var startPtsUs: Int64?

    public init(sampleRate: Double = 48_000, channels: AVAudioChannelCount = 2) {
        self.sampleRate = sampleRate
        self.channels = channels
    }

    /// Converts one captured buffer. `baseUs` is the video timeline origin in microseconds.
    public func encode(_ sampleBuffer: CMSampleBuffer, baseUs: Int64) -> [EncodedSample] {
        guard let pcm = Self.pcmBuffer(from: sampleBuffer) else { return [] }
        let ptsUs = Int64((CMSampleBufferGetPresentationTimeStamp(sampleBuffer).seconds * 1_000_000).rounded())
        return encode(pcm: pcm, ptsUs: ptsUs - baseUs)
    }

    /// `ptsUs` is the capture time of the buffer's first frame on the shared timeline.
    func encode(pcm: AVAudioPCMBuffer, ptsUs: Int64) -> [EncodedSample] {
        let converter = self.converter ?? makeConverter(from: pcm.format)
        self.converter = converter
        guard let converter else { return [] }

        let start = Self.resyncedStart(
            current: startPtsUs, arrivalUs: ptsUs, fedFrames: fedFrames, sampleRate: sampleRate, threshold: Self.resyncThresholdUs
        )
        startPtsUs = start
        fedFrames += Int64(pcm.frameLength)

        var out: [EncodedSample] = []
        var supplied = false
        let frameUs = UInt32(1024.0 / sampleRate * 1_000_000)
        while true {
            let compressed = AVAudioCompressedBuffer(format: converter.outputFormat, packetCapacity: 8, maximumPacketSize: converter.maximumOutputPacketSize)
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
                let pts = start + encodedFrames * 1024 * 1_000_000 / Int64(sampleRate)
                out.append(EncodedSample(data: data, ptsUs: pts, durationUs: frameUs, isKeyframe: true))
                encodedFrames += 1
            }
            if status != .haveData { break }
        }
        return out
    }

    /// Start offset of the audio timeline. The first buffer sets it; later buffers move it only on a real gap.
    static func resyncedStart(current: Int64?, arrivalUs: Int64, fedFrames: Int64, sampleRate: Double, threshold: Int64) -> Int64 {
        guard let current else { return arrivalUs }
        let expected = current + Int64(Double(fedFrames) / sampleRate * 1_000_000)
        let drift = arrivalUs - expected
        return abs(drift) > threshold ? current + drift : current
    }

    private func makeConverter(from input: AVAudioFormat) -> AVAudioConverter? {
        var description = AudioStreamBasicDescription(
            mSampleRate: sampleRate, mFormatID: kAudioFormatMPEG4AAC, mFormatFlags: 0, mBytesPerPacket: 0,
            mFramesPerPacket: 1024, mBytesPerFrame: 0, mChannelsPerFrame: channels, mBitsPerChannel: 0, mReserved: 0
        )
        guard let output = AVAudioFormat(streamDescription: &description) else { return nil }
        let converter = AVAudioConverter(from: input, to: output)
        converter?.bitRate = 128_000
        return converter
    }

    static func pcmBuffer(from sampleBuffer: CMSampleBuffer) -> AVAudioPCMBuffer? {
        guard let description = CMSampleBufferGetFormatDescription(sampleBuffer) else { return nil }
        let format = AVAudioFormat(cmAudioFormatDescription: description)
        let frames = AVAudioFrameCount(CMSampleBufferGetNumSamples(sampleBuffer))
        guard frames > 0, let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: frames) else { return nil }
        buffer.frameLength = frames
        let status = CMSampleBufferCopyPCMDataIntoAudioBufferList(
            sampleBuffer, at: 0, frameCount: Int32(frames), into: buffer.mutableAudioBufferList
        )
        return status == noErr ? buffer : nil
    }
}
