import Foundation
import IOKit.pwr_mgt

/// Holds the Mac awake for as long as a cast needs it. Released on `release()` and when it deinitializes.
protocol SleepAssertion: AnyObject, Sendable {
    func hold(reason: String, includingDisplay: Bool)
    func release()
}

final class PowerAssertion: SleepAssertion, @unchecked Sendable {
    private let lock = NSLock()
    private var identifier: IOPMAssertionID = 0
    private var held = false

    func hold(reason: String, includingDisplay: Bool) {
        release()
        let type = includingDisplay ? kIOPMAssertionTypePreventUserIdleDisplaySleep : kIOPMAssertionTypePreventUserIdleSystemSleep
        var id: IOPMAssertionID = 0
        let result = IOPMAssertionCreateWithName(type as CFString, IOPMAssertionLevel(kIOPMAssertionLevelOn), reason as CFString, &id)
        guard result == kIOReturnSuccess else { return }
        lock.withLock {
            identifier = id
            held = true
        }
    }

    func release() {
        let id: IOPMAssertionID? = lock.withLock {
            defer { held = false }
            return held ? identifier : nil
        }
        if let id { IOPMAssertionRelease(id) }
    }

    deinit { release() }
}
