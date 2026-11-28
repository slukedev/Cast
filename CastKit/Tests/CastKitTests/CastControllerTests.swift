@testable import CastKit
import CoreGraphics
import Foundation
import Testing
import os
@preconcurrency import CastCore

@MainActor
final class Fixture {
    let backend = FakeBackend()
    let system = FakeSystemEvents()
    let network = FakeNetwork()
    let bonjour = FakeDiscovery()
    let sources = Recorder<FakeFrameSource>()
    let encoders = Recorder<FakeEncoder>()
    let permission = OSAllocatedUnfairLock(initialState: true)
    let permissionRequests = Recorder<Int>()
    let awake = FakeSleepAssertion()
    let gate = FakeSleepGate()
    let snapshots = Recorder<CastSnapshot>()
    let controller: CastController
    let suite = "cast.tests.\(UUID().uuidString)"

    /// Closed while a test wants the display list to stay pending, which parks a cast request before it creates anything.
    let displayGate = Latch()
    let displayRequests = Recorder<Int>()

    init(bonjourDelay: Double = 60, discoveryFails: Bool = false, searchWindow: Double = 60, holdDisplays: Bool = false) {
        backend.failDiscovery = discoveryFails
        var deps = PipelineDependencies(backend: backend)
        let sources = self.sources
        let encoders = self.encoders
        deps.makeSource = {
            let source = FakeFrameSource()
            sources.add(source)
            return source
        }
        deps.makeVideoEncoder = { _, _, _, _, _ in
            let encoder = FakeEncoder()
            encoders.add(encoder)
            return encoder
        }
        deps.isDisplayAsleep = { _ in false }
        deps.stopTimeout = 0.3
        deps.restartDelays = [0.01]
        let permission = self.permission
        let requests = permissionRequests
        let bonjour = self.bonjour
        let awake = self.awake
        let gate = self.gate
        let displayGate = self.displayGate
        let displayRequests = self.displayRequests
        if !holdDisplays { displayGate.open() }
        let environment = ControllerEnvironment(
            backend: backend, pipeline: deps, pins: PinStore(suiteName: suite),
            permissionGranted: { permission.withLock { $0 } },
            requestPermission: { requests.add(1) },
            listDisplays: {
                displayRequests.add(1)
                await displayGate.wait()
                return [DisplayChoice(id: CGMainDisplayID(), name: "Display 1", width: 1512, height: 982)]
            },
            listWindows: { [] },
            pickContent: { nil },
            systemEvents: system, network: network, observesTermination: false,
            makeBonjour: { bonjour },
            bonjourFallbackDelay: bonjourDelay, searchWindow: searchWindow, sleepGate: gate,
            makeSleepAssertion: { awake }, networkDebounce: 0.01, wakeResumeDelay: 0.01
        )
        controller = CastController(environment: environment)
        let snapshots = self.snapshots
        controller.onSnapshot = { snapshots.add($0) }
        controller.startDiscovery()
    }

    deinit { UserDefaults().removePersistentDomain(forName: suite) }

    static func bare() -> ControllerEnvironment {
        let backend = FakeBackend()
        return ControllerEnvironment(
            backend: backend, pipeline: PipelineDependencies(backend: backend), pins: PinStore(suiteName: "cast.tests.bare"),
            permissionGranted: { true }, requestPermission: {}, listDisplays: { [] }, listWindows: { [] }, pickContent: { nil },
            systemEvents: nil, network: nil, observesTermination: false, makeBonjour: { FakeDiscovery() }
        )
    }

    /// Casts and feeds one keyframe and one delta so the core stream exists.
    func castAndStream(to device: CastDeviceInfo = testDevice) async -> FakeStream? {
        await controller.castScreen(to: device)
        guard let encoder = encoders.values.last else { return nil }
        let before = backend.streams.count
        encoder.emit(ptsUs: 0, key: true)
        encoder.emit(ptsUs: 33_000, key: false)
        _ = await eventually { backend.streams.count > before }
        return backend.streams.last
    }
}

