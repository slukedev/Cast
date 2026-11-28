import SwiftUI

struct DropOverlay: View {
    var body: some View {
        ZStack {
            Rectangle().fill(.background.opacity(0.6)).ignoresSafeArea()
            Label(Copy.dropHint, systemImage: "arrow.down.doc")
                .font(.title3)
                .padding(.horizontal, 24)
                .padding(.vertical, 16)
                .glassEffect(.regular, in: .capsule)
        }
        .transition(.opacity)
        .accessibilityElement(children: .combine)
    }
}
