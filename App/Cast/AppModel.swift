import AppIntents
import AppKit
import CastIntegration
import CastKit
import CoreSpotlight
import Observation

@MainActor
final class AppModel {
    static let shared = AppModel()

    let controller = CastController()
    private let notifier = FailureNotifier()
    private lazy var publisher = SnapshotPublisher(store: AppGroup.store)
    private lazy var services = ServicesProvider { [weak self] command in self?.dispatch(command) }
    private var nowPlaying: NowPlayingBridge?
    private var hotKey: GlobalHotKey?
    private var observer: CommandObserver?
    private var handoff: NSUserActivity?
    private var handoffDeviceID: String?
    private var pending: Task<Void, Never>?
    private var indexedDeviceIDs: Set<String> = []
    private var defaultsObserver: (any NSObjectProtocol)?
    private var appliedShortcut: ShortcutSetting?

    private struct ShortcutSetting: Equatable {
        var enabled: Bool
        var combo: GlobalHotKey.Combo
    }

    private enum Key {
        static let shortcut = "globalShortcutEnabled"
        static let notify = "notifyOnFailure"
        static let lastDevice = "lastDeviceID"
        static let onboarded = "onboardingComplete"
        static let resume = "resumeAfterWake"
        static let keepAwake = "keepAwakeWhileCasting"
        static let quality = "defaultQuality"
    }

    func start() {
        CastBridge.localHandler = { [weak self] command in self?.dispatch(command) }
        controller.onSnapshot = { [weak self] snapshot in self?.publish(snapshot) }
        nowPlaying = NowPlayingBridge(controller: controller)
        observer = CommandObserver(store: AppGroup.store) { [weak self] command in self?.dispatch(command) }
        hotKey = GlobalHotKey { [weak self] in self?.toggleFromShortcut() }
        applySettings()
        defaultsObserver = NotificationCenter.default.addObserver(forName: UserDefaults.didChangeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.applySettings() }
        }
        services.register()
        if UserDefaults.standard.bool(forKey: Key.onboarded) { controller.startDiscovery() }
        observer?.drain()
        observePhase()
    }

    func stop() {
        pending?.cancel()
        controller.stopDiscovery()
    }

    /// Runs a command now, or as soon as its device has been discovered. Commands from an app that was
    /// launched by an intent or the share sheet arrive before discovery has found anything.
    func dispatch(_ command: CastCommand) {
        let wanted: String?
        switch command {
        case .cast(let id): wanted = id
        case .castFile(_, let id): wanted = id ?? ""
        case .stop:
            pending?.cancel()
            controller.handle(command)
            return
        case .setVolume:
            controller.handle(command)
            return
        }
        pending?.cancel()
        if Self.has(wanted, in: controller.devices) {
            controller.handle(command)
            return
        }
        let controller = controller
        pending = Task {
            let ready = await withTaskGroup(of: Bool.self) { group in
                group.addTask {
                    for await devices in Observations({ @MainActor in controller.devices }) where Self.has(wanted, in: devices) { return true }
                    return false
                }
                group.addTask {
                    try? await Task.sleep(for: .seconds(20))
                    return false
                }
                let first = await group.next() ?? false
                group.cancelAll()
                return first
            }
            guard ready, !Task.isCancelled else { return }
            controller.handle(command)
        }
    }

    nonisolated private static func has(_ id: String?, in devices: [CastDeviceInfo]) -> Bool {
        guard let id else { return true }
        return id.isEmpty ? !devices.isEmpty : devices.contains { $0.id == id }
    }

    private func publish(_ snapshot: CastSnapshot) {
        publisher.publish(snapshot)
        let ids = Set(snapshot.devices.map(\.id))
        guard ids != indexedDeviceIDs else { return }
        let gone = indexedDeviceIDs.subtracting(ids)
        indexedDeviceIDs = ids
        KnownDevices.remember(snapshot.devices)
        CastShortcuts.updateAppShortcutParameters()
        let entities = snapshot.devices.map(DeviceEntity.init)
        Task {
            let index = CSSearchableIndex.default()
            if !gone.isEmpty { try? await index.deleteAppEntities(identifiedBy: Array(gone), ofType: DeviceEntity.self) }
            if !entities.isEmpty { try? await index.indexAppEntities(entities) }
        }
    }

    private func applySettings() {
        let defaults = UserDefaults.standard
        controller.resumesAfterWake = defaults.bool(forKey: Key.resume)
        controller.keepsAwake = defaults.object(forKey: Key.keepAwake) as? Bool ?? true
        controller.quality = CastQuality(rawValue: defaults.string(forKey: Key.quality) ?? "") ?? .automatic
        let setting = ShortcutSetting(enabled: defaults.object(forKey: Key.shortcut) as? Bool ?? true, combo: .stored(in: defaults))
        guard setting != appliedShortcut else { return }
        appliedShortcut = setting
        var registered = true
        if setting.enabled { registered = hotKey?.register(setting.combo) ?? true } else { hotKey?.unregister() }
        defaults.set(!registered, forKey: GlobalHotKey.Combo.Key.failed)
    }

    private func observePhase() {
        withObservationTracking {
            _ = controller.phase
        } onChange: { [weak self] in
            Task { @MainActor in
                guard let self else { return }
                self.nowPlaying?.update()
                self.updateHandoff()
                if let id = self.controller.activeDevice?.id, self.controller.phase.isActive {
                    UserDefaults.standard.set(id, forKey: Key.lastDevice)
                }
                if UserDefaults.standard.object(forKey: Key.notify) as? Bool ?? true {
                    self.notifier.notify(for: self.controller.phase, appIsActive: NSApp.isActive)
                }
                self.observePhase()
            }
        }
    }

    private func updateHandoff() {
        guard controller.phase.isCasting else {
            handoff?.invalidate()
            handoff = nil
            handoffDeviceID = nil
            return
        }
        let id = controller.activeDevice?.id
        guard handoff == nil || handoffDeviceID != id else { return }
        handoff?.invalidate()
        handoffDeviceID = id
        handoff = HandoffActivity.make(for: controller.phase, deviceID: id)
        handoff?.becomeCurrent()
    }

    private func toggleFromShortcut() {
        if controller.phase.isActive {
            controller.handle(.stop)
            return
        }
        let last = UserDefaults.standard.string(forKey: Key.lastDevice)
        let device = controller.devices.first { $0.id == last } ?? controller.devices.first
        if let device { controller.handle(.cast(deviceID: device.id)) }
    }
}

private extension CastPhase {
    var isCasting: Bool {
        if case .casting = self { true } else { false }
    }
}