@MainActor
struct CastControllerTests {
    @Test func sleepEndsTheCastAndTellsTheDevice() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.system.send(.willSleep)
        #expect(await eventually { stream.stops == 1 })
        #expect(await eventually { f.controller.phase == .idle && f.controller.activeDevice == nil })
        await f.controller.stop()
    }

    @Test func wakeResumesTheScreenCastOnlyWhenEnabled() async throws {
        let on = Fixture()
        on.controller.resumesAfterWake = true
        _ = try #require(await on.castAndStream())
        on.system.send(.willSleep)
        #expect(await eventually { on.controller.activeDevice == nil })
        on.system.send(.didWake)
        #expect(await eventually { on.sources.count == 2 })
        await on.controller.stop()

        let off = Fixture()
        _ = try #require(await off.castAndStream())
        off.system.send(.willSleep)
        #expect(await eventually { off.controller.activeDevice == nil })
        off.system.send(.didWake)
        try await Task.sleep(for: .milliseconds(150))
        #expect(off.sources.count == 1)
        #expect(off.backend.refreshes >= 1)
    }

    @Test func stopByTheUserCancelsAPendingResume() async throws {
        let f = Fixture()
        f.controller.resumesAfterWake = true
        _ = try #require(await f.castAndStream())
        f.system.send(.willSleep)
        #expect(await eventually { f.controller.activeDevice == nil })
        await f.controller.stop()
        f.system.send(.didWake)
        try await Task.sleep(for: .milliseconds(150))
        #expect(f.sources.count == 1)
    }

    @Test func quitStopsTheCastWithoutBlockingTheCaller() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.controller.prepareForTermination()
        #expect(await eventually { stream.stops == 1 })
        #expect(f.controller.activeDevice == nil)
    }

    @Test func movingToAnotherNetworkInterfaceTellsTheCoreInsteadOfRebuilding() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.network.send(NetworkStatus(isSatisfied: true, signature: "wifi-en0"))
        try await Task.sleep(for: .milliseconds(50))
        #expect(stream.networkNotifications == 0)
        f.network.send(NetworkStatus(isSatisfied: true, signature: "ethernet-en5"))
        #expect(await eventually { stream.networkNotifications == 1 })
        #expect(f.sources.count == 1)
        #expect(f.controller.activeDevice?.id == testDevice.id)
        await f.controller.stop()
    }

    @Test func losingTheNetworkAloneDoesNotTouchTheCast() async throws {
        let f = Fixture()
        _ = try #require(await f.castAndStream())
        f.network.send(NetworkStatus(isSatisfied: true, signature: "wifi-en0"))
        f.network.send(NetworkStatus(isSatisfied: false, signature: "none"))
        try await Task.sleep(for: .milliseconds(100))
        #expect(f.backend.streams.first?.networkNotifications == 0)
        #expect(f.sources.count == 1)
        #expect(f.controller.activeDevice != nil)
        await f.controller.stop()
    }

    @Test func missingScreenRecordingAccessFailsAndAsksOnce() async {
        let f = Fixture()
        f.permission.withLock { $0 = false }
        await f.controller.castScreen(to: testDevice)
        #expect(f.controller.phase == .failed(.permissionDenied, deviceName: testDevice.name))
        #expect(f.permissionRequests.count == 1)
        #expect(f.sources.count == 0)
    }

    @Test func revokedAccessMidCastShowsThePermissionFailure() async throws {
        let f = Fixture()
        _ = try #require(await f.castAndStream())
        f.sources.values.last?.simulateStop(CaptureError.permissionDenied)
        #expect(await eventually { f.controller.phase == .failed(.permissionDenied, deviceName: testDevice.name) })
        #expect(f.controller.activeDevice == nil)
    }

    @Test func stoppingFromTheSystemMenuIsNotAFailure() async throws {
        let f = Fixture()
        _ = try #require(await f.castAndStream())
        f.sources.values.last?.simulateStop(CaptureError.stoppedByUser)
        #expect(await eventually { f.controller.phase == .idle && f.controller.activeDevice == nil })
    }

    @Test func coreRefusingTheStreamSurfacesAsAFailure() async throws {
        let f = Fixture()
        f.backend.failPrepare = true
        await f.controller.castScreen(to: testDevice)
        f.encoders.values.last?.emit(ptsUs: 0, key: true)
        #expect(await eventually { f.controller.phase == .failed(.unknown, deviceName: testDevice.name) })
    }

    @Test func castingAgainStopsTheFirstCastAndTellsItsDevice() async throws {
        let f = Fixture()
        let other = CastDeviceInfo(id: "b", name: "Bedroom", model: "Chromecast", host: "192.168.1.21")
        let firstStream = try #require(await f.castAndStream())
        await f.controller.castScreen(to: other)
        #expect(firstStream.stops == 1)
        #expect(f.sources.count == 2)
        #expect(f.sources.values[0].stopCount >= 1)
        #expect(f.sources.values[1].stopCount == 0)
        #expect(f.controller.activeDevice?.id == "b")
        await f.controller.stop()
    }

    @Test func overlappingCastRequestsStartOnlyTheLastOne() async {
        let f = Fixture(holdDisplays: true)
        let other = CastDeviceInfo(id: "b", name: "Bedroom", model: "Chromecast", host: "192.168.1.21")
        let first = Task { await f.controller.castScreen(to: testDevice) }
        #expect(await eventually { f.displayRequests.count == 1 })
        let second = Task { await f.controller.castScreen(to: other) }
        #expect(await eventually { f.displayRequests.count == 2 })
        f.displayGate.open()
        await first.value
        await second.value
        #expect(f.controller.activeDevice?.id == "b")
        #expect(f.sources.count == 1)
        #expect(f.sources.values[0].stopCount == 0)
        await f.controller.stop()
        #expect(f.sources.values[0].stopCount >= 1)
    }

    @Test func multicastFailureFallsBackToBonjourAndReportsDenial() async {
        let f = Fixture(discoveryFails: true)
        #expect(f.bonjour.starts == 1)
        f.bonjour.emitHealth(.denied)
        #expect(await eventually { f.controller.discovery == .localNetworkDenied })

        f.bonjour.emitFound(testDevice, instance: "svc")
        #expect(await eventually { f.controller.devices == [testDevice] })
    }

    @Test func bonjourJoinsInWhenMulticastFindsNothing() async {
        let f = Fixture(bonjourDelay: 0.05)
        #expect(f.controller.discovery == .searching)
        #expect(await eventually { f.bonjour.starts == 1 })
    }

    @Test func bonjourStaysOffWhenMulticastWorks() async throws {
        let f = Fixture(bonjourDelay: 0.05)
        f.backend.listener?.deviceFound(device: testDevice.ffi, instance: "x")
        #expect(await eventually { f.controller.devices.count == 1 })
        try await Task.sleep(for: .milliseconds(150))
        #expect(f.bonjour.starts == 0)
    }

    @Test func volumeReachesTheRunningStream() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.controller.setVolume(0.4)
        #expect(await eventually { stream.volumes == [0.4] })
        await f.controller.stop()
    }

    @Test func muteKeepsTheRememberedVolume() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.controller.setVolume(0.4)
        f.controller.setMuted(true)
        #expect(f.controller.isMuted)
        #expect(f.controller.volume == 0.4)
        #expect(await eventually { stream.mutes == [true] })
        f.controller.setMuted(true)
        f.controller.setMuted(false)
        #expect(f.controller.volume == 0.4)
        #expect(await eventually { stream.mutes == [true, false] })
        await f.controller.stop()
    }

    @Test func muteIsPublishedToTheSharedSnapshotAndClearedWhenTheCastEnds() async throws {
        let f = Fixture()
        _ = try #require(await f.castAndStream())
        f.controller.setMuted(true)
        #expect(f.snapshots.values.last?.muted == true)
        f.controller.setMuted(false)
        #expect(f.snapshots.values.last?.muted == false)
        f.controller.setMuted(true)
        await f.controller.stop()
        #expect(f.snapshots.values.last?.muted == false)
    }

    @Test func aMuteChosenBeforeTheDeviceIsPlayingReachesTheStreamOnceItIs() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.controller.setMuted(true)
        #expect(await eventually { stream.mutes == [true] })
        let listener = try #require(f.backend.listeners.last)
        listener.stateChanged(state: .playing)
        #expect(await eventually { f.controller.phase == .casting(deviceName: testDevice.name, paused: false, buffering: false) })
        #expect(stream.mutes == [true, true])
        listener.stateChanged(state: .buffering)
        listener.stateChanged(state: .playing)
        try await Task.sleep(for: .milliseconds(100))
        #expect(stream.mutes == [true, true], "only the first playing state repeats it")
        await f.controller.stop()
    }

    @Test func movingTheSliderWhileMutedUnmutes() async throws {
        let f = Fixture()
        let stream = try #require(await f.castAndStream())
        f.controller.setMuted(true)
        f.controller.setVolume(0.7)
        #expect(!f.controller.isMuted)
        #expect(await eventually { stream.mutes == [true, false] })
        await f.controller.stop()
        #expect(!f.controller.isMuted)
    }

    @Test func webAddressesCastWithoutALocalServer() async throws {
        let f = Fixture()
        try await f.controller.castURL(URL(string: "https://example.com/live.m3u8")!, to: testDevice)
        #expect(f.backend.urls == ["https://example.com/live.m3u8"])
        #expect(f.controller.activeDevice == testDevice)
        #expect(f.sources.count == 0)
        f.controller.setVolume(0.3)
        #expect(await eventually { f.backend.streams.last?.volumes == [0.3] })
        await f.controller.stop()
        #expect(f.backend.streams.last?.stops == 1)
    }

    @Test(arguments: [
        ("ftp://example.com/a.mp4", CastURLError.unsupportedScheme),
        ("file:///Users/me/a.mp4", .unsupportedScheme),
        ("https://user:secret@example.com/a.mp4", .hasCredentials),
        ("https:///a.mp4", .missingHost),
    ])
    func unusableAddressesAreRefusedBeforeAnythingStarts(text: String, expected: CastURLError) async {
        let f = Fixture()
        await #expect(throws: expected) {
            try await f.controller.castURL(URL(string: text)!, to: testDevice)
        }
        #expect(f.backend.urls.isEmpty)
        #expect(f.controller.phase == .idle)
    }

    @Test func aChangedCertificateOffersToTrustTheDeviceAgain() async throws {
        let f = Fixture()
        f.controller.pinsForTesting.save(Data(repeating: 7, count: 32), for: testDevice.id)
        f.backend.failCast = .BadPin
        await f.controller.castScreen(to: testDevice)
        f.encoders.values.last?.emit(ptsUs: 0, key: true)
        #expect(await eventually { f.controller.phase == .failed(.certificateChanged, deviceName: testDevice.name) })
        #expect(f.controller.untrustedDevice == testDevice)

        f.backend.failCast = nil
        await f.controller.trustAgain(testDevice)
        #expect(f.controller.pinsForTesting.pin(for: testDevice.id) == nil)
        #expect(f.controller.untrustedDevice == nil)
        #expect(f.sources.count == 2)
        await f.controller.stop()
    }

    @Test func coreErrorsMapToActionableFailures() {
        #expect(CastFailure(CastError.BadPin) == .certificateChanged)
        #expect(CastFailure(CastError.Discovery(message: "x")) == .localNetworkDenied)
        #expect(CastFailure(CastError.BadAddress(address: "x")) == .unreachable)
        #expect(CastFailure(CastError.BadUrl(message: "x")) == .unknown)
        #expect(CastFailure(CastError.Server(message: "x")) == .unknown)
    }

    @Test func nothingKeepsTheControllerAliveOnceDropped() async throws {
        weak var weakController: CastController?
        do {
            let f = Fixture()
            weakController = f.controller
            _ = try #require(await f.castAndStream())
            await f.controller.stop()
        }
        #expect(await eventually { weakController == nil })
    }
}

