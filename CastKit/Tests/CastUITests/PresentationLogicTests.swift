@testable import CastUI
import CastKit
import CoreGraphics
import Foundation
import Testing

struct PresentationLogicTests {
    private let tv = CastDeviceInfo(id: "tv", name: "Living Room TV", model: "Chromecast", host: "10.0.0.2")
    private let hub = CastDeviceInfo(id: "hub", name: "Kitchen Display", model: "Google Nest Hub", host: "10.0.0.3")

    @Test(arguments: [
        (DiscoveryPhase.idle, DiscoveryPlaceholder.Kind.needsSetup),
        (.searching, .searching),
        (.ready, .empty),
        (.localNetworkDenied, .localNetworkDenied),
    ])
    func placeholderKind(state: DiscoveryPhase, expected: DiscoveryPlaceholder.Kind) {
        #expect(DiscoveryPlaceholder.kind(for: state) == expected)
    }

    @Test(arguments: [
        (DiscoveryPhase.idle, PermissionState.unknown),
        (.searching, .checking),
        (.ready, .allowed),
        (.localNetworkDenied, .denied),
    ])
    func discoveryMapsToThePermissionShownInSetup(state: DiscoveryPhase, expected: PermissionState) {
        #expect(state.permission == expected)
    }

    @Test func aChangedCertificateOffersToTrustTheDeviceAgain() {
        #expect(DeviceStatus.failed(.certificateChanged).needsTrust)
        #expect(!DeviceStatus.failed(.busy).needsTrust)
        #expect(Copy.status(for: .failed(.certificateChanged)) == "This device\u{2019}s identity changed.")
        #expect(Copy.trustTitle("Living Room TV") == "Trust Living Room TV Again?")
    }

    @Test func statusFollowsTheActiveDeviceOnly() {
        var presentation = CastPresentation(devices: [tv, hub])
        presentation.activeDeviceID = tv.id
        presentation.phase = .casting(deviceName: tv.name, paused: true, buffering: false)
        #expect(presentation.status(of: tv) == .casting(paused: true, buffering: false))
        #expect(presentation.status(of: hub) == .idle)
        #expect(presentation.activeDevice == tv)
    }

    @Test func theActiveDeviceIsListedFirstAndTheRestKeepTheirOrder() {
        let third = CastDeviceInfo(id: "third", name: "Zed", model: "Chromecast", host: "10.0.0.4")
        var presentation = CastPresentation(devices: [tv, hub, third])
        #expect(presentation.listedDevices.map(\.id) == ["tv", "hub", "third"])
        presentation.activeDeviceID = third.id
        presentation.phase = .connecting(deviceName: third.name)
        #expect(presentation.listedDevices.map(\.id) == ["third", "tv", "hub"])
        presentation.phase = .failed(.busy, deviceName: third.name)
        #expect(presentation.listedDevices.map(\.id) == ["tv", "hub", "third"])
    }

    @Test func failureStaysOnTheDeviceThatFailedAfterTheCastEnds() {
        var presentation = CastPresentation(devices: [tv, hub])
        presentation.phase = .failed(.busy, deviceName: hub.name)
        #expect(presentation.status(of: hub) == .failed(.busy))
        #expect(presentation.status(of: tv) == .idle)
        #expect(presentation.activeDevice == nil)
        #expect(!presentation.isActive)
    }

    @Test func statusCopyCoversEveryState() {
        #expect(Copy.status(for: .idle) == nil)
        #expect(Copy.status(for: .connecting) == "Connecting")
        #expect(Copy.status(for: .casting(paused: false, buffering: false)) == "Casting")
        #expect(Copy.status(for: .casting(paused: false, buffering: true)) == "Buffering")
        #expect(Copy.status(for: .casting(paused: true, buffering: true)) == "Paused")
        #expect(Copy.status(for: .failed(.busy)) == "The device is in use by another app.")
    }

    @Test func forgetCopyCountsDevices() {
        #expect(Copy.forgetTitle(count: 1) == "Forget 1 Device?")
        #expect(Copy.forgetButton(count: 3) == "Forget 3 Devices")
        #expect(Copy.deviceCount(0) == "0 devices")
        #expect(Copy.deviceCount(1) == "1 device")
    }

