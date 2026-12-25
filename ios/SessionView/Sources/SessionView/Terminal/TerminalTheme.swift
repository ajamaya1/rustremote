import Foundation

/// The colours a terminal uses, as 0xRRGGBB.
public struct TerminalTheme: Equatable, Sendable {
    public var text: UInt32
    public var background: UInt32
    public var cursor: UInt32
    public var selection: UInt32
    /// Black, red, green, yellow, blue, magenta, cyan, white, then the bright ones.
    public var named: [UInt32]

    public init(text: UInt32, background: UInt32, cursor: UInt32, selection: UInt32, named: [UInt32]) {
        precondition(named.count == 16)
        self.text = text
        self.background = background
        self.cursor = cursor
        self.selection = selection
        self.named = named
    }

    public static let light = TerminalTheme(
        text: 0x1A1B1F, background: 0xFAFAFB, cursor: 0x56718A, selection: 0xC9D6E2,
        named: [0x1A1B1F, 0x9C3B35, 0x3C6E47, 0x7A5A12, 0x3A5F86, 0x7A4A7E, 0x2F6B73, 0x6B6E76,
                0x4D5058, 0xB3423B, 0x3F7D4D, 0x8A6410, 0x426F9E, 0x8C5391, 0x357983, 0x55585F])

    public static let dark = TerminalTheme(
        text: 0xE6E7EA, background: 0x1D1E21, cursor: 0xA9C0D4, selection: 0x3D5368,
        named: [0x3A3C42, 0xD9918A, 0x8FBA97, 0xD3B878, 0x8FB3D6, 0xC3A0C8, 0x8CBFC4, 0xC9CBD1,
                0x858992, 0xE8A8A1, 0xA8CFAF, 0xE3CC94, 0xABC8E4, 0xD5B7D9, 0xA6D2D6, 0xF4F5F7])

    /// The text and background colours of a cell, after bold, dim and inverse.
    func colors(_ style: TerminalStyle) -> (text: UInt32, background: UInt32?) {
        var fg = resolve(style.text, bright: style.marks.contains(.bold)) ?? text
        var bg = resolve(style.background, bright: false)
        if style.marks.contains(.inverse) { (fg, bg) = (bg ?? background, fg) }
        // Named colours differ between light and dark, so a program can't know which
        // pairs are readable. Exact colours are left alone.
        if let bg, style.text.isNamed, style.background.isNamed, Self.contrast(fg, bg) < 3 {
            fg = Self.contrast(text, bg) > Self.contrast(background, bg) ? text : background
        }
        if style.marks.contains(.dim) { fg = Self.mix(fg, bg ?? background, 0.4) }
        return (fg, bg)
    }

    private func resolve(_ c: TerminalColor, bright: Bool) -> UInt32? {
        switch c {
        case .standard: return nil
        case .rgb(let r, let g, let b): return UInt32(r) << 16 | UInt32(g) << 8 | UInt32(b)
        case .indexed(let i) where i < 16: return named[Int(bright && i < 8 ? i + 8 : i)]
        case .indexed(let i) where i < 232:
            let n = UInt32(i) - 16
            func level(_ v: UInt32) -> UInt32 { v == 0 ? 0 : 55 + v * 40 }
            return level(n / 36) << 16 | level(n / 6 % 6) << 8 | level(n % 6)
        case .indexed(let i):
            let v = 8 + (UInt32(i) - 232) * 10
            return v << 16 | v << 8 | v
        }
    }

    /// From 1 (the same) to 21 (black on white).
    static func contrast(_ a: UInt32, _ b: UInt32) -> Double {
        func light(_ c: UInt32) -> Double {
            func part(_ shift: UInt32) -> Double {
                let v = Double(c >> shift & 255) / 255
                return v <= 0.03928 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
            }
            return 0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
        }
        let x = light(a), y = light(b)
        return (max(x, y) + 0.05) / (min(x, y) + 0.05)
    }

    static func mix(_ a: UInt32, _ b: UInt32, _ part: Double) -> UInt32 {
        [16, 8, 0].reduce(0) { out, shift in
            let x = Double(a >> UInt32(shift) & 255), y = Double(b >> UInt32(shift) & 255)
            return out | UInt32((x + (y - x) * part).rounded()) << UInt32(shift)
        }
    }
}

extension TerminalColor {
    /// One of the theme's own colours.
    fileprivate var isNamed: Bool {
        switch self {
        case .standard: true
        case .indexed(let i): i < 16
        case .rgb: false
        }
    }
}
