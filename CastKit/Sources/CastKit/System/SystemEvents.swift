import AppKit
@preconcurrency import Foundation
import Network

enum SystemEvent: Sendable, Equatable {
    case willSleep
    case didWake
    case screensDidSleep
    case screensDidWake
    case displayConfigurationChanged
}

protocol SystemEventSource: Sendable {
    func events() -> AsyncStream<SystemEvent>
}

private final class RemovableObservers: @unchecked Sendable {
    private let items: [(NotificationCenter, any NSObjectProtocol)]
    init(_ items: [(NotificationCenter, any NSObjectProtocol)]) { self.items = items }
    func removeAll() { for (center, token) in items { center.removeObserver(token) } }
}

struct WorkspaceSystemEvents: SystemEventSource {
    func events() -> AsyncStream<SystemEvent> {
        AsyncStream(bufferingPolicy: .bufferingNewest(16)) { continuation in
            let workspace = NSWorkspace.shared.notificationCenter
            let center = NotificationCenter.default
            let pairs: [(NotificationCenter, Notification.Name, SystemEvent)] = [
                (workspace, NSWorkspace.willSleepNotification, .willSleep),
                (workspace, NSWorkspace.didWakeNotification, .didWake),
                (workspace, NSWorkspace.screensDidSleepNotification, .screensDidSleep),
                (workspace, NSWorkspace.screensDidWakeNotification, .screensDidWake),
                (center, NSApplication.didChangeScreenParametersNotification, .displayConfigurationChanged),
            ]
            let tokens = RemovableObservers(pairs.map { source, name, event in
                (source, source.addObserver(forName: name, object: nil, queue: nil) { _ in continuation.yield(event) })
            })
            continuation.onTermination = { _ in tokens.removeAll() }
        }
    }
}

struct NetworkStatus: Sendable, Equatable {
    var isSatisfied: Bool
    /// The preferred interface. A change means the route to the device may have changed.
    var signature: String
}

protocol NetworkMonitoring: Sendable {
    func updates() -> AsyncStream<NetworkStatus>
}

struct PathNetworkMonitor: NetworkMonitoring {
    func updates() -> AsyncStream<NetworkStatus> {
        AsyncStream(bufferingPolicy: .bufferingNewest(4)) { continuation in
            let monitor = NWPathMonitor()
            monitor.pathUpdateHandler = { path in
                let primary = path.availableInterfaces.first.map { "\($0.type)-\($0.name)" } ?? "none"
                continuation.yield(NetworkStatus(isSatisfied: path.status == .satisfied, signature: primary))
            }
            continuation.onTermination = { _ in monitor.cancel() }
            monitor.start(queue: DispatchQueue(label: "app.cast.network.path"))
        }
    }
}

enum NetworkAction: Equatable {
    case none
    /// Re-browse, and rebuild an active screen cast, because the route to the device changed.
    case recover
}

enum NetworkPolicy {
    /// Losing the network needs no action: the core's heartbeat and backoff handle it. Getting it back,
    /// or moving to another interface, invalidates the media server's bound address.
    static func action(from old: NetworkStatus?, to new: NetworkStatus) -> NetworkAction {
        guard new.isSatisfied else { return .none }
        guard let old else { return .none }
        if !old.isSatisfied || old.signature != new.signature { return .recover }
        return .none
    }
}