@MainActor
struct DiscoveryStateTests {
    @Test func staysIdleUntilStarted() {
        let controller = CastController(environment: Fixture.bare())
        #expect(controller.discovery == .idle)
        controller.refreshDiscovery()
        #expect(controller.discovery == .idle)
    }

    @Test func settlesAfterTheSearchWindowWithNoDevices() async {
        let f = Fixture(searchWindow: 0.05)
        #expect(f.controller.discovery == .searching)
        #expect(await eventually { f.controller.discovery == .ready })
        #expect(f.controller.devices.isEmpty)
    }

    @Test func settlesAsSoonAsADeviceAppears() async {
        let f = Fixture()
        f.backend.listener?.deviceFound(device: testDevice.ffi, instance: "x")
        #expect(await eventually { f.controller.discovery == .ready })
    }

    @Test func searchingAgainReopensTheWindow() async {
        let f = Fixture(searchWindow: 0.05)
        #expect(await eventually { f.controller.discovery == .ready })
        f.controller.refreshDiscovery()
        #expect(f.controller.discovery == .searching)
        #expect(await eventually { f.controller.discovery == .ready })
    }

    @Test func denialSticksUntilAProviderIsReadyAgain() async {
        let f = Fixture(discoveryFails: true, searchWindow: 0.05)
        f.bonjour.emitHealth(.denied)
        #expect(await eventually { f.controller.discovery == .localNetworkDenied })
        try? await Task.sleep(for: .milliseconds(120))
        #expect(f.controller.discovery == .localNetworkDenied)
        f.bonjour.emitHealth(.ready)
        #expect(await eventually { f.controller.discovery == .searching || f.controller.discovery == .ready })
    }

