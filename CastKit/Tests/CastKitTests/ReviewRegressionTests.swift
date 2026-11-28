@testable import CastKit
import CoreGraphics
import Foundation
import Testing
@preconcurrency import CastCore

@MainActor
struct StartRaceTests {
    @Test func stopDuringCaptureStartLeavesNothingRunning() async throws {
        let backend = FakeBackend()
        let source = FakeFrameSource()
        source.startDelay = 0.15
        var deps = PipelineDependencies(backend: backend)
        deps.makeSource = { source }
        deps.makeVideoEncoder = { _, _, _, _, _ in FakeEncoder() }
        deps.isDisplayAsleep = { _ in false }
        let pipeline = LivePipeline(dependencies: deps) { _ in }

        let starting = Task {
            try await pipeline.start(device: testDevice, target: .display(CGMainDisplayID()), pin: nil, listener: StateBridge(changed: { _ in }, certificate: { _ in }))
        }
        try await Task.sleep(for: .milliseconds(30))
        await pipeline.stop()
        let result = await starting.result
        #expect(throws: CancellationError.self) { try result.get() }
        #expect(source.stopCount >= 2)
        #expect(await pipeline.currentStream == nil)
        #expect(backend.prepareCount == 0)
    }
}

@MainActor
struct StaleCallbackTests {
    @Test func aLateStateFromAnOldStreamDoesNotTouchTheNewCast() async throws {
        let f = Fixture()
        let file = URL(fileURLWithPath: "/tmp/a.mp4")
        await f.controller.castFile(file, to: testDevice)
        let old = try #require(f.backend.listeners.first)
        await f.controller.stop()
        await f.controller.castFile(file, to: testDevice)
        #expect(f.controller.phase == .connecting(deviceName: testDevice.name))

        old.stateChanged(state: .stopped)
        old.stateChanged(state: .failed(reason: .busy, detail: ""))
        try await Task.sleep(for: .milliseconds(60))
        #expect(f.controller.phase == .connecting(deviceName: testDevice.name))
        #expect(f.controller.activeDevice == testDevice)

        let current = try #require(f.backend.listeners.last)
        current.stateChanged(state: .playing)
        #expect(await eventually { f.controller.phase == .casting(deviceName: testDevice.name, paused: false, buffering: false) })
        await f.controller.stop()
    }

    @Test func stopCancelsACastThatIsWaitingForTheOldOneToEnd() async throws {
        let f = Fixture()
        let file = URL(fileURLWithPath: "/tmp/a.mp4")
        await f.controller.castFile(file, to: testDevice)
        f.backend.streams[0].stopDelay = 0.15
        let queued = Task { await f.controller.castFile(file, to: testDevice) }
        try await Task.sleep(for: .milliseconds(30))
        await f.controller.stop()
        await queued.value
        #expect(f.backend.files.count == 1)
        #expect(f.controller.phase == .idle)
        #expect(f.controller.activeDevice == nil)
    }
}

@MainActor
struct CommandRoutingTests {
    private func fixtureWithDevice() async -> Fixture {
        let f = Fixture()
        f.backend.listener?.deviceFound(device: testDevice.ffi, instance: "x")
        _ = await eventually { f.controller.devices.count == 1 }
        return f
    }

    @Test func aWebLinkIsCastAsAURLNotAFilePath() async throws {
        let f = await fixtureWithDevice()
        await f.controller.castFile(try #require(URL(string: "https://example.com/Users/me/a.mov")), to: testDevice)
        #expect(f.backend.files.isEmpty)
        #expect(f.backend.urls == ["https://example.com/Users/me/a.mov"])
        await f.controller.stop()
    }

    @Test func aLinkThatCannotBeCastFailsInsteadOfStartingAnything() async throws {
        let f = Fixture()
        await f.controller.castFile(try #require(URL(string: "ftp://example.com/a.mov")), to: testDevice)
        #expect(f.backend.files.isEmpty && f.backend.urls.isEmpty)
        #expect(f.controller.phase == .failed(.unknown, deviceName: testDevice.name))
    }

    @Test func aVanishedDeviceIsNotReplacedByTheFirstOne() async throws {
        let f = await fixtureWithDevice()
        f.controller.handle(.castFile(URL(fileURLWithPath: "/tmp/a.mp4"), deviceID: "gone"))
        try await Task.sleep(for: .milliseconds(80))
        #expect(f.backend.files.isEmpty)
        f.controller.handle(.castFile(URL(fileURLWithPath: "/tmp/a.mp4"), deviceID: nil))
        #expect(await eventually { f.backend.files.count == 1 })
        await f.controller.stop()
    }
}

@MainActor
struct ChurnTests {
    @Test func sliderTicksAreMergedAndTheLastValueWins() async throws {
        let f = Fixture()
        await f.controller.castFile(URL(fileURLWithPath: "/tmp/a.mp4"), to: testDevice)
        let stream = try #require(f.backend.streams.last)
        for step in 1...40 { f.controller.setVolume(Double(step) / 100) }
        #expect(await eventually { stream.volumes.last == 0.4 })
        #expect(stream.volumes.count < 10)
        #expect(stream.volumes == stream.volumes.sorted())
        await f.controller.stop()
    }

    @Test func announcingTheSameDeviceAgainDoesNotPublishAgain() async {
        let f = Fixture()
        f.backend.listener?.deviceFound(device: testDevice.ffi, instance: "x")
        _ = await eventually { f.controller.devices.count == 1 }
        let before = f.snapshots.count
        f.backend.listener?.deviceFound(device: testDevice.ffi, instance: "x")
        try? await Task.sleep(for: .milliseconds(60))
        #expect(f.snapshots.count == before)
    }

    @Test func theDeviceListHasACeiling() {
        var registry = DeviceRegistry()
        for index in 0..<(DeviceRegistry.limit + 30) {
            registry.found(CastDeviceInfo(id: "d\(index)", name: "D\(index)", model: "m", host: "10.0.0.1"), instance: "i\(index)")
        }
        #expect(registry.devices.count == DeviceRegistry.limit)
        registry.found(CastDeviceInfo(id: "d0", name: "Renamed", model: "m", host: "10.0.0.1"), instance: "again")
        #expect(registry.devices.contains { $0.name == "Renamed" })
    }
}

@MainActor
struct SleepAndQuitTests {
    @Test func theSleepGateWaitsUntilTheDeviceHasBeenToldToStop() async throws {
        let f = Fixture()
        #expect(f.gate.isInstalled)
        await f.controller.castFile(URL(fileURLWithPath: "/tmp/a.mp4"), to: testDevice)
        let stream = try #require(f.backend.streams.last)
        await f.gate.sleep()
        #expect(stream.stops == 1)
        #expect(f.controller.phase == .idle)
    }

    @Test func quittingPublishesIdleSoControlCenterDoesNotShowAStaleCast() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.controller.prepareForTermination()
        #expect(f.controller.phase == .idle)
        #expect(f.snapshots.values.last?.phase == .idle)
        #expect(await eventually { stream.stops == 1 })
    }

    @Test func stopForTerminationReturnsAfterTheStopWasSent() async throws {
        let f = Fixture()
        await f.controller.castFile(URL(fileURLWithPath: "/tmp/a.mp4"), to: testDevice)
        let stream = try #require(f.backend.streams.last)
        await f.controller.stopForTermination()
        #expect(stream.stops == 1)
    }
}
