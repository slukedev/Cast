import SwiftUI

/// Height comes from the form's ideal size, never from a measured and stored value.
struct SettingsPaneLayout: Layout {
    private var tallest: CGFloat {
        max(420, (NSScreen.main?.visibleFrame.height ?? 900) - 160)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let form = subviews.first else { return .zero }
        let natural = form.sizeThatFits(ProposedViewSize(width: Metrics.settingsWidth, height: nil)).height
        return CGSize(width: Metrics.settingsWidth, height: min(natural, tallest))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews.first?.place(at: bounds.origin, proposal: ProposedViewSize(bounds.size))
    }
}

extension View {
    func settingsPane() -> some View {
        SettingsPaneLayout { self.formStyle(.grouped) }
    }
}