    @Test func stoppingReturnsToIdle() {
        let f = Fixture()
        f.controller.stopDiscovery()
        #expect(f.controller.discovery == .idle)
    }
}

@MainActor
struct QualityAndWakefulnessTests {
    @Test(arguments: [
        (CastQuality.p720, "Chromecast", 1280, 720),
        (.p1080, "Google Nest Mini", 1920, 1080),
        (.automatic, "Chromecast Ultra", 1920, 1080),
        (.automatic, "Google Nest Hub", 1280, 720),
        (.automatic, "Google Nest Mini", 1280, 720),
    ])
    func qualityDecidesTheCaptureBounds(quality: CastQuality, model: String, width: Int, height: Int) async throws {
        let f = Fixture()
        f.controller.quality = quality
        let device = CastDeviceInfo(id: "q", name: "Q", model: model, host: "10.0.0.9")
        await f.controller.castScreen(to: device)
        let source = try #require(f.sources.values.last)
        #expect(source.maxSizes.first?.width == width)
        #expect(source.maxSizes.first?.height == height)
        await f.controller.stop()
    }

    @Test func bitrateFollowsTheProfile() {
        #expect(CastQuality.p720.profile(forModel: "Chromecast").bitrate < CastQuality.p1080.profile(forModel: "Chromecast").bitrate)
        #expect(CastQuality.automatic.profile(forModel: "Chromecast") == CastQuality.p1080.profile(forModel: "x"))
    }

