@testable import CastKit
import Foundation
import Testing

struct SharedStoreTests {
    private func makeStore() -> (CastSharedStore, String) {
        let suite = "cast.tests.\(UUID().uuidString)"
        return (CastSharedStore(suiteName: suite), suite)
    }

    @Test func snapshotRoundTrips() {
        let (store, suite) = makeStore()
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        let snapshot = CastSnapshot(
            devices: [CastDeviceInfo(id: "a", name: "TV", model: "Chromecast", host: "192.168.1.2")],
            phase: .casting(deviceName: "TV", paused: false, buffering: false),
            volume: 0.4
        )
        store.save(snapshot)
        #expect(store.snapshot() == snapshot)
    }

    @Test func muteTravelsWithTheSnapshot() {
        let (store, suite) = makeStore()
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        let snapshot = CastSnapshot(devices: [], phase: .casting(deviceName: "TV", paused: false, buffering: false), volume: 0.4, muted: true)
        store.save(snapshot)
        #expect(store.snapshot().muted)
        #expect(store.snapshot().volume == 0.4)
        #expect(CastSnapshot.empty.muted == false)
    }

    @Test func aSnapshotWrittenBeforeMuteExistedIsStillRead() throws {
        let (store, suite) = makeStore()
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        let current = CastSnapshot(devices: [], phase: .idle, volume: 0.7)
        var object = try #require(JSONSerialization.jsonObject(with: JSONEncoder().encode(current)) as? [String: Any])
        object["muted"] = nil
        let defaults = try #require(UserDefaults(suiteName: suite))
        defaults.set(try JSONSerialization.data(withJSONObject: object), forKey: CastSharedStore.snapshotKey)
        let read = store.snapshot()
        #expect(read.volume == 0.7)
        #expect(!read.muted)
    }

    @Test func emptyWhenNothingSaved() {
        let (store, _) = makeStore()
        #expect(store.snapshot() == .empty)
    }

    @Test func commandsAreConsumedOnce() {
        let (store, suite) = makeStore()
        defer { UserDefaults().removePersistentDomain(forName: suite) }
        store.send(.cast(deviceID: "a"))
        #expect(store.takeCommand() == .cast(deviceID: "a"))
        #expect(store.takeCommand() == nil)
    }
}
