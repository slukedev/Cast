@testable import CastKit
import CoreMedia
import CoreVideo
import Darwin
import Foundation
import Testing
import os
@preconcurrency import CastCore

private func cpuSeconds() -> Double {
    var usage = rusage()
    getrusage(RUSAGE_SELF, &usage)
    func seconds(_ t: timeval) -> Double { Double(t.tv_sec) + Double(t.tv_usec) / 1_000_000 }
    return seconds(usage.ru_utime) + seconds(usage.ru_stime)
}

private func footprintMB() -> Double {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
    let result = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count) }
    }
    return result == KERN_SUCCESS ? Double(info.phys_footprint) / 1_048_576 : 0
}

private func syntheticFrames(width: Int, height: Int, count: Int) -> [CVPixelBuffer] {
    (0..<count).map { index in
        let buffer = makePixelBuffer(width: width, height: height, format: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
        CVPixelBufferLockBaseAddress(buffer, [])
        for plane in 0..<CVPixelBufferGetPlaneCount(buffer) {
            guard let base = CVPixelBufferGetBaseAddressOfPlane(buffer, plane) else { continue }
            let rows = CVPixelBufferGetHeightOfPlane(buffer, plane)
            let stride = CVPixelBufferGetBytesPerRowOfPlane(buffer, plane)
            for row in 0..<rows {
                let line = base.advanced(by: row * stride).assumingMemoryBound(to: UInt8.self)
                for column in stride_(0, stride, 7) { line[column] = UInt8(truncatingIfNeeded: column / 4 + row / 3 + index * 9) }
            }
        }
        CVPixelBufferUnlockBaseAddress(buffer, [])
        return buffer
    }
}

private func stride_(_ from: Int, _ to: Int, _ by: Int) -> StrideTo<Int> { stride(from: from, to: to, by: by) }

/// Drives the real hardware encoder through `FrameFeeder` with synthetic 1080p frames.
/// Numbers are printed so a run doubles as the performance check; the assertions are loose guards.
struct EncoderPerformanceTests {
    @Test(.timeLimit(.minutes(1))) func realtimeEncodeStaysCheapAndBounded() async throws {
        let width = 1920, height = 1080, fps = 30
        let encoder = try VideoEncoder(width: width, height: height, fps: fps)
        let keyframes = OSAllocatedUnfairLock(initialState: [Int64]())
        let bytes = OSAllocatedUnfairLock(initialState: 0)
        let frames = OSAllocatedUnfairLock(initialState: 0)
        let withParameters = OSAllocatedUnfairLock(initialState: 0)
        encoder.onEncoded = { encoded in
            frames.withLock { $0 += 1 }
            bytes.withLock { $0 += encoded.sample.data.count }
            if encoded.sample.isKeyframe {
                keyframes.withLock { $0.append(encoded.sample.ptsUs) }
                if encoded.parameters != nil { withParameters.withLock { $0 += 1 } }
            }
        }

        let queue = DispatchQueue(label: "test.perf.capture", qos: .userInteractive)
        let feeder = FrameFeeder(queue: queue, encoder: encoder, fps: fps, onStall: {})
        feeder.start()
        let pool = syntheticFrames(width: width, height: height, count: 6)

        let seconds = 6.0
        let cpuBefore = cpuSeconds()
        let memoryBefore = footprintMB()
        let wallBefore = ContinuousClock.now
        let index = OSAllocatedUnfairLock(initialState: 0)
        let timer = DispatchSource.makeTimerSource(queue: queue)
        timer.schedule(deadline: .now(), repeating: .nanoseconds(1_000_000_000 / fps))
        timer.setEventHandler {
            let i = index.withLock { value -> Int in defer { value += 1 }; return value }
            feeder.ingest(pixels: pool[i % pool.count], pts: hostTimeNow())
        }
        timer.resume()
        try await Task.sleep(for: .seconds(seconds))
        timer.cancel()
        let wall = Double((ContinuousClock.now - wallBefore).components.seconds)
        let cpu = cpuSeconds() - cpuBefore
        encoder.requestKeyframe()
        queue.sync { feeder.ingest(pixels: pool[0], pts: hostTimeNow()) }
        encoder.flush()
        let memoryGrowth = footprintMB() - memoryBefore
        feeder.stop()

        let stats = feeder.snapshot
        let mbps = Double(bytes.withLock { $0 }) * 8 / seconds / 1_000_000
        print("PERF 1080p30 hardware H.264: cpu \(String(format: "%.1f", cpu / max(wall, 1) * 100))% of one core, memory growth \(String(format: "%.1f", memoryGrowth)) MB, \(stats.encoded) encoded, \(stats.droppedBackpressure) dropped, \(keyframes.withLock { $0.count }) keyframes, \(String(format: "%.2f", mbps)) Mbit/s")

        #expect(stats.encoded >= Int(seconds) * fps * 8 / 10)
        let keys = keyframes.withLock { $0 }
        #expect(keys.count >= Int(seconds) - 1)
        #expect(withParameters.withLock { $0 } == keys.count)
        let gaps = zip(keys, keys.dropFirst()).map { Double($1 - $0) / 1_000_000 }.dropLast()
        #expect(gaps.allSatisfy { $0 <= 1.2 })
        #expect(cpu / max(wall, 1) < 1.0)
        #expect(memoryGrowth < 100)
    }

    @Test(.timeLimit(.minutes(1))) func staticScreenKeepsProducingFramesCheaply() async throws {
        let encoder = try VideoEncoder(width: 1280, height: 720, fps: 30)
        let frames = OSAllocatedUnfairLock(initialState: 0)
        encoder.onEncoded = { _ in frames.withLock { $0 += 1 } }
        let queue = DispatchQueue(label: "test.perf.static", qos: .userInteractive)
        let feeder = FrameFeeder(queue: queue, encoder: encoder, fps: 30, onStall: {})
        feeder.start()
        let frame = syntheticFrames(width: 1280, height: 720, count: 1)[0]
        queue.sync { feeder.ingest(pixels: frame, pts: hostTimeNow()) }

        let cpuBefore = cpuSeconds()
        try await Task.sleep(for: .seconds(3))
        let cpu = cpuSeconds() - cpuBefore
        encoder.flush()
        feeder.stop()
        let repeated = feeder.snapshot.repeated
        print("PERF static 720p: \(repeated) repeats in 3 s, cpu \(String(format: "%.1f", cpu / 3 * 100))% of one core")
        #expect(repeated >= 9)
        #expect(cpu / 3 < 0.25)
    }

    @Test func forcedKeyframeArrivesOnTheNextFrame() async throws {
        let encoder = try VideoEncoder(width: 640, height: 360, fps: 30)
        let keys = OSAllocatedUnfairLock(initialState: [Bool]())
        encoder.onEncoded = { encoded in keys.withLock { $0.append(encoded.sample.isKeyframe) } }
        let frame = syntheticFrames(width: 640, height: 360, count: 1)[0]
        var pts = hostTimeNow()
        for _ in 0..<10 {
            _ = encoder.encode(pixels: frame, pts: pts, duration: CMTime(value: 1, timescale: 30))
            pts = pts + CMTime(value: 1, timescale: 30)
        }
        encoder.flush()
        let before = keys.withLock { $0 }
        #expect(before.first == true)
        #expect(before.dropFirst().allSatisfy { !$0 })

        encoder.requestKeyframe()
        _ = encoder.encode(pixels: frame, pts: pts, duration: CMTime(value: 1, timescale: 30))
        encoder.flush()
        #expect(keys.withLock { $0.last } == true)
    }
}
