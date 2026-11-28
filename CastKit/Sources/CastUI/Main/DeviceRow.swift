import CastKit
import SwiftUI

struct DeviceRow: View {
    enum Style { case regular, compact }

    let device: CastDeviceInfo
    let status: DeviceStatus
    var blockedReason: String?
    var style: Style = .regular
    var openPrivacy: (() -> Void)?
    var drop: ((URL) -> Bool)?
    let cast: () -> Void
    var trustAgain: () -> Void = {}
    let stop: () -> Void

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var isDropTarget = false
    @State private var confirmingTrust = false

    var body: some View {
        HStack(spacing: Metrics.rowSpacing) {
            Image(systemName: DeviceSymbol.name(forModel: device.model))
                .symbolVariant(status.isActive ? .fill : .none)
                .contentTransition(.symbolEffect(.replace))
                .font(style == .regular ? .title2 : .title3)
                .foregroundStyle(status.isActive ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                .frame(width: Metrics.symbolColumn)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(device.name)
                    .lineLimit(1)
                subtitle
                if showsPrivacyLink, let openPrivacy {
                    Button(Copy.privacyAction, action: openPrivacy)
                        .buttonStyle(.link)
                        .font(.callout)
                }
            }
            .accessibilityElement(children: .combine)
            Spacer(minLength: 8)
            action
        }
        .padding(.vertical, style == .regular ? 4 : 2)
        .animation(.rowState, value: status)
        .overlay {
            if isDropTarget {
                RoundedRectangle(cornerRadius: 10).strokeBorder(.tint, lineWidth: 2).padding(-6)
                    .transition(.opacity)
            }
        }
        .animation(.fade, value: isDropTarget)
        .modifier(DropModifier(drop: drop, isTargeted: $isDropTarget))
        .accessibilityElement(children: .contain)
        .confirmationDialog(Copy.trustTitle(device.name), isPresented: $confirmingTrust, titleVisibility: .visible) {
            Button(Copy.trustAgain, action: trustAgain)
            Button(Copy.trustCancel, role: .cancel) {}
        } message: {
            Text(Copy.trustMessage)
        }
    }

    private var showsPrivacyLink: Bool {
        if case .failed(.permissionDenied) = status { true } else { false }
    }

    private var subtitleText: String {
        Copy.status(for: status) ?? device.model
    }

    private var subtitle: some View {
        HStack(spacing: 5) {
            indicator
            Text(subtitleText)
                .contentTransition(.opacity)
                .lineLimit(2)
        }
        .font(.callout)
        .foregroundStyle(.secondary)
    }

    @ViewBuilder private var indicator: some View {
        switch status {
        case .idle:
            EmptyView()
        case .connecting, .casting(_, true):
            ProgressView().controlSize(.mini).frame(width: 14, height: 14)
        case .casting(true, _):
            Image(systemName: "pause.fill").imageScale(.small)
        case .casting:
            LiveIndicator(isMoving: !reduceMotion).frame(width: 16, height: 14).accessibilityHidden(true)
        case .failed(.certificateChanged):
            Image(systemName: "lock.trianglebadge.exclamationmark").imageScale(.small).foregroundStyle(.orange)
        case .failed(let failure):
            Image(systemName: failure == .unreachable || failure == .localNetworkDenied ? "wifi.slash" : "exclamationmark.triangle.fill")
                .imageScale(.small)
                .foregroundStyle(failure == .unreachable ? AnyShapeStyle(.secondary) : AnyShapeStyle(.orange))
        }
    }

    private var action: some View {
        Group {
            if status.isActive {
                Button(action: stop) { label(Copy.stop) }
                    .accessibilityLabel(Copy.stopAccessibility(device.name))
            } else if status.needsTrust {
                Button { confirmingTrust = true } label: { label(Copy.trustAgain) }
                    .accessibilityLabel(Copy.trustAccessibility(device.name))
            } else {
                Button(action: cast) { label(failed ? Copy.tryAgain : Copy.cast) }
                    .disabled(blockedReason != nil)
                    .help(blockedReason ?? "")
                    .accessibilityHint(blockedReason ?? "")
                    .accessibilityLabel(Copy.castAccessibility(device.name))
            }
        }
        .buttonStyle(.bordered)
        .controlSize(style == .regular ? .regular : .small)
    }

    private var failed: Bool {
        if case .failed = status { true } else { false }
    }

    private func label(_ text: String) -> some View {
        Text(text)
            .contentTransition(.opacity)
            .frame(minWidth: style == .regular ? 54 : 46)
    }
}

private struct DropModifier: ViewModifier {
    let drop: ((URL) -> Bool)?
    @Binding var isTargeted: Bool

    func body(content: Content) -> some View {
        if let drop {
            content.dropDestination(for: URL.self) { urls, _ in
                guard let url = MediaDrop.first(in: urls) else { return false }
                return drop(url)
            } isTargeted: { isTargeted = $0 }
        } else {
            content
        }
    }
}
