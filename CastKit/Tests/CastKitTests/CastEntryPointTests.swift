@testable import CastKit
import Foundation
import Testing
import os

@MainActor
struct CastEntryPointTests {
    @Test func noDisplayMakesTheCastFailVisibly() async {
        let controller = CastController(environment: Fixture.bare())
        await controller.castScreen(to: testDevice)
        #expect(controller.phase == .failed(.capture, deviceName: testDevice.name))
    }

    @Test func aFailingDisplayListDoesNotLeaveTheStateIdle() async {
        var environment = Fixture.bare()
        environment.listDisplays = { throw CaptureError.permissionDenied }
        let controller = CastController(environment: environment)
        await controller.castScreen(to: testDevice)
        #expect(controller.phase == .failed(.capture, deviceName: testDevice.name))
    }

    @Test func deniedPermissionOffersThePickerBeforeGivingUp() async {
        let offered = OSAllocatedUnfairLock(initialState: 0)
        let requested = OSAllocatedUnfairLock(initialState: 0)
        var environment = Fixture.bare()
        environment.permissionGranted = { false }
        environment.requestPermission = { requested.withLock { $0 += 1 } }
        environment.pickContent = {
            offered.withLock { $0 += 1 }
            return nil
        }
        let controller = CastController(environment: environment)
        await controller.castScreen(to: testDevice)
        #expect(offered.withLock { $0 } == 1)
        #expect(requested.withLock { $0 } == 1)
        #expect(controller.phase == .failed(.permissionDenied, deviceName: testDevice.name))
    }

    @Test func theConnectingStateShowsBeforeDisplaysAreListed() async {
        var environment = Fixture.bare()
        let gate = AsyncGate()
        environment.listDisplays = {
            await gate.wait()
            return []
        }
        let controller = CastController(environment: environment)
        let task = Task { await controller.castScreen(to: testDevice) }
        #expect(await eventually { controller.phase == .connecting(deviceName: testDevice.name) })
        gate.open()
        await task.value
        #expect(controller.phase == .failed(.capture, deviceName: testDevice.name))
    }
}

private final class AsyncGate: @unchecked Sendable {
    private let lock = OSAllocatedUnfairLock(initialState: (open: false, waiters: [CheckedContinuation<Void, Never>]()))

    func wait() async {
        await withCheckedContinuation { continuation in
            let resumeNow = lock.withLock { state -> Bool in
                if state.open { return true }
                state.waiters.append(continuation)
                return false
            }
            if resumeNow { continuation.resume() }
        }
    }

    func open() {
        let waiters = lock.withLock { state -> [CheckedContinuation<Void, Never>] in
            state.open = true
            defer { state.waiters = [] }
            return state.waiters
        }
        for waiter in waiters { waiter.resume() }
    }
}
