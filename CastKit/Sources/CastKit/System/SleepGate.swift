import Foundation
import IOKit

/// Lets the app finish work, such as telling a device to stop, before the Mac goes to sleep.
protocol SleepGate: Sendable {
    func install(_ beforeSleep: @escaping @Sendable () async -> Void)
}

final class PowerSleepGate: SleepGate, @unchecked Sendable {
    private static let canSystemSleep: UInt32 = 0xE000_0270
    private static let systemWillSleep: UInt32 = 0xE000_0280
    /// Sleep waits for the answer, so the wait is capped well under the system's own limit.
    static let waitLimit: Double = 4

    private let queue = DispatchQueue(label: "app.cast.sleepgate")
    private var handler: (@Sendable () async -> Void)?
    private var rootPort: io_connect_t = 0
    private var port: IONotificationPortRef?
    private var notifier: io_object_t = 0

    func install(_ beforeSleep: @escaping @Sendable () async -> Void) {
        queue.sync {
            handler = beforeSleep
            guard rootPort == 0 else { return }
            let callback: IOServiceInterestCallback = { refcon, _, type, argument in
                guard let refcon else { return }
                Unmanaged<PowerSleepGate>.fromOpaque(refcon).takeUnretainedValue().receive(type, argument)
            }
            rootPort = IORegisterForSystemPower(Unmanaged.passUnretained(self).toOpaque(), &port, callback, &notifier)
            if rootPort != 0, let port { IONotificationPortSetDispatchQueue(port, queue) }
        }
    }

    private func receive(_ type: UInt32, _ argument: UnsafeMutableRawPointer?) {
        let acknowledgement = Int(bitPattern: argument)
        let root = rootPort
        switch type {
        case Self.canSystemSleep:
            IOAllowPowerChange(root, acknowledgement)
        case Self.systemWillSleep:
            let handler = self.handler
            Task.detached {
                if let handler { await boundedAwait(Self.waitLimit) { await handler() } }
                IOAllowPowerChange(root, acknowledgement)
            }
        default:
            break
        }
    }

    deinit {
        if notifier != 0 { IODeregisterForSystemPower(&notifier) }
        if rootPort != 0 { IOServiceClose(rootPort) }
        if let port { IONotificationPortDestroy(port) }
    }
}
