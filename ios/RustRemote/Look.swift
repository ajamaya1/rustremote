import SwiftUI

/// The calm colours of design/mac.html: greys and one muted grey-blue.
enum Look {
    static let accent = pair(0x56718A, 0x55728C)
    static let accentInk = pair(0x46627B, 0xA9C0D4)
    static let green = pair(0x5F8A68, 0x8AAE91)
    static let red = pair(0x9C4A44, 0xD9A09A)
    static let solid = pair(0xFAFAFB, 0x1D1E21)
    static let side = pair(0xF3F4F6, 0x18191C)
    static let ink = pair(0x1A1B1F, 0xF4F5F7)
    static let ink2 = pair(0x4D5058, 0xB9BCC4)
    static let ink3 = pair(0x6B6E77, 0x969AA3)
    static let field = tint(0.035, 0.06)
    static let line = tint(0.06, 0.07)
    static let selected = tint(0.08, 0.12)

    private static func pair(_ light: UInt32, _ dark: UInt32) -> Color {
        Color(UIColor {
            let v = $0.userInterfaceStyle == .dark ? dark : light
            return UIColor(red: CGFloat(v >> 16 & 255) / 255, green: CGFloat(v >> 8 & 255) / 255, blue: CGFloat(v & 255) / 255, alpha: 1)
        })
    }
    private static func tint(_ light: CGFloat, _ dark: CGFloat) -> Color {
        Color(UIColor { $0.userInterfaceStyle == .dark ? UIColor(white: 1, alpha: dark) : UIColor(white: 0, alpha: light) })
    }
}

extension View {
    /// A soft field without a border.
    func softField() -> some View {
        textFieldStyle(.plain).foregroundStyle(Look.ink)
            .padding(.horizontal, 12).frame(minHeight: 44)
            .background(Look.field, in: .rect(cornerRadius: 10))
    }

    /// Names, addresses and passwords: no corrections, and no capitals.
    func exact() -> some View { autocorrectionDisabled().textInputAutocapitalization(.never) }

    /// Passwords. Marked as a one-time code, or iOS offers to save each of them
    /// in its own Passwords app, on top of everything. They belong in the vault.
    func secret() -> some View { textContentType(.oneTimeCode).exact() }
}

/// The one filled button on a page.
struct MainButton: ButtonStyle {
    @Environment(\.isEnabled) private var isEnabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.body.weight(.semibold)).lineLimit(1).foregroundStyle(.white)
            .padding(.horizontal, 18).frame(minHeight: 44)
            .background(Look.accent.opacity(configuration.isPressed ? 0.8 : 1), in: .capsule)
            .opacity(isEnabled ? 1 : 0.45)
            .contentShape(.capsule)
    }
}

struct Dot: View {
    var status: Connection.Status?
    var body: some View {
        Group {
            switch status {
            case .connected: Circle().fill(Look.green)
            case .connecting, .reconnecting: Circle().fill(Look.ink3)
            case .closed: Circle().fill(Look.red)
            case nil: Circle().strokeBorder(Look.ink3, lineWidth: 1.5)
            }
        }
        .frame(width: 8, height: 8)
        .accessibilityHidden(true)
    }
}

extension Optional where Wrapped == Connection.Status {
    var words: String {
        switch self {
        case .connected: "Connected"
        case .connecting: "Connecting"
        case .reconnecting: "Reconnecting"
        case .closed: "Disconnected"
        case nil: "Not connected"
        }
    }
}
