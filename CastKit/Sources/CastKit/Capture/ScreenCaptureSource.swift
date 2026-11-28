import CoreGraphics
import CoreMedia
import os
@preconcurrency import ScreenCaptureKit

/// What the pipeline needs from a capture backend. The real one wraps `SCStream`.
protocol FrameSource: AnyObject, Sendable {
    /// Serial queue the video handler runs on. The frame feeder shares it so encode calls never race.
    var videoQueue: DispatchQueue { get }
    var onVideo: (@Sendable (CMSampleBuffer) -> Void)? { get set }
    var onAudio: (@Sendable (CMSampleBuffer) -> Void)? { get set }
    /// Called for every delivered sample of any frame status. Proves the stream is alive.
    var onActivity: (@Sendable () -> Void)? { get set }
    var onStopped: (@Sendable (Error?) -> Void)? { get set }
    /// `outputSize` pins the encoded size across restarts; nil derives it from the target.
    func start(target: CaptureTarget, outputSize: (width: Int, height: Int)?, maxSize: (width: Int, height: Int), fps: Int, captureAudio: Bool) async throws -> (width: Int, height: Int)
    func stop() async
}

/// Wraps one `SCStream`. Handlers are set before `start` and run on private serial queues.
public final class ScreenCaptureSource: NSObject, FrameSource, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    private struct Handlers {
        var video: (@Sendable (CMSampleBuffer) -> Void)?
        var audio: (@Sendable (CMSampleBuffer) -> Void)?
        var stopped: (@Sendable (Error?) -> Void)?
        var activity: (@Sendable () -> Void)?
    }

    private struct State {
        var stream: SCStream?
        var stopping = false
    }

    private let handlers = OSAllocatedUnfairLock(initialState: Handlers())
    private let state = OSAllocatedUnfairLock(initialState: State())

    public var onVideo: (@Sendable (CMSampleBuffer) -> Void)? {
        get { handlers.withLock { $0.video } }
        set { handlers.withLock { $0.video = newValue } }
    }
    public var onAudio: (@Sendable (CMSampleBuffer) -> Void)? {
        get { handlers.withLock { $0.audio } }
        set { handlers.withLock { $0.audio = newValue } }
    }
    public var onStopped: (@Sendable (Error?) -> Void)? {
        get { handlers.withLock { $0.stopped } }
        set { handlers.withLock { $0.stopped = newValue } }
    }
    var onActivity: (@Sendable () -> Void)? {
        get { handlers.withLock { $0.activity } }
        set { handlers.withLock { $0.activity = newValue } }
    }

    let videoQueue = DispatchQueue(label: "app.cast.capture.video", qos: .userInteractive)
    private let audioQueue = DispatchQueue(label: "app.cast.capture.audio", qos: .userInitiated)
    public override init() { super.init() }

    public static func displays() async throws -> [DisplayChoice] {
        let content = try await shareableContent()
        return content.displays.enumerated().map { index, display in
            DisplayChoice(id: display.displayID, name: "Display \(index + 1)", width: display.width, height: display.height)
        }
    }

    public static func windows() async throws -> [WindowChoice] {
        let content = try await shareableContent()
        let own = Bundle.main.bundleIdentifier
        return content.windows
            .filter { $0.isOnScreen && $0.windowLayer == 0 && $0.owningApplication?.bundleIdentifier != own }
            .compactMap { window in
                guard let app = window.owningApplication?.applicationName, !app.isEmpty else { return nil }
                return WindowChoice(id: window.windowID, title: window.title ?? "", appName: app)
            }
    }

    private static func shareableContent() async throws -> SCShareableContent {
        do {
            return try await SCShareableContent.current
        } catch {
            throw CaptureError.classify(error)
        }
    }

    public static func fittedSize(width: Int, height: Int, maxWidth: Int = 1920, maxHeight: Int = 1080) -> (width: Int, height: Int) {
        let scale = min(1, Double(maxWidth) / Double(width), Double(maxHeight) / Double(height))
        return (max(2, Int(Double(width) * scale) & ~1), max(2, Int(Double(height) * scale) & ~1))
    }

    /// Largest rect of the content's aspect ratio that fits `size`, so a changed display shape letterboxes instead of stretching.
    static func aspectFit(contentWidth: Double, contentHeight: Double, in size: (width: Int, height: Int)) -> CGRect {
        guard contentWidth > 0, contentHeight > 0 else { return CGRect(x: 0, y: 0, width: size.width, height: size.height) }
        let scale = min(Double(size.width) / contentWidth, Double(size.height) / contentHeight)
        let width = (contentWidth * scale).rounded(.down)
        let height = (contentHeight * scale).rounded(.down)
        return CGRect(x: (Double(size.width) - width) / 2, y: (Double(size.height) - height) / 2, width: width, height: height)
    }

    func start(target: CaptureTarget, outputSize: (width: Int, height: Int)?, maxSize: (width: Int, height: Int) = (1920, 1080), fps: Int = 30, captureAudio: Bool = true) async throws -> (width: Int, height: Int) {
        if target.needsScreenRecordingGrant, !ScreenRecordingPermission.isGranted { throw CaptureError.permissionDenied }
        let filter = try await Self.makeFilter(target)
        let scale = Double(filter.pointPixelScale)
        let contentWidth = Double(filter.contentRect.width) * scale
        let contentHeight = Double(filter.contentRect.height) * scale
        let size = outputSize ?? Self.fittedSize(width: max(2, Int(contentWidth)), height: max(2, Int(contentHeight)), maxWidth: maxSize.width, maxHeight: maxSize.height)

        let config = SCStreamConfiguration()
        config.width = size.width
        config.height = size.height
        config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(fps))
        config.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        config.showsCursor = true
        config.queueDepth = 5
        config.scalesToFit = true
        config.destinationRect = Self.aspectFit(contentWidth: contentWidth, contentHeight: contentHeight, in: size)
        config.capturesAudio = captureAudio
        config.sampleRate = 48_000
        config.channelCount = 2
        config.excludesCurrentProcessAudio = true

        let stream = SCStream(filter: filter, configuration: config, delegate: self)
        do {
            try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
            if captureAudio { try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue) }
            state.withLock { $0.stopping = false }
            try await stream.startCapture()
        } catch {
            try? stream.removeStreamOutput(self, type: .screen)
            try? stream.removeStreamOutput(self, type: .audio)
            throw CaptureError.classify(error)
        }
        let cancelled = state.withLock { state in
            if state.stopping { return true }
            state.stream = stream
            return false
        }
        if cancelled {
            try? stream.removeStreamOutput(self, type: .screen)
            try? stream.removeStreamOutput(self, type: .audio)
            try? await stream.stopCapture()
            throw CaptureError.stoppedByUser
        }
        return size
    }

    func stop() async {
        let stream: SCStream? = state.withLock { state in
            state.stopping = true
            defer { state.stream = nil }
            return state.stream
        }
        guard let stream else { return }
        try? stream.removeStreamOutput(self, type: .screen)
        try? stream.removeStreamOutput(self, type: .audio)
        try? await stream.stopCapture()
    }

    private static func makeFilter(_ target: CaptureTarget) async throws -> SCContentFilter {
        switch target {
        case .picked(let picked):
            return picked.filter
        case .display(let id):
            let content = try await shareableContent()
            guard let display = content.displays.first(where: { $0.displayID == id }) else { throw CaptureError.displayNotFound }
            let own = content.applications.filter { $0.bundleIdentifier == Bundle.main.bundleIdentifier }
            return SCContentFilter(display: display, excludingApplications: own, exceptingWindows: [])
        case .window(let id):
            let content = try await shareableContent()
            guard let window = content.windows.first(where: { $0.windowID == id }) else { throw CaptureError.windowNotFound }
            return SCContentFilter(desktopIndependentWindow: window)
        }
    }

    public func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard sampleBuffer.isValid else { return }
        onActivity?()
        switch type {
        case .screen:
            guard Self.isCompleteFrame(sampleBuffer) else { return }
            onVideo?(sampleBuffer)
        case .audio:
            onAudio?(sampleBuffer)
        default:
            break
        }
    }

    public func stream(_ stream: SCStream, didStopWithError error: Error) {
        guard !state.withLock({ $0.stopping }) else { return }
        onStopped?(error)
    }

    private static func isCompleteFrame(_ buffer: CMSampleBuffer) -> Bool {
        guard let attachments = CMSampleBufferGetSampleAttachmentsArray(buffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let raw = attachments.first?[.status] as? Int,
              let status = SCFrameStatus(rawValue: raw) else { return false }
        return status == .complete
    }
}
