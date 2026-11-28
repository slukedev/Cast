import CastKit
import WidgetKit
import os

/// Saves state for the extensions and asks Control Center to redraw the control.
/// Volume changes are saved but do not reload the control, which does not show volume. Mute does reload it.
public final class SnapshotPublisher: Sendable {
    private let store: CastSharedStore
    private let last = OSAllocatedUnfairLock<CastSnapshot?>(initialState: nil)

    public init(store: CastSharedStore = CastSharedStore()) {
        self.store = store
    }

    public func publish(_ snapshot: CastSnapshot) {
        let previous = last.withLock { last in
            defer { last = snapshot }
            return last
        } ?? store.snapshot()
        guard previous != snapshot else { return }
        store.save(snapshot)
        guard previous.phase != snapshot.phase || previous.devices != snapshot.devices || previous.muted != snapshot.muted else { return }
        ControlCenter.shared.reloadControls(ofKind: CastSharedStore.controlKind)
    }
}
