import Foundation

/// Calls `handler` on the main actor whenever another process posts a command.
@MainActor
public final class CommandObserver {
    private let store: CastSharedStore
    private let handler: @MainActor (CastCommand) -> Void

    public init(store: CastSharedStore = CastSharedStore(), handler: @escaping @MainActor (CastCommand) -> Void) {
        self.store = store
        self.handler = handler
        let callback: CFNotificationCallback = { _, observer, _, _, _ in
            guard let observer else { return }
            let me = Unmanaged<CommandObserver>.fromOpaque(observer).takeUnretainedValue()
            DispatchQueue.main.async { MainActor.assumeIsolated { me.drain() } }
        }
        CFNotificationCenterAddObserver(
            CFNotificationCenterGetDarwinNotifyCenter(),
            Unmanaged.passUnretained(self).toOpaque(), callback,
            CastSharedStore.darwinName as CFString, nil, .deliverImmediately
        )
    }

    deinit {
        CFNotificationCenterRemoveEveryObserver(
            CFNotificationCenterGetDarwinNotifyCenter(), Unmanaged.passUnretained(self).toOpaque()
        )
    }

    public func drain() {
        while let command = store.takeCommand() { handler(command) }
    }
}
