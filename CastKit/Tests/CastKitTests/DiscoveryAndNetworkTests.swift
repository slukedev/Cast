@testable import CastKit
import Foundation
import Testing

struct DeviceRegistryTests {
    private func device(_ id: String, _ name: String) -> CastDeviceInfo {
        CastDeviceInfo(id: id, name: name, model: "Chromecast", host: "10.0.0.1")
    }

    @Test func aDeviceStaysListedWhileAnySourceStillSeesIt() {
        var registry = DeviceRegistry()
        registry.found(device("a", "TV"), instance: "rust:1")
        registry.found(device("a", "TV"), instance: "bonjour:1")
        let afterFirst = registry.lost(instance: "rust:1")
        #expect(!afterFirst)
        #expect(registry.devices.count == 1)
        let afterSecond = registry.lost(instance: "bonjour:1")
        #expect(afterSecond)
        #expect(registry.devices.isEmpty)
        let again = registry.lost(instance: "bonjour:1")
        #expect(!again)
    }

    @Test func devicesSortNaturally() {
        var registry = DeviceRegistry()
        registry.found(device("a", "Room 10"), instance: "1")
        registry.found(device("b", "Room 2"), instance: "2")
        #expect(registry.devices.map(\.name) == ["Room 2", "Room 10"])
    }

    @Test func updatedNamesReplaceOldOnes() {
        var registry = DeviceRegistry()
        registry.found(device("a", "Old"), instance: "1")
        registry.found(device("a", "New"), instance: "1")
        #expect(registry.devices.map(\.name) == ["New"])
    }
}

struct NetworkPolicyTests {
    private let wifi = NetworkStatus(isSatisfied: true, signature: "wifi-en0")
    private let wired = NetworkStatus(isSatisfied: true, signature: "wiredEthernet-en5")
    private let offline = NetworkStatus(isSatisfied: false, signature: "none")

    @Test func policyDecidesWhatToDoWhenTheRouteChanges() {
        #expect(NetworkPolicy.action(from: nil, to: wifi) == .none)
        #expect(NetworkPolicy.action(from: wifi, to: wifi) == .none)
        #expect(NetworkPolicy.action(from: wifi, to: offline) == .none)
        #expect(NetworkPolicy.action(from: offline, to: wifi) == .recover)
        #expect(NetworkPolicy.action(from: wifi, to: wired) == .recover)
    }
}

struct BoundedAwaitTests {
    @Test func returnsWhenTheOperationFinishes() async {
        let started = ContinuousClock.now
        await boundedAwait(5) { try? await Task.sleep(for: .milliseconds(10)) }
        #expect(ContinuousClock.now - started < .seconds(1))
    }

    @Test func givesUpOnAnOperationThatNeverReturns() async {
        let started = ContinuousClock.now
        await boundedAwait(0.05) { try? await Task.sleep(for: .seconds(30)) }
        #expect(ContinuousClock.now - started < .seconds(2))
    }
}
