#if canImport(UIKit)
import SwiftUI
import UIKit

/// The calm colours from the app's design: neutral greys and one muted grey-blue.
public enum SessionStyle {
    static func pair(_ light: UInt32, _ dark: UInt32) -> UIColor {
        UIColor { UIColor(rgb: $0.userInterfaceStyle == .dark ? dark : light) }
    }

    /// Around the remote picture.
    public static let page = pair(0xD9DDE2, 0x16181C)
    /// Behind the key bar and the terminal.
    public static let solid = pair(0xFAFAFB, 0x1D1E21)
    /// Buttons.
    public static let box = pair(0xFFFFFF, 0x2D2F34)
    public static let ink = pair(0x1A1B1F, 0xF4F5F7)
    public static let secondInk = pair(0x4D5058, 0xB9BCC4)
    public static let accent = pair(0x56718A, 0x55728C)
    public static let accentInk = pair(0x46627B, 0xA9C0D4)
    public static let line = UIColor { t in
        let strong = t.accessibilityContrast == .high
        return t.userInterfaceStyle == .dark
            ? UIColor(white: 1, alpha: strong ? 0.6 : 0.12) : UIColor(white: 0, alpha: strong ? 0.5 : 0.1)
    }
}

extension UIColor {
    convenience init(rgb: UInt32) {
        self.init(
            red: CGFloat(rgb >> 16 & 255) / 255, green: CGFloat(rgb >> 8 & 255) / 255,
            blue: CGFloat(rgb & 255) / 255, alpha: 1)
    }
}
#endif
