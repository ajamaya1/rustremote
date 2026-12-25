/// A key by its USB HID code (usage page 7), the same numbers UIKit uses. It names
/// the place on the keyboard, not what the key types.
public struct HIDKey: RawRepresentable, Hashable, Sendable {
    public var rawValue: UInt16
    public init(rawValue: UInt16) { self.rawValue = rawValue }
    public init(_ rawValue: UInt16) { self.rawValue = rawValue }

    public static let a = HIDKey(0x04)
    public static let c = HIDKey(0x06)
    public static let v = HIDKey(0x19)
    public static let returnKey = HIDKey(0x28)
    public static let escape = HIDKey(0x29)
    public static let backspace = HIDKey(0x2A)
    public static let tab = HIDKey(0x2B)
    public static let space = HIDKey(0x2C)
    public static let capsLock = HIDKey(0x39)
    public static let printScreen = HIDKey(0x46)
    public static let scrollLock = HIDKey(0x47)
    public static let insert = HIDKey(0x49)
    public static let home = HIDKey(0x4A)
    public static let pageUp = HIDKey(0x4B)
    public static let deleteForward = HIDKey(0x4C)
    public static let end = HIDKey(0x4D)
    public static let pageDown = HIDKey(0x4E)
    public static let right = HIDKey(0x4F)
    public static let left = HIDKey(0x50)
    public static let down = HIDKey(0x51)
    public static let up = HIDKey(0x52)
    public static let numLock = HIDKey(0x53)
    public static let leftControl = HIDKey(0xE0)
    public static let leftShift = HIDKey(0xE1)
    public static let leftOption = HIDKey(0xE2)
    public static let leftCommand = HIDKey(0xE3)
    public static let rightControl = HIDKey(0xE4)
    public static let rightShift = HIDKey(0xE5)
    public static let rightOption = HIDKey(0xE6)
    public static let rightCommand = HIDKey(0xE7)

    /// F1 to F24.
    public static func function(_ n: Int) -> HIDKey {
        precondition((1...24).contains(n), "there is no F\(n)")
        return HIDKey(UInt16(n <= 12 ? 0x3A + n - 1 : 0x68 + n - 13))
    }

    /// The modifier this key is, if it is one.
    public var modifier: Modifier? {
        switch rawValue {
        case 0xE0, 0xE4: .control
        case 0xE1, 0xE5: .shift
        case 0xE2, 0xE6: .option
        case 0xE3, 0xE7: .command
        default: nil
        }
    }

    /// Whether holding the key types it again and again.
    var repeats: Bool {
        modifier == nil && self != .capsLock && self != .numLock && self != .scrollLock && self != .printScreen
    }
}

public enum Modifier: CaseIterable, Hashable, Sendable {
    case control, option, command, shift

    public var key: HIDKey {
        switch self {
        case .control: .leftControl
        case .option: .leftOption
        case .command: .leftCommand
        case .shift: .leftShift
        }
    }

    public var flag: KeyModifiers {
        switch self {
        case .control: .control
        case .option: .option
        case .command: .command
        case .shift: .shift
        }
    }
}

public struct KeyModifiers: OptionSet, Hashable, Sendable {
    public var rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }

    public static let control = KeyModifiers(rawValue: 1)
    public static let option = KeyModifiers(rawValue: 2)
    public static let command = KeyModifiers(rawValue: 4)
    public static let shift = KeyModifiers(rawValue: 8)
}

/// Where characters sit on a US keyboard. Used when a character from the on-screen
/// keyboard has to become a key press, such as Control plus "c".
public enum USLayout {
    private static let unshifted: [Character: UInt16] = {
        var map: [Character: UInt16] = [
            "0": 0x27, "\n": 0x28, "\t": 0x2B, " ": 0x2C, "-": 0x2D, "=": 0x2E, "[": 0x2F, "]": 0x30,
            "\\": 0x31, ";": 0x33, "'": 0x34, "`": 0x35, ",": 0x36, ".": 0x37, "/": 0x38,
        ]
        for (i, c) in "abcdefghijklmnopqrstuvwxyz".enumerated() { map[c] = UInt16(0x04 + i) }
        for (i, c) in "123456789".enumerated() { map[c] = UInt16(0x1E + i) }
        return map
    }()

    private static let shifted: [Character: Character] = [
        "!": "1", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "&": "7", "*": "8", "(": "9", ")": "0",
        "_": "-", "+": "=", "{": "[", "}": "]", "|": "\\", ":": ";", "\"": "'", "~": "`", "<": ",",
        ">": ".", "?": "/",
    ]

    public static func key(for character: Character) -> (key: HIDKey, shift: Bool, base: Character)? {
        if let code = unshifted[character] { return (HIDKey(code), false, character) }
        let base = shifted[character] ?? Character(character.lowercased().first.map(String.init) ?? " ")
        guard base != character, character.isASCII, let code = unshifted[base] else { return nil }
        return (HIDKey(code), true, base)
    }
}

/// A named set of keys pressed together, such as Control-Alt-Delete. The session
/// type decides which ones to offer.
public struct KeyCombination: Hashable, Identifiable, Sendable {
    public var name: String
    /// Pressed in this order, let go in reverse.
    public var keys: [HIDKey]
    public var id: String { name }

    public init(_ name: String, _ keys: [HIDKey]) {
        self.name = name
        self.keys = keys
    }
}
