@testable import CastKit
import AVFAudio
import Foundation
import Testing

struct AudioEncoderTests {
    private func sine(frames: Int, startFrame: Int) throws -> AVAudioPCMBuffer {
        let format = try #require(AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 2, interleaved: false))
        let buffer = try #require(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)))
        buffer.frameLength = AVAudioFrameCount(frames)
        for channel in 0..<2 {
            let samples = try #require(buffer.floatChannelData?[channel])
            for index in 0..<frames { samples[index] = Float(sin(2 * .pi * 440 * Double(startFrame + index) / 48_000)) * 0.5 }
        }
        return buffer
    }

    @Test func encodesOneSecondIntoContiguousAACPackets() throws {
        let encoder = AudioEncoder()
        var packets: [EncodedSampleProbe] = []
        for step in 0..<10 {
            let buffer = try sine(frames: 4800, startFrame: step * 4800)
            for packet in encoder.encode(pcm: buffer, ptsUs: Int64(step) * 100_000) {
                packets.append(EncodedSampleProbe(pts: packet.ptsUs, duration: Int64(packet.durationUs), bytes: packet.data.count))
            }
        }
        #expect((44...47).contains(packets.count))
        #expect(packets.allSatisfy { $0.bytes > 0 && $0.duration == 21_333 })
        #expect(packets.first?.pts == 0)
        let steps = zip(packets, packets.dropFirst()).map { $1.pts - $0.pts }
        #expect(steps.allSatisfy { (21_332...21_334).contains($0) })
    }

    @Test func timelineKeepsItsOffsetWhileCaptureIsSteady() {
        let start = AudioEncoder.resyncedStart(current: 1_000, arrivalUs: 1_000 + 100_000 + 20_000, fedFrames: 4800, sampleRate: 48_000, threshold: 100_000)
        #expect(start == 1_000)
    }

    @Test func aCaptureGapShiftsTheTimelineInsteadOfDrifting() {
        let start = AudioEncoder.resyncedStart(current: 0, arrivalUs: 600_000, fedFrames: 4800, sampleRate: 48_000, threshold: 100_000)
        #expect(start == 500_000)
    }

    @Test func firstBufferDefinesTheOrigin() {
        #expect(AudioEncoder.resyncedStart(current: nil, arrivalUs: 123, fedFrames: 0, sampleRate: 48_000, threshold: 100_000) == 123)
    }
}

private struct EncodedSampleProbe {
    let pts: Int64
    let duration: Int64
    let bytes: Int
}
