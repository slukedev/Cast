import AppKit
import CoreGraphics
import Foundation
import Observation
import UniformTypeIdentifiers
@preconcurrency import CastCore

/// Everything the controller touches outside itself, so tests can run it against fakes.
struct ControllerEnvironment {
    var backend: any LiveBackend
    var pipeline: PipelineDependencies
    var pins: PinStore
    var permissionGranted: @Sendable () -> Bool
    var requestPermission: @Sendable () -> Void
    var listDisplays: @Sendable () async throws -> [DisplayChoice]
    var listWindows: @Sendable () async throws -> [WindowChoice]
    var pickContent: @MainActor () async -> PickedContent?
    var systemEvents: (any SystemEventSource)?
    var network: (any NetworkMonitoring)?
    var observesTermination: Bool
    var makeBonjour: @Sendable () -> any DiscoveryProvider
    var bonjourFallbackDelay: TimeInterval = 6
    /// mDNS has no end-of-search signal. A search that finds nothing for this long is reported as settled (`.ready`),
    /// which is when the interface may say no device was found. It is longer than `bonjourFallbackDelay` so the
    /// fallback browser and its permission check get a chance to report first.
    var searchWindow: TimeInterval = 10
    var sleepGate: (any SleepGate)?
    var makeSleepAssertion: @Sendable () -> any SleepAssertion = { PowerAssertion() }
    var networkDebounce: TimeInterval = 0.5
    var wakeResumeDelay: TimeInterval = 3
    /// Slider ticks are merged into one send per interval, in order.
    var volumeInterval: TimeInterval = 0.08

    @MainActor static func live() -> ControllerEnvironment {
        let backend = RustBackend()
        let picker = ContentPicker()
        return ControllerEnvironment(
            backend: backend, pipeline: .live(backend: backend), pins: PinStore(),
            permissionGranted: { ScreenRecordingPermission.isGranted },
            requestPermission: { ScreenRecordingPermission.request() },
            listDisplays: { try await ScreenCaptureSource.displays() },
            listWindows: { try await ScreenCaptureSource.windows() },
            pickContent: { await picker.pick() },
            systemEvents: WorkspaceSystemEvents(), network: PathNetworkMonitor(), observesTermination: true,
            makeBonjour: { BonjourDiscovery() },
            sleepGate: PowerSleepGate()
        )
    }
}

private final class ObserverToken: @unchecked Sendable {
    private let token: any NSObjectProtocol
    init(_ token: any NSObjectProtocol) { self.token = token }
    deinit { NotificationCenter.default.removeObserver(token) }
}

private enum CastRequest {
    case screen(CaptureTarget?)
    case file(URL)
    case url(URL, contentType: String?)
}

/// UI state and cheap orchestration only. Capture, encoding, the Rust boundary and restarts live in
/// `LivePipeline`; awaiting it never blocks the main thread.
@MainActor
@Observable
public final class CastController {
    public enum DiscoveryState: Equatable {
        /// Discovery has not been started, so nothing has asked for Local Network access yet.
        case idle
        /// Looking, with no verdict yet.
        case searching
        /// Settled: a device was found, or the search window ended without an access problem.
        case ready
        case localNetworkDenied
    }

    public private(set) var devices: [CastDeviceInfo] = []
    public private(set) var phase: CastPhase = .idle {
        didSet { if !phase.isActive { isMuted = false } }
    }
    public private(set) var discovery: DiscoveryState = .idle
    public private(set) var displays: [DisplayChoice] = []
    public private(set) var windows: [WindowChoice] = []
    public private(set) var volume: Double = 1
    /// Mute is separate from `volume`, so unmuting returns to the level the user had.
    public private(set) var isMuted = false
    public private(set) var activeDevice: CastDeviceInfo?
    /// Set when a device presented a different certificate than the one trusted before. Call `trustAgain(_:)` to accept it.
    public private(set) var untrustedDevice: CastDeviceInfo?
    public var selectedDisplayID: CGDirectDisplayID?

