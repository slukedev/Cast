@testable import CastKit
import CastCore
import Testing

struct CastPhaseTests {
    @Test(arguments: [
        (CastState.playing, CastPhase.casting(deviceName: "TV", paused: false, buffering: false)),
        (.buffering, .casting(deviceName: "TV", paused: false, buffering: true)),
        (.paused, .casting(deviceName: "TV", paused: true, buffering: false)),
        (.launching, .connecting(deviceName: "TV")),
        (.stopped, .idle),
    ])
    func mapsCoreStates(state: CastState, expected: CastPhase) {
        #expect(CastPhase.from(state, deviceName: "TV") == expected)
    }

    @Test func mapsFailureReasons() {
        let phase = CastPhase.from(.failed(reason: .busy, detail: "x"), deviceName: "TV")
        #expect(phase == .failed(.busy, deviceName: "TV"))
    }

    @Test func onlyConnectingAndCastingAreActive() {
        #expect(CastPhase.connecting(deviceName: "TV").isActive)
        #expect(!CastPhase.failed(.busy, deviceName: nil).isActive)
    }
}