    @Test(arguments: [
        ("Chromecast", "tv"),
        ("Chromecast Ultra", "tv"),
        ("Google Nest Mini", "hifispeaker"),
        ("Google Home Mini", "hifispeaker"),
        ("Google Nest Audio", "hifispeaker"),
        ("Google Nest Hub", "rectangle.on.rectangle"),
        ("", "tv"),
    ])
    func deviceSymbol(model: String, symbol: String) {
        #expect(DeviceSymbol.name(forModel: model) == symbol)
    }

    @Test func everySourceIsOffered() {
        #expect(SourceKind.allCases == [.screen, .window, .file, .url])
    }

    @Test func qualityTitlesAreShort() {
        #expect(CastQuality.allCases.map(\.title) == ["Automatic", "1080p", "720p"])
    }
}

@MainActor
struct SourceModelTests {
    @Test(arguments: [
        ("https://example.com/video.mp4", true),
        ("  http://cast.local/live.m3u8  ", true),
        ("example", false),
        ("example.com/video", false),
        ("ftp://example.com/a.mp4", false),
        ("https://localhost/a.mp4", false),
        ("", false),
    ])
    func webAddressValidation(text: String, valid: Bool) {
        let source = SourceModel(kind: .url)
        source.address = text
        #expect((source.webAddress != nil) == valid)
        #expect(source.addressIsInvalid == (!text.trimmingCharacters(in: .whitespaces).isEmpty && !valid))
    }

    private func presentation(
        displays: [DisplayOption] = Fixtures.oneDisplay,
        windows: [WindowOption] = [],
        screenRecording: PermissionState = .allowed,
        picker: Bool = true
    ) -> CastPresentation {
        CastPresentation(displays: displays, windows: windows, screenRecording: screenRecording, systemPickerAvailable: picker)
    }

    @Test func castingNeedsWhatTheChosenSourceNeeds() {
        let source = SourceModel(kind: .screen)
        #expect(source.blocker(in: presentation()) == nil)

        source.kind = .file
        #expect(source.blocker(in: presentation()) == Copy.chooseFileReason)
        source.fileURL = URL(fileURLWithPath: "/tmp/movie.mp4")
        #expect(source.blocker(in: presentation()) == nil)
        #expect(source.summary(displays: [], windows: []) == "movie.mp4")

        let windows = [WindowOption(id: 5, app: "Keynote", title: "Plan")]
        source.kind = .window
        #expect(source.blocker(in: presentation(windows: windows)) == Copy.chooseWindowReason)
        source.windowID = 9
        #expect(source.blocker(in: presentation(windows: windows)) == Copy.windowGone)
        source.windowID = 5
        #expect(source.blocker(in: presentation(windows: windows)) == nil)
        #expect(source.summary(displays: [], windows: windows) == "Keynote")

        source.kind = .url
        #expect(source.blocker(in: presentation()) == Copy.enterAddress)
        source.address = "nope"
        #expect(source.blocker(in: presentation()) == Copy.addressInvalid)
        source.address = "https://example.com/a.mp4"
        #expect(source.blocker(in: presentation()) == nil)
        #expect(source.summary(displays: [], windows: []) == "example.com")
    }

    @Test func aMissingDisplaySelectionFallsBackToTheMainDisplay() {
        let displays = [
            DisplayOption(id: 7, name: "Studio Display", width: 5120, height: 2880),
            DisplayOption(id: CGMainDisplayID(), name: "Built-in Display", width: 3024, height: 1964),
        ]
        let source = SourceModel(kind: .screen)
        #expect(source.displayID == nil)
        #expect(source.effectiveDisplayID(displays) == CGMainDisplayID())
        #expect(source.summary(displays: displays, windows: []) == "Built-in Display")
        source.displayID = 7
        #expect(source.effectiveDisplayID(displays) == 7)
        source.displayID = 99
        #expect(source.effectiveDisplayID(displays) == CGMainDisplayID())
        #expect(source.effectiveDisplayID([DisplayOption(id: 3, name: "Only", width: 1, height: 1)]) == 3)
        #expect(source.effectiveDisplayID([]) == nil)
    }

