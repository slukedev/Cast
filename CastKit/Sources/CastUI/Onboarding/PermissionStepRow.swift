import SwiftUI

struct PermissionStepRow: View {
    let symbol: String
    let title: String
    let detail: String
    let state: PermissionState
    let allow: () -> Void
    let openSettings: () -> Void

    var body: some View {
        HStack(spacing: Metrics.rowSpacing) {
            Image(systemName: symbol)
                .font(.title2)
                .foregroundStyle(.tint)
                .frame(width: Metrics.symbolColumn)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(detail).font(.callout).foregroundStyle(.secondary)
            }
            .accessibilityElement(children: .combine)
            Spacer(minLength: 8)
            trailing
        }
        .padding(.vertical, 4)
        .animation(.rowState, value: state)
    }

    @ViewBuilder private var trailing: some View {
        switch state {
        case .allowed:
            Label(Copy.allowed, systemImage: "checkmark.circle.fill")
                .foregroundStyle(.secondary, .green)
                .transition(.opacity)
        case .checking:
            HStack(spacing: 6) {
                ProgressView().controlSize(.small)
                Text(Copy.checking).foregroundStyle(.secondary)
            }
            .accessibilityElement(children: .combine)
        case .unknown:
            Button(Copy.allow, action: allow).buttonStyle(.bordered)
                .accessibilityLabel("\(Copy.allow) \(title)")
        case .denied:
            Button(Copy.openSettings, action: openSettings).buttonStyle(.bordered)
                .accessibilityLabel("\(Copy.openSettings), \(title)")
        }
    }
}