    /// Restart a screen cast that was ended by system sleep when the Mac wakes. Off by default: the device
    /// may not be reachable from wherever the Mac wakes up.
    @ObservationIgnored public var resumesAfterWake = false
    /// Quality of the next live cast. Changing it does not affect a cast that is already running.
    @ObservationIgnored public var quality = CastQuality.automatic
    /// Keeps the Mac awake while casting: the display for a screen or window cast, the Mac itself for a file.
    @ObservationIgnored public var keepsAwake = true {
        didSet { if keepsAwake != oldValue { updateAwake() } }
    }
    @ObservationIgnored public var onSnapshot: ((CastSnapshot) -> Void)?

    @ObservationIgnored private let env: ControllerEnvironment
    @ObservationIgnored private var registry = DeviceRegistry()
    @ObservationIgnored private var rust: (any DiscoveryProvider)?
    @ObservationIgnored private var bonjour: (any DiscoveryProvider)?
    @ObservationIgnored private var pipeline: LivePipeline?
    @ObservationIgnored private var fileStream: (any StreamSink)?
    @ObservationIgnored private var activeTarget: CaptureTarget?
    @ObservationIgnored private var pendingResume: (device: CastDeviceInfo, target: CaptureTarget)?
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var requestSerial = 0
    @ObservationIgnored private var sleepGateInstalled = false
    @ObservationIgnored private var pendingVolume: Float?
    @ObservationIgnored private var tasks: [String: Task<Void, Never>] = [:]
    @ObservationIgnored private var networkStatus: NetworkStatus?
    @ObservationIgnored private var lastRequest: (deviceID: String, request: CastRequest)?
    @ObservationIgnored private var terminationObserver: ObserverToken?
    @ObservationIgnored private var sleepAssertion: (any SleepAssertion)?
    @ObservationIgnored private var awakeMode: AwakeMode?

    private enum AwakeMode { case display, system }

    public init() {
        self.env = ControllerEnvironment.live()
    }

    init(environment: ControllerEnvironment) {
        self.env = environment
    }

    isolated deinit {
        for task in tasks.values { task.cancel() }
        sleepAssertion?.release()
    }

    var pinsForTesting: PinStore { env.pins }

    public var isPickerAvailable: Bool { ContentPicker.isAvailable }

    // MARK: Discovery

    public func startDiscovery() {
        discovery = .searching
        startMonitoring()
        stopProviders()
        beginSearchWindow()
        let rust = RustDiscovery(backend: env.backend)
        self.rust = rust
        do {
            try start(rust)
            tasks["bonjourFallback"]?.cancel()
            tasks["bonjourFallback"] = Task { [weak self, delay = env.bonjourFallbackDelay] in
                try? await Task.sleep(for: .seconds(delay))
                guard !Task.isCancelled else { return }
                self?.startBonjourIfEmpty()
            }
        } catch {
            startBonjour()
        }
    }

    public func refreshDiscovery() {
        guard rust != nil || bonjour != nil else { return }
        if devices.isEmpty, discovery == .ready || discovery == .searching {
            discovery = .searching
            beginSearchWindow()
        }
        rust?.refresh()
        bonjour?.refresh()
    }

    public func stopDiscovery() {
        tasks["bonjourFallback"]?.cancel()
        tasks["searchWindow"]?.cancel()
        stopProviders()
        discovery = .idle
    }

    private func beginSearchWindow() {
        tasks["searchWindow"]?.cancel()
        tasks["searchWindow"] = Task { [weak self, window = env.searchWindow] in
            try? await Task.sleep(for: .seconds(window))
            guard !Task.isCancelled, let self, self.discovery == .searching else { return }
            self.discovery = .ready
        }
    }

    private func stopProviders() {
        rust?.stop()
        bonjour?.stop()
        rust = nil
        bonjour = nil
    }

