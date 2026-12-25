import SessionView

/// Keys as VNC names them (X11 keysyms), as src/keys.rs does for the desktop.
enum Keysym {
    static func of(_ event: KeyEvent) -> UInt32? {
        if let fixed = fixed(event.key) { return fixed }
        // With Command and the like, the plain letter: the Mac applies them.
        let plain = !event.modifiers.isDisjoint(with: [.command, .control, .option])
        let typed = plain && !event.baseCharacters.isEmpty ? event.baseCharacters : event.characters
        return typed.unicodeScalars.first.flatMap(character)
    }

    static func character(_ c: Unicode.Scalar) -> UInt32? {
        let v = c.value
        if v < 0x20 || (0x7F..<0xA0).contains(v) { return nil }
        return v < 0x100 ? v : 0x0100_0000 | v
    }

    private static func fixed(_ key: HIDKey) -> UInt32? {
        switch Int(key.rawValue) {
        case let n where 0x3A...0x45 ~= n: UInt32(0xFFBE + n - 0x3A) // F1 to F12
        case let n where 0x68...0x73 ~= n: UInt32(0xFFCA + n - 0x68) // F13 to F24
        case 0x28: 0xFF0D // Return
        case 0x29: 0xFF1B // Escape
        case 0x2A: 0xFF08 // Backspace
        case 0x2B: 0xFF09 // Tab
        case 0x39: 0xFFE5 // Caps Lock
        case 0x47: 0xFF14 // Scroll Lock
        case 0x48: 0xFF13 // Pause
        case 0x49: 0xFF63 // Insert
        case 0x4A: 0xFF50 // Home
        case 0x4B: 0xFF55 // Page Up
        case 0x4C: 0xFFFF // Forward Delete
        case 0x4D: 0xFF57 // End
        case 0x4E: 0xFF56 // Page Down
        case 0x4F: 0xFF53 // Right
        case 0x50: 0xFF51 // Left
        case 0x51: 0xFF54 // Down
        case 0x52: 0xFF52 // Up
        case 0x53: 0xFF7F // Num Lock
        case 0x58: 0xFF8D // Enter on the number pad
        case 0x65: 0xFF67 // Menu
        case 0xE0: 0xFFE3 // Control
        case 0xE1: 0xFFE1 // Shift
        case 0xE2: 0xFFE9 // Option
        case 0xE3: 0xFFEB // Command
        case 0xE4: 0xFFE4
        case 0xE5: 0xFFE2
        case 0xE6: 0xFFEA
        case 0xE7: 0xFFEC
        default: nil
        }
    }
}
