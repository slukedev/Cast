import Foundation
import Network

/// Fallback discovery through Network.framework, for networks or sandboxes where raw multicast fails.
/// Resolves each service to an IPv4 address by opening a short lived connection to it.
final class BonjourDiscovery: DiscoveryProvider, @unchecked Sendable {
    let name = "bonjour"

    private let queue = DispatchQueue(label: "app.cast.discovery.bonjour")
    private var browser: NWBrowser?
    private var resolving: [String: NWConnection] = [:]
    private var known: [NWEndpoint: String] = [:]
    private var found: (@Sendable (CastDeviceInfo, String) -> Void)?
    private var lost: (@Sendable (String) -> Void)?

    func start(
        found: @escaping @Sendable (CastDeviceInfo, String) -> Void,
        lost: @escaping @Sendable (String) -> Void,
        health: @escaping @Sendable (DiscoveryHealth) -> Void
    ) throws {
        stop()
        self.found = found
        self.lost = lost
        let parameters = NWParameters()
        parameters.includePeerToPeer = false
        let browser = NWBrowser(for: .bonjourWithTXTRecord(type: "_googlecast._tcp", domain: nil), using: parameters)
        browser.stateUpdateHandler = { state in
            switch state {
            case .ready: health(.ready)
            case .waiting(let error), .failed(let error):
                if Self.isPolicyDenied(error) { health(.denied) }
            default: break
            }
        }
        browser.browseResultsChangedHandler = { [weak self] _, changes in
            guard let self else { return }
            for change in changes { self.handle(change) }
        }
        self.browser = browser
        browser.start(queue: queue)
    }

    func refresh() {
        queue.async { [self] in
            guard let browser else { return }
            let results = browser.browseResults
            for result in results where known[result.endpoint] == nil { resolve(result) }
        }
    }

    func stop() {
        queue.sync {
            browser?.cancel()
            browser = nil
            for connection in resolving.values { connection.cancel() }
            resolving.removeAll()
            known.removeAll()
        }
    }

    static func isPolicyDenied(_ error: NWError) -> Bool {
        if case .dns(let code) = error { return code == DNSServiceErrorType(kDNSServiceErr_PolicyDenied) }
        return false
    }

    static func device(from result: NWBrowser.Result, host: String, port: UInt16) -> CastDeviceInfo? {
        guard case .bonjour(let record) = result.metadata else { return nil }
        guard let id = record["id"], !id.isEmpty else { return nil }
        let name = record["fn"].flatMap { $0.isEmpty ? nil : $0 } ?? id
        return CastDeviceInfo(id: id, name: name, model: record["md"] ?? "Chromecast", host: host, port: port)
    }

    private func handle(_ change: NWBrowser.Result.Change) {
        queue.async { [self] in
            switch change {
            case .added(let result), .changed(old: _, new: let result, flags: _):
                resolve(result)
            case .removed(let result):
                resolving[Self.key(result.endpoint)]?.cancel()
                resolving[Self.key(result.endpoint)] = nil
                if let instance = known.removeValue(forKey: result.endpoint) { lost?(instance) }
            default:
                break
            }
        }
    }

    private static func key(_ endpoint: NWEndpoint) -> String { "\(endpoint)" }

    private func resolve(_ result: NWBrowser.Result) {
        let key = Self.key(result.endpoint)
        guard resolving[key] == nil else { return }
        let connection = NWConnection(to: result.endpoint, using: .tcp)
        resolving[key] = connection
        connection.stateUpdateHandler = { [weak self, weak connection] state in
            guard let self, let connection else { return }
            switch state {
            case .ready:
                if case .hostPort(let host, let port)? = connection.currentPath?.remoteEndpoint, case .ipv4(let address) = host,
                   let device = Self.device(from: result, host: "\(address)", port: port.rawValue) {
                    self.known[result.endpoint] = key
                    self.found?(device, key)
                }
                connection.cancel()
            case .failed, .cancelled:
                self.queue.async { self.resolving[key] = nil }
            default:
                break
            }
        }
        connection.start(queue: queue)
    }
}
