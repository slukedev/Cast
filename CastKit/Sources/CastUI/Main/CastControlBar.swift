import CastKit
import SwiftUI

struct CastControlBar: View {
    enum Style { case floating, inline }

    let deviceName: String
    let status: DeviceStatus
    let sourceSummary: String?
    let volume: Double
    var isMuted = false
    var style: Style = .floating
    let actions: CastActions

    @State private var draftVolume: Double?

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .firstTextBaseline) {
                VStack(alignment: .leading, spacing: 1) {
                    Text(deviceName).font(.headline).lineLimit(1)
                    Text(summary)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .contentTransition(.opacity)
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                Button(Copy.stop, systemImage: "stop.fill", action: actions.stop)
                    .buttonStyle(.borderedProminent)
                    .accessibilityLabel(Copy.stopAccessibility(deviceName))
            }
            HStack(spacing: 12) {
                Button(isPaused ? Copy.resume : Copy.pause, systemImage: isPaused ? "play.fill" : "pause.fill") {
                    actions.setPaused(!isPaused)
                }
                .labelStyle(.iconOnly)
                .contentTransition(.symbolEffect(.replace))
                .buttonStyle(.bordered)
                .buttonBorderShape(.circle)
                .controlSize(.large)
                .disabled(!isCasting)
                Button(isMuted ? Copy.unmute : Copy.mute, systemImage: isMuted ? "speaker.slash.fill" : "speaker.wave.2.fill") {
                    actions.setMuted(!isMuted)
                }
                .labelStyle(.iconOnly)
                .contentTransition(.symbolEffect(.replace))
                .buttonStyle(.borderless)
                .foregroundStyle(.secondary)
                .frame(width: 24)
                .accessibilityLabel(Copy.mute)
                .accessibilityValue(isMuted ? Copy.on : Copy.off)
                .accessibilityAddTraits(.isToggle)
                .help(isMuted ? Copy.unmute : Copy.mute)
                Slider(value: volumeBinding, in: 0...1, onEditingChanged: { editing in
                    if !editing { draftVolume = nil }
                }) {
                    Text(Copy.volume)
                }
                .labelsHidden()
                .accessibilityValue(Text(volumeBinding.wrappedValue, format: .percent.precision(.fractionLength(0))))
            }
        }
        .padding(.horizontal, style == .floating ? 16 : 20)
        .padding(.vertical, 12)
        .modifier(BarBackground(style: style))
        .animation(.rowState, value: status)
    }

    private var isPaused: Bool {
        if case .casting(true, _) = status { true } else { false }
    }

    private var isCasting: Bool {
        if case .casting = status { true } else { false }
    }

    private var summary: String {
        let state = Copy.status(for: status) ?? ""
        guard let sourceSummary, !sourceSummary.isEmpty else { return state }
        return "\(state) \u{00B7} \(sourceSummary)"
    }

    private var volumeBinding: Binding<Double> {
        Binding(
            get: { draftVolume ?? volume },
            set: { value in
                draftVolume = value
                actions.setVolume(value)
            }
        )
    }
}

private struct BarBackground: ViewModifier {
    let style: CastControlBar.Style

    @ViewBuilder private func surface(_ content: some View) -> some View {
        #if DEBUG
        if RenderMode.flatSurfaces {
            content
                .background(Color(nsColor: .windowBackgroundColor).opacity(0.94), in: .rect(cornerRadius: Metrics.barRadius))
                .overlay { RoundedRectangle(cornerRadius: Metrics.barRadius).strokeBorder(.separator) }
        } else {
            content.glassEffect(.regular, in: .rect(cornerRadius: Metrics.barRadius))
        }
        #else
        content.glassEffect(.regular, in: .rect(cornerRadius: Metrics.barRadius))
        #endif
    }

    func body(content: Content) -> some View {
        switch style {
        case .floating:
            surface(content.frame(maxWidth: 520))
                .frame(maxWidth: .infinity)
                .padding(.horizontal, 12)
                .padding(.bottom, 12)
        case .inline:
            content
        }
    }
}