    private func start(_ provider: any DiscoveryProvider) throws {
        let name = provider.name
        try provider.start(
            found: { [weak self] device, instance in
                Task { @MainActor in self?.deviceFound(device, instance: "\(name):\(instance)") }
            },
            lost: { [weak self] instance in
                Task { @MainActor in self?.deviceLost(instance: "\(name):\(instance)") }
            },
            health: { [weak self] health in
                Task { @MainActor in self?.discoveryHealth(health, from: name) }
            }
        )
    }

    private func startBonjourIfEmpty() {
        guard registry.devices.isEmpty, bonjour == nil else { return }
        startBonjour()
    }

    private func startBonjour() {
        let provider = env.makeBonjour()
        bonjour = provider
        try? start(provider)
    }

    private func discoveryHealth(_ health: DiscoveryHealth, from source: String) {
        switch health {
        case .ready:
            if discovery == .localNetworkDenied {
                discovery = .searching
                beginSearchWindow()
            }
        case .denied:
            if devices.isEmpty { discovery = .localNetworkDenied }
        }
    }

    private func deviceFound(_ device: CastDeviceInfo, instance: String) {
        registry.found(device, instance: instance)
        updateDevices()
        if discovery == .searching || discovery == .localNetworkDenied { discovery = .ready }
    }

    private func deviceLost(instance: String) {
        guard registry.lost(instance: instance) else { return }
        updateDevices()
    }

    private func updateDevices() {
        let list = registry.devices
        guard list != devices else { return }
        devices = list
        publish()
    }

    // MARK: Displays and windows

    public func reloadDisplays() async {
        do {
            displays = try await env.listDisplays()
        } catch {
            displays = []
            CastLog.controller.error("listing displays failed: \(String(describing: error), privacy: .public)")
        }
        if selectedDisplayID == nil || !displays.contains(where: { $0.id == selectedDisplayID }) {
            selectedDisplayID = displays.first?.id
        }
    }

    public func reloadWindows() async {
        windows = (try? await env.listWindows()) ?? []
    }

    // MARK: Casting

    public func castScreen(to device: CastDeviceInfo) async {
        await startCast(to: device, target: nil)
    }

    public func castWindow(_ window: WindowChoice, to device: CastDeviceInfo) async {
        await startCast(to: device, target: .window(window.id))
    }

    /// Shows the system picker, then casts what the user chose. Returns without casting if they cancel.
    public func castPickedContent(to device: CastDeviceInfo) async {
        guard let picked = await env.pickContent() else {
            CastLog.controller.info("picker cancelled")
            return
        }
        await startCast(to: device, target: .picked(picked))
    }

    private func startCast(to device: CastDeviceInfo, target requested: CaptureTarget?) async {
        pendingResume = nil
        lastRequest = (device.id, .screen(requested))
        untrustedDevice = nil
        requestSerial += 1
        let serial = requestSerial
        CastLog.controller.info("cast requested target=\(requested.map(CastLog.describe) ?? "default", privacy: .public) permission=\(self.env.permissionGranted(), privacy: .public)")
        await stopInternal()
        guard serial == requestSerial else { return }
        generation += 1
        let gen = generation

        var target = requested
        if requested?.needsScreenRecordingGrant ?? true, !env.permissionGranted() {
            env.requestPermission()
            CastLog.controller.error("screen recording not granted, falling back to the system picker")
            guard let picked = await env.pickContent() else {
                guard gen == generation else { return }
                CastLog.controller.error("picker cancelled or unavailable after permission denial")
                set(.failed(.permissionDenied, deviceName: device.name))
                return
            }
            guard gen == generation else { return }
            target = .picked(picked)
        }
        set(.connecting(deviceName: device.name))
        if target == nil {
            if displays.isEmpty { await reloadDisplays() }
            guard gen == generation else { return }
            target = selectedDisplayID.map(CaptureTarget.display)
        }
        guard let target else {
            CastLog.controller.error("no display available to capture")
            set(.failed(.capture, deviceName: device.name))
            return
        }

        activeDevice = device
        activeTarget = target
        let pipeline = LivePipeline(dependencies: env.pipeline) { [weak self] event in
            Task { @MainActor in self?.pipelineEvent(event, device: device, generation: gen) }
        }
        self.pipeline = pipeline
        do {
            try await pipeline.start(device: device, target: target, quality: quality, pin: env.pins.pin(for: device.id), listener: stateBridge(for: device, generation: gen))
        } catch {
            await pipeline.stop()
            guard gen == generation else { return }
            self.pipeline = nil
            activeDevice = nil
            activeTarget = nil
            let failure = (error as? CaptureError)?.castFailure ?? CaptureError.classify(error).castFailure
            CastLog.controller.error("pipeline start failed: \(String(describing: error), privacy: .public)")
            set(.failed(failure, deviceName: device.name))
            return
        }
        if gen != generation { await pipeline.stop() }
    }

