import CastKit
import SwiftUI

struct SourceSection: View {
    @Bindable var source: SourceModel
    let presentation: CastPresentation
    let chooseFile: () -> Void
    let openPrivacy: () -> Void
    var requestScreenRecording: () -> Void = {}

    var body: some View {
        Section {
            Group {
                switch source.kind {
                case .screen: needsPermission ? AnyView(permissionRow) : AnyView(screenRow)
                case .window: needsPermission ? AnyView(permissionRow) : AnyView(windowRow)
                case .file: fileRow
                case .url: addressRow
                }
            }
            .frame(minHeight: 28)
            if source.kind.isLive {
                Picker(Copy.quality, selection: $source.quality) {
                    ForEach(CastQuality.allCases) { Text($0.title).tag($0) }
                }
            }
        } header: {
            Text(Copy.sourceLabel)
        } footer: {
            footer
        }
        .disabled(presentation.isActive)
    }

    private var needsPermission: Bool { source.kind.isLive && presentation.screenRecording != .allowed }

    private func liveChoice(_ id: Binding<UInt32?>, effective: UInt32? = nil, valid: [UInt32]? = nil) -> Binding<LiveChoice?> {
        Binding(
            get: {
                guard let value = effective ?? id.wrappedValue else { return source.choice(for: nil) }
                if let valid, !valid.contains(value), !source.usesSystemPicker { return nil }
                return source.choice(for: value)
            },
            set: { choice in
                switch choice {
                case .systemPicker: source.usesSystemPicker = true
                case .item(let value):
                    source.usesSystemPicker = false
                    id.wrappedValue = value
                case nil: break
                }
            }
        )
    }

    private var permissionRow: some View {
        LabeledContent {
            Button(Copy.allow) {
                if presentation.screenRecording == .unknown { requestScreenRecording() } else { openPrivacy() }
            }
            .buttonStyle(.bordered)
        } label: {
            Label(Copy.screenRecordingTitle, systemImage: "exclamationmark.triangle.fill")
                .foregroundStyle(.primary, .orange)
        }
    }

    @ViewBuilder private var screenRow: some View {
        if presentation.displays.count > 1 || presentation.systemPickerAvailable {
            Picker(Copy.display, selection: liveChoice($source.displayID, effective: source.effectiveDisplayID(presentation.displays))) {
                ForEach(presentation.displays) { display in
                    Text("\(display.name) \u{00B7} \(display.resolution)").tag(Optional(LiveChoice.item(display.id)))
                }
                if presentation.systemPickerAvailable {
                    if !presentation.displays.isEmpty { Divider() }
                    Text(Copy.systemPicker).tag(Optional(LiveChoice.systemPicker))
                }
            }
        } else if let display = presentation.displays.first {
            LabeledContent(Copy.display) {
                Text("\(display.name) \u{00B7} \(display.resolution)").foregroundStyle(.secondary)
            }
        } else {
            LabeledContent(Copy.display) { Text(Copy.noFile).foregroundStyle(.secondary) }
        }
    }

    private var windowRow: some View {
        let selection = liveChoice($source.windowID, valid: presentation.windows.map(\.id))
        return Picker(Copy.window, selection: selection) {
            if selection.wrappedValue == nil { Text(Copy.chooseWindow).tag(LiveChoice?.none) }
            ForEach(presentation.windows) { Text($0.label).tag(Optional(LiveChoice.item($0.id))) }
            if presentation.systemPickerAvailable {
                if !presentation.windows.isEmpty { Divider() }
                Text(Copy.systemPicker).tag(Optional(LiveChoice.systemPicker))
            }
        }
    }

    private var fileRow: some View {
        LabeledContent(Copy.file) {
            HStack(spacing: 10) {
                Text(source.fileURL?.lastPathComponent ?? Copy.noFile)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
                chooseButton(isEmpty: source.fileURL == nil, action: chooseFile)
            }
        }
    }

    @ViewBuilder private func chooseButton(isEmpty: Bool, action: @escaping () -> Void) -> some View {
        if isEmpty {
            Button(Copy.chooseFile, action: action).buttonStyle(.borderedProminent)
        } else {
            Button(Copy.chooseFile, action: action).buttonStyle(.bordered)
        }
    }

    private var addressRow: some View {
        TextField(Copy.address, text: $source.address, prompt: Text(Copy.addressPrompt))
            .textContentType(.URL)
            .autocorrectionDisabled()
            .multilineTextAlignment(.trailing)
    }

    @ViewBuilder private var footer: some View {
        if let message = source.visibleMessage {
            Label(message, systemImage: "exclamationmark.circle.fill")
                .foregroundStyle(.red)
                .labelStyle(.titleAndIcon)
        } else if needsPermission {
            Text(Copy.permissionOffFooter)
        } else if source.isChoosingInPicker {
            Text(Copy.systemPickerFooter)
        } else if let reason = source.blocker(in: presentation) {
            Text(reason)
        }
    }
}
