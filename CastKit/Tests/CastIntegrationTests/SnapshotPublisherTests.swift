import CastIntegration
import CastKit
import Foundation
import Testing

struct SnapshotPublisherTests {
    private func makeStore() -> CastSharedStore {
        CastSharedStore(suiteName: "cast.tests.\(UUID().uuidString)")
    }

    @Test func savesChangedSnapshot() {
        let store = makeStore()
        let publisher = SnapshotPublisher(store: store)
        let snapshot = CastSnapshot(devices: [], phase: .connecting(deviceName: "TV"), volume: 0.5)
        publisher.publish(snapshot)
        #expect(store.snapshot() == snapshot)
    }

    @Test func volumeOnlyChangeIsStillSaved() {
        let store = makeStore()
        let publisher = SnapshotPublisher(store: store)
        publisher.publish(CastSnapshot(devices: [], phase: .idle, volume: 1))
        publisher.publish(CastSnapshot(devices: [], phase: .idle, volume: 0.25))
        #expect(store.snapshot().volume == 0.25)
    }
}
