import AppKit
import SwiftUI

struct AppMark: View {
    let size: CGFloat

    private static var hasBundleIcon: Bool { Bundle.main.object(forInfoDictionaryKey: "CFBundleIconName") != nil }

    var body: some View {
        if Self.hasBundleIcon {
            Image(nsImage: NSApplication.shared.applicationIconImage)
                .resizable()
                .frame(width: size, height: size)
        } else {
            RoundedRectangle(cornerRadius: size * 0.225, style: .continuous)
                .fill(LinearGradient(colors: [Color(red: 0.30, green: 0.56, blue: 1.0), Color(red: 0.10, green: 0.34, blue: 0.92)], startPoint: .top, endPoint: .bottom))
                .overlay {
                    Image(systemName: "airplayvideo")
                        .font(.system(size: size * 0.46, weight: .regular))
                        .foregroundStyle(.white)
                        .offset(y: size * 0.02)
                }
                .frame(width: size, height: size)
                .shadow(color: .black.opacity(0.18), radius: size * 0.06, y: size * 0.03)
        }
    }
}
