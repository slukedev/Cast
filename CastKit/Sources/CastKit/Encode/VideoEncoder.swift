import CoreMedia
import VideoToolbox
import os
@preconcurrency import CastCore

public struct EncodedVideo: @unchecked Sendable {
    public let sample: EncodedSample
    public let parameters: VideoParams?
}

public enum EncodeError: Error, Sendable {
    case sessionCreation(OSStatus)
    case encode(OSStatus)
}

enum EncodeOutcome: Equatable, Sendable {
    case submitted
    case droppedBackpressure
    case failed(OSStatus)
}

protocol VideoEncoding: AnyObject, Sendable {
    var onEncoded: (@Sendable (EncodedVideo) -> Void)? { get set }
    func encode(pixels: CVPixelBuffer, pts: CMTime, duration: CMTime) -> EncodeOutcome
    /// The next submitted frame becomes a keyframe.
    func requestKeyframe()
    func flush()
}

/// Hardware H.264 encoder emitting length-prefixed (AVCC) access units.
///
/// Real-time, High profile, no B frames, a keyframe every second so segments cut cleanly.
/// Low-latency rate control is not used: it forces an infinite GOP, which breaks segment cutting.
public final class VideoEncoder: VideoEncoding, @unchecked Sendable {
    private let handler = OSAllocatedUnfairLock<(@Sendable (EncodedVideo) -> Void)?>(initialState: nil)

    public var onEncoded: (@Sendable (EncodedVideo) -> Void)? {
        get { handler.withLock { $0 } }
        set { handler.withLock { $0 = newValue } }
    }

    static let maxInFlight = 3

    private struct State {
        var inFlight = 0
        var forceKeyframe = false
    }

    private let session: VTCompressionSession
    private let width: Int
    private let height: Int
    private let state = OSAllocatedUnfairLock(initialState: State())

    /// `lowLatency` is for Cast Streaming: Main profile (decodes everywhere), a tight data rate cap so the bitrate
    /// stays close to constant, still no B frames and no frame delay.
    public init(width: Int, height: Int, fps: Int = 30, bitrate: Int = 8_000_000, keyframeInterval: Double = 1.0, lowLatency: Bool = false) throws {
        var created: VTCompressionSession?
        let spec = [kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true] as CFDictionary
        let status = VTCompressionSessionCreate(
            allocator: nil, width: Int32(width), height: Int32(height), codecType: kCMVideoCodecType_H264,
            encoderSpecification: spec, imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &created
        )
        guard status == noErr, let created else { throw EncodeError.sessionCreation(status) }
        self.session = created
        self.width = width
        self.height = height
        let properties: [CFString: Any] = [
            kVTCompressionPropertyKey_RealTime: true,
            kVTCompressionPropertyKey_ProfileLevel: lowLatency ? kVTProfileLevel_H264_Main_AutoLevel : kVTProfileLevel_H264_High_AutoLevel,
            kVTCompressionPropertyKey_AllowFrameReordering: false,
            kVTCompressionPropertyKey_MaxKeyFrameInterval: max(1, Int((Double(fps) * keyframeInterval).rounded())),
            kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration: keyframeInterval,
            kVTCompressionPropertyKey_ExpectedFrameRate: fps,
            kVTCompressionPropertyKey_AverageBitRate: bitrate,
            kVTCompressionPropertyKey_DataRateLimits: [(lowLatency ? bitrate * 5 / 4 : bitrate * 3 / 2) / 8, 1.0] as [Any],
            kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality: true,
            kVTCompressionPropertyKey_MaxFrameDelayCount: 0,
            kVTCompressionPropertyKey_AllowOpenGOP: false,
        ]
        // Encoders differ in which keys they accept; an unsupported optional key must not fail the session.
        VTSessionSetProperties(created, propertyDictionary: properties as CFDictionary)
        VTCompressionSessionPrepareToEncodeFrames(created)
    }

    deinit { VTCompressionSessionInvalidate(session) }

    public func encode(_ sampleBuffer: CMSampleBuffer) throws {
        guard let pixels = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        let outcome = encode(
            pixels: pixels, pts: CMSampleBufferGetPresentationTimeStamp(sampleBuffer),
            duration: CMSampleBufferGetDuration(sampleBuffer)
        )
        if case .failed(let status) = outcome { throw EncodeError.encode(status) }
    }

    func encode(pixels: CVPixelBuffer, pts: CMTime, duration: CMTime) -> EncodeOutcome {
        let (admitted, force) = state.withLock { state -> (Bool, Bool) in
            guard state.inFlight < Self.maxInFlight else { return (false, false) }
            state.inFlight += 1
            let force = state.forceKeyframe
            state.forceKeyframe = false
            return (true, force)
        }
        guard admitted else { return .droppedBackpressure }

        let properties = force ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        let width = self.width
        let height = self.height
        let status = VTCompressionSessionEncodeFrame(
            session, imageBuffer: pixels, presentationTimeStamp: pts, duration: duration,
            frameProperties: properties, infoFlagsOut: nil
        ) { [weak self] status, flags, buffer in
            guard let self else { return }
            self.state.withLock { $0.inFlight -= 1 }
            guard status == noErr, let buffer, !flags.contains(.frameDropped) else {
                self.requestKeyframe()
                return
            }
            self.emit(buffer, width: width, height: height)
        }
        if status != noErr {
            state.withLock {
                $0.inFlight -= 1
                $0.forceKeyframe = true
            }
            return .failed(status)
        }
        return .submitted
    }

    func requestKeyframe() {
        state.withLock { $0.forceKeyframe = true }
    }

    public func flush() {
        VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
    }

    private func emit(_ buffer: CMSampleBuffer, width: Int, height: Int) {
        guard let block = CMSampleBufferGetDataBuffer(buffer) else { return }
        let length = CMBlockBufferGetDataLength(block)
        var data = Data(count: length)
        let copied = data.withUnsafeMutableBytes { raw in
            CMBlockBufferCopyDataBytes(block, atOffset: 0, dataLength: length, destination: raw.baseAddress!)
        }
        guard copied == kCMBlockBufferNoErr else { return }

        let notSync = (CMSampleBufferGetSampleAttachmentsArray(buffer, createIfNecessary: false) as? [[CFString: Any]])?
            .first?[kCMSampleAttachmentKey_NotSync] as? Bool ?? false
        let isKey = !notSync
        let pts = CMSampleBufferGetPresentationTimeStamp(buffer)
        let duration = CMSampleBufferGetDuration(buffer)
        let sample = EncodedSample(
            data: data,
            ptsUs: Int64((pts.seconds * 1_000_000).rounded()),
            durationUs: UInt32(max(0, (duration.seconds * 1_000_000).rounded())),
            isKeyframe: isKey
        )
        let params = isKey ? Self.parameters(from: buffer, width: width, height: height) : nil
        onEncoded?(EncodedVideo(sample: sample, parameters: params))
    }

    private static func parameters(from buffer: CMSampleBuffer, width: Int, height: Int) -> VideoParams? {
        guard let format = CMSampleBufferGetFormatDescription(buffer) else { return nil }
        func set(_ index: Int) -> Data? {
            var pointer: UnsafePointer<UInt8>?
            var size = 0
            guard CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                format, parameterSetIndex: index, parameterSetPointerOut: &pointer, parameterSetSizeOut: &size,
                parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil
            ) == noErr, let pointer else { return nil }
            return Data(bytes: pointer, count: size)
        }
        guard let sps = set(0), let pps = set(1) else { return nil }
        return VideoParams(width: UInt16(width), height: UInt16(height), sps: sps, pps: pps)
    }
}
