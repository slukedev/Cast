import CastKit
import SwiftUI

struct QuickCastContent: View {
    let presentation: CastPresentation
    let actions: CastActions
    let openMainWindow: () -> Void
    let quit: () -> Void
    /// Why Cast cannot start, from `SourceModel.blocker(in:)`. Disables the Cast buttons and explains itself.
    var blockedReason: String?
    /// The reason the last press of Cast did nothing.
    var message: String?
    var openPrivacy: () -> Void = PrivacySettings.openScreenRecording

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(spacing: 0) {
            if presentation.devices.isEmpty {
                DiscoveryPlaceholder(
                    kind: DiscoveryPlaceholder.kind(for: presentation.discovery),
                    compact: true,
                    searchAgain: actions.refresh,
                    openApp: openMainWindow
                )
                .frame(height: 190)
            } else {
                VStack(spacing: 2) {
                    ForEach(presentation.listedDevices) { device in
                        DeviceRow(
                            device: device,
                            status: presentation.status(of: device),
                            blockedReason: blockedReason,
                            style: .compact,
                            openPrivacy: PrivacySettings.openScreenRecording,
                            cast: { actions.cast(device) },
                            trustAgain: { actions.trustAgain(device) },
                            stop: actions.stop
                        )
                        .padding(.horizontal, 14)
                        .padding(.vertical, 4)
                    }
                }
                .padding(.vertical, 6)
                .animation(Motion.animation(.listDiff, reduced: reduceMotion), value: presentation.listedDevices.map(\.id))
                notice
            }
            if presentation.isActive, let device = presentation.activeDevice {
                Divider()
                CastControlBar(
                    deviceName: device.name,
                    status: presentation.status(of: device),
                    sourceSummary: nil,
                    volume: presentation.volume,
                    isMuted: presentation.isMuted,
                    style: .inline,
                    actions: actions
                )
                .transition(Motion.barTransition(reduced: reduceMotion))
            }
            Divider()
            VStack(spacing: 0) {
                MenuRow(title: Copy.openCast, shortcut: "\u{2318}O", action: openMainWindow)
                MenuRow(title: Copy.quit, shortcut: "\u{2318}Q", action: quit)
            }
            .padding(6)
        }
        .frame(width: Metrics.menuWidth)
        .animation(Motion.animation(.barEdge, reduced: reduceMotion), value: presentation.isActive)
    }
}

extension QuickCastContent {
    /// Explains a refused press, or offers the Screen Recording grant when it is missing. The main window says the same in its Source section.
    @ViewBuilder fileprivate var notice: some View {
        if let message {
            Label(message, systemImage: "exclamationmark.circle.fill")
                .foregroundStyle(.red)
                .font(.callout)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 14)
                .padding(.bottom, 8)
        } else if presentation.screenRecording != .allowed, !presentation.isActive {
            HStack(spacing: 8) {
                Label(Copy.screenRecordingTitle, systemImage: "exclamationmark.triangle.fill")
                    .foregroundStyle(.primary, .orange)
                    .font(.callout)
                Spacer(minLength: 8)
                Button(Copy.allow) {
                    if presentation.screenRecording == .unknown { actions.requestScreenRecording() } else { openPrivacy() }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
            .padding(.horizontal, 14)
            .padding(.bottom, 8)
        }
    }
}

private struct MenuRow: View {
    let title: String
    let shortcut: String
    let action: () -> Void
    @State private var hovering = false

    var body: some View {
        Button(action: action) {
            HStack {
                Text(title)
                Spacer()
                Text(shortcut).foregroundStyle(hovering ? .primary : .secondary)
            }
            .padding(.horizontal, 8)
            .frame(height: 28)
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .background(hovering ? AnyShapeStyle(.selection) : AnyShapeStyle(.clear), in: .rect(cornerRadius: 7))
        .foregroundStyle(hovering ? Color.white : Color.primary)
        .onHover { hovering = $0 }
    }
}
