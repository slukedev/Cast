import AppKit
import CastKit
import SwiftUI
import UniformTypeIdentifiers

final class ShareViewController: NSViewController {
    private let model = SharePickerModel()

    override func loadView() {
        let host = NSHostingView(rootView: SharePicker(model: model, choose: { [weak self] id in self?.cast(to: id) }, cancel: { [weak self] in self?.cancel() }))
        host.frame = NSRect(x: 0, y: 0, width: 320, height: 240)
        view = host
        preferredContentSize = host.frame.size
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        model.devices = AppGroup.store.snapshot().devices
        Task { await loadItem() }
    }

    private func loadItem() async {
        let providers = (extensionContext?.inputItems as? [NSExtensionItem])?.flatMap { $0.attachments ?? [] } ?? []
        for provider in providers {
            for type in [UTType.fileURL, UTType.url] where provider.hasItemConformingToTypeIdentifier(type.identifier) {
                if let item = try? await provider.loadItem(forTypeIdentifier: type.identifier),
                   let url = (item as? URL) ?? (item as? Data).flatMap({ URL(dataRepresentation: $0, relativeTo: nil) }) {
                    model.url = url
                    model.title = url.isFileURL ? url.lastPathComponent : (url.host() ?? url.absoluteString)
                    return
                }
            }
        }
        extensionContext?.cancelRequest(withError: CocoaError(.userCancelled))
    }

    private func cancel() {
        extensionContext?.cancelRequest(withError: CocoaError(.userCancelled))
    }

    private func cast(to deviceID: String) {
        guard let url = model.url else { return }
        if url.isFileURL, let app = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "app.cast.Cast") {
            AppGroup.setPendingDevice(deviceID)
            let configuration = NSWorkspace.OpenConfiguration()
            configuration.activates = false
            configuration.addsToRecentItems = false
            NSWorkspace.shared.open([url], withApplicationAt: app, configuration: configuration) { [weak self] _, _ in
                DispatchQueue.main.async { self?.extensionContext?.completeRequest(returningItems: nil) }
            }
        } else {
            AppGroup.store.send(.castFile(url, deviceID: deviceID))
            extensionContext?.completeRequest(returningItems: nil)
        }
    }
}

@MainActor @Observable
final class SharePickerModel {
    var devices: [CastDeviceInfo] = []
    var url: URL?
    var title = ""
}

struct SharePicker: View {
    let model: SharePickerModel
    let choose: (String) -> Void
    let cancel: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Cast to")
                .font(.headline)
            if model.devices.isEmpty {
                ContentUnavailableView("No Devices Found", systemImage: "tv.slash", description: Text("Open Cast to look for devices."))
            } else {
                List(model.devices) { device in
                    Button {
                        choose(device.id)
                    } label: {
                        Label(device.name, systemImage: "tv")
                    }
                    .buttonStyle(.plain)
                    .disabled(model.url == nil)
                }
                .listStyle(.bordered)
            }
            HStack {
                Text(model.title)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer()
                Button("Cancel", role: .cancel, action: cancel)
                    .keyboardShortcut(.cancelAction)
            }
        }
        .padding(16)
        .frame(width: 320, height: 240)
    }
}