    public func castFile(_ url: URL, to device: CastDeviceInfo) async {
        guard url.isFileURL else {
            do { try await castURL(url, to: device) } catch { failed(.unknown, device: device) }
            return
        }
        let type = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "video/mp4"
        await startDirect(device, request: .file(url)) { backend, pin, listener in
            try backend.castFile(device: device, path: url.path(percentEncoded: false), contentType: type, pin: pin, listener: listener)
        }
    }

    /// Casts a web address the device fetches itself. Throws before anything starts if the URL is not a plain http or https address.
    public func castURL(_ url: URL, to device: CastDeviceInfo, contentType: String? = nil) async throws(CastURLError) {
        try CastURLError.validate(url)
        await startDirect(device, request: .url(url, contentType: contentType)) { backend, pin, listener in
            try backend.castURL(device: device, url: url.absoluteString, contentType: contentType ?? "", pin: pin, listener: listener)
        }
    }

    private func startDirect(
        _ device: CastDeviceInfo, request: CastRequest,
        make: (any LiveBackend, Data?, StateBridge) throws -> any StreamSink
    ) async {
        pendingResume = nil
        lastRequest = (device.id, request)
        untrustedDevice = nil
        requestSerial += 1
        let serial = requestSerial
        await stopInternal()
        guard serial == requestSerial else { return }
        generation += 1
        activeDevice = device
        set(.connecting(deviceName: device.name))
        do {
            fileStream = try make(env.backend, env.pins.pin(for: device.id), stateBridge(for: device, generation: generation))
        } catch {
            activeDevice = nil
            failed(CastFailure(thrown: error), device: device)
        }
    }

    /// Accepts the certificate a device now presents, after it was reported as changed, and tries the same cast again.
    public func trustAgain(_ device: CastDeviceInfo) async {
        env.pins.forget(device.id)
        if untrustedDevice?.id == device.id { untrustedDevice = nil }
        guard let last = lastRequest, last.deviceID == device.id else {
            set(.idle)
            return
        }
        switch last.request {
        case .screen(let target): await startCast(to: device, target: target)
        case .file(let url): await castFile(url, to: device)
        case .url(let url, let type): try? await castURL(url, to: device, contentType: type)
        }
    }

    public func stop() async {
        pendingResume = nil
        requestSerial += 1
        await stopInternal()
    }

    private func stopInternal() async {
        generation += 1
        let pipeline = self.pipeline
        let file = self.fileStream
        self.pipeline = nil
        self.fileStream = nil
        activeDevice = nil
        activeTarget = nil
        if phase.isActive || phase == .idle { set(.idle) }
        await pipeline?.stop()
        if let file { await boundedAwait(3) { await file.stop() } }
    }

    /// Stops any cast and waits briefly so the STOP reaches the device before the process exits.
    /// Called automatically on `NSApplication.willTerminate`; safe to call again.
    public func prepareForTermination() {
        generation += 1
        requestSerial += 1
        pendingResume = nil
        awakeMode = nil
        sleepAssertion?.release()
        let pipeline = self.pipeline
        let file = self.fileStream
        self.pipeline = nil
        self.fileStream = nil
        activeDevice = nil
        activeTarget = nil
        if phase.isActive { set(.idle) }
        guard pipeline != nil || file != nil else { return }
        Task.detached {
            await pipeline?.stop()
            await file?.stop()
        }
    }

