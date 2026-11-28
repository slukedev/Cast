import CastIntegration
import CastKit
import Testing

struct HandoffActivityTests {
    @Test func advertisesOnlyWhileCasting() {
        #expect(HandoffActivity.make(for: .idle, deviceID: nil) == nil)
        #expect(HandoffActivity.make(for: .connecting(deviceName: "TV"), deviceID: "a") == nil)
        #expect(HandoffActivity.make(for: .failed(.unreachable, deviceName: "TV"), deviceID: "a") == nil)
    }

    @Test func carriesDeviceIDAndTitle() throws {
        let activity = try #require(HandoffActivity.make(for: .casting(deviceName: "Den", paused: false, buffering: false), deviceID: "abc"))
        #expect(activity.activityType == HandoffActivity.type)
        #expect(activity.title == "Casting to Den")
        #expect(activity.isEligibleForHandoff)
        #expect(HandoffActivity.deviceID(from: activity) == "abc")
    }

    @Test func missingDeviceIDReadsAsNil() throws {
        let activity = try #require(HandoffActivity.make(for: .casting(deviceName: "Den", paused: true, buffering: false), deviceID: nil))
        #expect(HandoffActivity.deviceID(from: activity) == nil)
    }
}