    @Test func noDisplayAtAllExplainsWhyCastIsOff() {
        let source = SourceModel(kind: .screen)
        #expect(source.blocker(in: presentation(displays: [])) == Copy.noDisplay)
    }

    @Test(arguments: [PermissionState.unknown, .denied])
    func screenRecordingOffRoutesLiveCastsToThePicker(state: PermissionState) {
        for kind in [SourceKind.screen, .window] {
            let source = SourceModel(kind: kind)
            #expect(source.usesPicker(presentation(screenRecording: state)))
            #expect(source.blocker(in: presentation(screenRecording: state)) == nil)
            #expect(source.blocker(in: presentation(screenRecording: state, picker: false)) == Copy.needsScreenRecording)
        }
        let file = SourceModel(kind: .file)
        #expect(!file.usesPicker(presentation(screenRecording: state)))
    }

    @Test func everyBlockedStateHasAReasonAndNoReasonMeansCastWorks() {
        let source = SourceModel(kind: .window)
        let reasons = [
            source.blocker(in: presentation()),
            { source.kind = .file; return source.blocker(in: presentation()) }(),
            { source.kind = .url; return source.blocker(in: presentation()) }(),
            { source.kind = .screen; return source.blocker(in: presentation(displays: [])) }(),
        ]
        #expect(reasons.allSatisfy { $0?.hasSuffix(".") == true })
        #expect(Set(reasons.compactMap { $0 }).count == 4)
    }

    @Test func theSystemPickerNeedsNoChosenItem() {
        let source = SourceModel(kind: .window)
        #expect(source.blocker(in: presentation()) != nil)
        source.usesSystemPicker = true
        #expect(source.blocker(in: presentation()) == nil)
        #expect(source.summary(displays: [], windows: []) == "System Picker")
        #expect(source.choice(for: 4) == .systemPicker)
        source.usesSystemPicker = false
        #expect(source.choice(for: 4) == .item(4))
        #expect(source.choice(for: nil) == nil)
    }

    @Test func aCastErrorIsShownForEverySourceKind() {
        let source = SourceModel(kind: .file)
        #expect(source.visibleMessage == nil)
        source.castError = Copy.chooseFileReason
        #expect(source.visibleMessage == Copy.chooseFileReason)
        source.kind = .url
        source.address = "nope"
        #expect(source.visibleMessage == Copy.addressInvalid)
    }

    @Test func castErrorShowsUnderTheAddress() {
        let source = SourceModel(kind: .url)
        source.address = "https://example.com/a.mp4"
        #expect(source.addressMessage == nil)
        source.castError = "No"
        #expect(source.addressMessage == "No")
        source.address = "nope"
        #expect(source.addressMessage == Copy.addressInvalid)
    }

    @Test func screenSummaryNamesTheSelectedDisplay() {
        let source = SourceModel(kind: .screen)
        let displays = [DisplayOption(id: 1, name: "Display 1", width: 100, height: 50), DisplayOption(id: 2, name: "Display 2", width: 100, height: 50)]
        source.displayID = 2
        #expect(source.summary(displays: displays, windows: []) == "Display 2")
    }
}

struct MediaDropTests {
    @Test(arguments: [
        ("/Users/a/Movies/clip.mov", true),
        ("/Users/a/Music/song.mp3", true),
        ("/Users/a/Movies/clip.MP4", true),
        ("/Users/a/Documents/notes.txt", false),
        ("/Users/a/Pictures/photo.png", false),
        ("/Users/a/Movies/noextension", false),
    ])
    func acceptsOnlyAudioAndVideoFiles(path: String, accepted: Bool) {
        #expect(MediaDrop.accepts(URL(fileURLWithPath: path)) == accepted)
    }

    @Test func webLinksAreNotFiles() throws {
        let link = try #require(URL(string: "https://example.com/clip.mp4"))
        #expect(!MediaDrop.accepts(link))
        let urls = [link, URL(fileURLWithPath: "/tmp/a.txt"), URL(fileURLWithPath: "/tmp/b.m4v")]
        #expect(MediaDrop.first(in: urls)?.lastPathComponent == "b.m4v")
    }
}
