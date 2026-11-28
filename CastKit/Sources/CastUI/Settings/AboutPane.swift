import SwiftUI

struct AboutPane: View {
    let version: String

    var body: some View {
        VStack(spacing: 4) {
            Image(nsImage: NSApplication.shared.applicationIconImage)
                .resizable()
                .frame(width: 96, height: 96)
                .accessibilityHidden(true)
            Text(Copy.appName)
                .font(.title.weight(.semibold))
                .padding(.top, 10)
            Text(version)
                .foregroundStyle(.secondary)
            Text(Copy.license)
                .font(.callout)
                .foregroundStyle(.secondary)
                .padding(.top, 14)
        }
        .frame(width: Metrics.settingsWidth, height: 280)
        .accessibilityElement(children: .combine)
    }
}
