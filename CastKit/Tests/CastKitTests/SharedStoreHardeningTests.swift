@testable import CastKit
import Foundation
import Testing

struct SharedStoreHardeningTests {
    private func makeStore() -> CastSharedStore {
        CastSharedStore(suiteName: "cast.tests.\(UUID().uuidString)")
    }

    @Test func aSnapshotFromAProcessThatIsGoneIsNotShown() throws {
        let store = makeStore()
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/true")
        try process.run()
        process.waitUntilExit()
        store.save(CastSnapshot(devices: [], phase: .casting(deviceName: "TV", paused: false, buffering: false), volume: 1, pid: process.processIdentifier))
        #expect(store.snapshot() == .empty)
    }

    @Test func aSnapshotFromARunningProcessIsShown() {
        let store = makeStore()
        let snapshot = CastSnapshot(devices: [], phase: .connecting(deviceName: "TV"), volume: 1)
        store.save(snapshot)
        #expect(store.snapshot() == snapshot)
    }

    @Test(arguments: [
        CastCommand.castFile(URL(string: "ftp://example.com/a.mov")!, deviceID: nil),
        .castFile(URL(string: "javascript:alert(1)")!, deviceID: nil),
        .cast(deviceID: ""),
        .cast(deviceID: String(repeating: "a", count: 300)),
    ])
    func hostileCommandsAreDropped(command: CastCommand) {
        let store = makeStore()
        store.send(command)
        #expect(store.takeCommand() == nil)
    }

    @Test func expectedCommandsStillArrive() throws {
        let store = makeStore()
        let file = CastCommand.castFile(URL(fileURLWithPath: "/tmp/a.mp4"), deviceID: "tv")
        store.send(file)
        #expect(store.takeCommand() == file)
        let link = CastCommand.castFile(try #require(URL(string: "https://example.com/a.mp4")), deviceID: nil)
        store.send(link)
        #expect(store.takeCommand() == link)
        #expect(store.takeCommand() == nil)
    }

    @Test func pinsAreCounted() {
        let suite = "cast.tests.\(UUID().uuidString)"
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        let pins = PinStore(suiteName: suite)
        #expect(pins.count == 0)
        pins.save(Data([1]), for: "a")
        pins.save(Data([2]), for: "b")
        pins.save(Data([3]), for: "a")
        #expect(pins.count == 2)
        pins.forget("a")
        #expect(pins.count == 1)
        pins.forgetAll()
        #expect(pins.count == 0)
    }
}