    @Test func screenCastHoldsTheDisplayAwakeUntilItEnds() async {
        let f = Fixture()
        await f.controller.castScreen(to: testDevice)
        #expect(f.awake.holds == [true])
        await f.controller.stop()
        #expect(f.awake.releases >= 1)
        #expect(!f.awake.isHeld)
    }

    @Test func fileCastHoldsTheMacButNotTheDisplay() async {
        let f = Fixture()
        await f.controller.castFile(URL(fileURLWithPath: "/tmp/a.mp4"), to: testDevice)
        #expect(f.awake.holds == [false])
        await f.controller.stop()
        #expect(!f.awake.isHeld)
    }

    @Test func urlCastNeedsNoAssertion() async throws {
        let f = Fixture()
        try await f.controller.castURL(#require(URL(string: "https://example.com/a.m3u8")), to: testDevice)
        #expect(f.awake.holds.isEmpty)
        await f.controller.stop()
    }

    @Test func turningTheSettingOffReleasesAndStaysOff() async {
        let f = Fixture()
        await f.controller.castScreen(to: testDevice)
        #expect(f.awake.isHeld)
        f.controller.keepsAwake = false
        #expect(!f.awake.isHeld)
        await f.controller.stop()
        await f.controller.castScreen(to: testDevice)
        #expect(f.awake.holds == [true])
        await f.controller.stop()
    }

    @Test func aFailedCastDoesNotKeepTheMacAwake() async {
        let f = Fixture()
        f.permission.withLock { $0 = false }
        await f.controller.castScreen(to: testDevice)
        #expect(f.awake.holds.isEmpty)
    }
}
