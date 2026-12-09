// The mixVI wordmark: it reads "MIX", and a V laid over the M with the I in
// the same accent colour reads "VI" at the same time.
import SwiftUI

struct Logo: View {
    var size: CGFloat = 48

    static let accent = LinearGradient(
        colors: [Color(red: 1.0, green: 0.78, blue: 0.40), Color(red: 1.0, green: 0.36, blue: 0.52)],
        startPoint: .top, endPoint: .bottom)

    var body: some View {
        HStack(spacing: size * 0.02) {
            ZStack {
                Text("M").foregroundStyle(.white)
                // The V sits in the M's middle notch, the height of its valley.
                Text("V")
                    .font(.system(size: size * 0.74, weight: .black, design: .rounded))
                    .foregroundStyle(Self.accent)
                    .shadow(color: .black.opacity(0.35), radius: size * 0.04, y: size * 0.01)
                    .offset(y: -size * 0.115)
            }
            Text("I").foregroundStyle(Self.accent)
            Text("X").foregroundStyle(.white)
        }
        .font(.system(size: size, weight: .heavy, design: .rounded))
        .shadow(color: .black.opacity(0.25), radius: size * 0.16, y: size * 0.06)
        .accessibilityLabel("mixVI")
    }
}