    /// Stops any cast and returns once the device has been told, or after a short limit. For `applicationShouldTerminate`.
    public func stopForTermination() async {
        requestSerial += 1
        pendingResume = nil
        await stopInternal()
        awakeMode = nil
        sleepAssertion?.release()
    }

    public func setMuted(_ muted: Bool) {
        guard muted != isMuted else { return }
        isMuted = muted
        currentStream { $0.setMuted(muted: muted) }
        publish()
    }

    public func setVolume(_ level: Double) {
        volume = min(max(level, 0), 1)
        if isMuted, volume > 0 { setMuted(false) }
        pendingVolume = Float(volume)
        guard tasks["volume"] == nil else { return }
        tasks["volume"] = Task { [weak self, interval = env.volumeInterval] in
            while true {
                try? await Task.sleep(for: .seconds(interval))
                guard let self else { return }
                guard let level = self.pendingVolume else {
                    self.tasks["volume"] = nil
                    return
                }
                self.pendingVolume = nil
                self.currentStream { $0.setVolume(level: level) }
                self.publish()
            }
        }
    }

    public func setPaused(_ paused: Bool) {
        currentStream { paused ? $0.pause() : $0.play() }
    }

    /// Frame, restart and drop counters of the running screen cast, for diagnostics.
    public func statistics() async -> PipelineStats? {
        await pipeline?.statistics()
    }

    public func handle(_ command: CastCommand) {
        switch command {
        case .cast(let id):
            guard let device = devices.first(where: { $0.id == id }) else { return }
            Task { await castScreen(to: device) }
        case .stop:
            Task { await stop() }
        case .setVolume(let level):
            setVolume(level)
        case .castFile(let url, let id):
            guard let device = id.map({ id in devices.first { $0.id == id } }) ?? devices.first else { return }
            Task { await castFile(url, to: device) }
        }
    }

    // MARK: Internals

    private func currentStream(_ body: @escaping @Sendable (any StreamSink) -> Void) {
        if let file = fileStream {
            body(file)
        } else if let pipeline {
            Task { if let stream = await pipeline.currentStream { body(stream) } }
        }
    }

    private func stateBridge(for device: CastDeviceInfo, generation gen: Int) -> StateBridge {
        let pins = env.pins
        return StateBridge(
            changed: { [weak self] state in
                Task { @MainActor in self?.apply(state, device: device, generation: gen) }
            },
            certificate: { data in pins.save(data, for: device.id) }
        )
    }

    private func apply(_ state: CastState, device: CastDeviceInfo, generation gen: Int) {
        guard gen == generation, activeDevice?.id == device.id else { return }
        let next = CastPhase.from(state, deviceName: device.name)
        let wasCasting = if case .casting = phase { true } else { false }
        set(next)
        if isMuted, !wasCasting, case .casting = next { currentStream { $0.setMuted(muted: true) } }
        if case .failed(let failure, _) = next {
            if failure == .certificateChanged { untrustedDevice = device }
            let failed = next
            Task {
                guard gen == generation else { return }
                await stopInternal()
                set(failed)
            }
        }
    }

    private func pipelineEvent(_ event: LivePipeline.Event, device: CastDeviceInfo, generation gen: Int) {
        guard gen == generation else { return }
        switch event {
        case .captureRestarted:
            break
        case .captureFailed(.stoppedByUser):
            Task { await stop() }
        case .captureFailed(let error):
            fail(error.castFailure, device: device, generation: gen)
        case .streamFailed(let failure):
            fail(failure, device: device, generation: gen)
        }
    }

    private func fail(_ failure: CastFailure, device: CastDeviceInfo, generation gen: Int) {
        Task {
            guard gen == generation else { return }
            await stopInternal()
            failed(failure, device: device)
        }
    }

    private func failed(_ failure: CastFailure, device: CastDeviceInfo) {
        if failure == .certificateChanged { untrustedDevice = device }
        set(.failed(failure, deviceName: device.name))
    }

    private func set(_ phase: CastPhase) {
        guard self.phase != phase else { return }
        CastLog.controller.info("phase \(CastLog.describe(self.phase), privacy: .public) -> \(CastLog.describe(phase), privacy: .public)")
        self.phase = phase
        updateAwake()
        publish()
    }

    private func updateAwake() {
        var wanted: AwakeMode?
        if keepsAwake, phase.isActive, let request = lastRequest?.request {
            switch request {
            case .screen: wanted = .display
            case .file: wanted = .system
            case .url: wanted = nil
            }
        }
        guard wanted != awakeMode else { return }
        awakeMode = wanted
        switch wanted {
        case .some(let mode):
            let assertion = sleepAssertion ?? env.makeSleepAssertion()
            sleepAssertion = assertion
            assertion.hold(reason: "Cast is casting", includingDisplay: mode == .display)
        case .none:
            sleepAssertion?.release()
        }
    }

    private func publish() {
        onSnapshot?(CastSnapshot(devices: devices, phase: phase, volume: volume, muted: isMuted))
    }

    // MARK: System events

    private func startMonitoring() {
        if tasks["system"] == nil, let source = env.systemEvents {
            let events = source.events()
            tasks["system"] = Task { [weak self] in
                for await event in events {
                    guard let self else { return }
                    self.handle(event)
                }
            }
        }
        if tasks["network"] == nil, let monitor = env.network {
            let updates = monitor.updates()
            tasks["network"] = Task { [weak self] in
                for await status in updates {
                    guard let self else { return }
                    self.networkChanged(status)
                }
            }
        }
        if let gate = env.sleepGate, !sleepGateInstalled {
            sleepGateInstalled = true
            gate.install { [weak self] in await self?.prepareForSleep() }
        }
        if terminationObserver == nil, env.observesTermination {
            let token = NotificationCenter.default.addObserver(forName: NSApplication.willTerminateNotification, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.prepareForTermination() }
            }
            terminationObserver = ObserverToken(token)
        }
    }

    func handle(_ event: SystemEvent) {
        switch event {
        case .willSleep:
            Task { await prepareForSleep() }
        case .didWake:
            refreshDiscovery()
            notifyStreamNetworkChanged()
            guard resumesAfterWake, let resume = pendingResume else { return }
            tasks["resume"]?.cancel()
            tasks["resume"] = Task { [weak self, delay = env.wakeResumeDelay] in
                try? await Task.sleep(for: .seconds(delay))
                guard !Task.isCancelled, let self, self.pendingResume != nil, !self.phase.isActive else { return }
                await self.startCast(to: resume.device, target: resume.target)
            }
        case .screensDidWake:
            if let pipeline { Task { await pipeline.displayDidWake() } }
        case .screensDidSleep:
            break
        case .displayConfigurationChanged:
            Task { await reloadDisplays() }
            if let pipeline { Task { await pipeline.displayConfigurationChanged() } }
        }
    }

    /// Remembers what was casting and tells the device to stop. Awaited by the sleep gate so STOP leaves before the Mac sleeps.
    func prepareForSleep() async {
        if let device = activeDevice, let target = activeTarget, pipeline != nil {
            pendingResume = (device, target)
        }
        await stopInternal()
    }

    func networkChanged(_ status: NetworkStatus) {
        let old = networkStatus
        networkStatus = status
        guard NetworkPolicy.action(from: old, to: status) == .recover else { return }
        refreshDiscovery()
        tasks["network.notify"]?.cancel()
        tasks["network.notify"] = Task { [weak self, delay = env.networkDebounce] in
            try? await Task.sleep(for: .seconds(delay))
            guard !Task.isCancelled else { return }
            self?.notifyStreamNetworkChanged()
        }
    }

    /// The core re-checks the route to the device, moves its media server if the local address changed,
    /// and probes the connection so a dead one reconnects in seconds.
    private func notifyStreamNetworkChanged() {
        if let file = fileStream {
            file.notifyNetworkChanged()
        } else if let pipeline {
            Task { await pipeline.networkChanged() }
        }
    }
}
