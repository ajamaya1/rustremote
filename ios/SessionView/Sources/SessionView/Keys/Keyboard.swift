import Foundation

/// Every key the remote computer believes is down, and why. All key presses go
/// through here, whether from a real keyboard, the key bar or typed text, so nothing
/// can be pressed twice or left behind. Pure logic: it hands back what to send.
public struct Keyboard: Sendable {
    public enum Output: Equatable, Sendable {
        case key(KeyEvent)
        case text(String)
    }

    /// What is holding a key down. A key goes up when the last of these lets go.
    public enum Source: Hashable, Sendable {
        case hardware
        case bar
        /// A modifier button that stays on.
        case latch
        /// A modifier pressed only to go around another key.
        case around(HIDKey)
        /// A modifier pressed only to go around a click.
        case click
    }

    private struct Held {
        var key: HIDKey
        var sources: Set<Source>
        var characters: String
        var base: String
        /// Command was down when this key went down.
        var underCommand: Bool
    }

    public private(set) var sticky = StickyModifiers()
    private var held: [Held] = []
    private var repeating: (key: HIDKey, next: TimeInterval)?

    /// How long a key is held before it repeats, and how often after that.
    public var repeatDelay: TimeInterval = 0.4
    public var repeatInterval: TimeInterval = 1.0 / 30

    public init() {}

    public var heldKeys: [HIDKey] { held.map(\.key) }

    public var modifiers: KeyModifiers {
        held.reduce(into: []) { set, h in if let m = h.key.modifier { set.insert(m.flag) } }
    }

    /// When `tick` wants to be called next, or nil if no key is repeating.
    public var nextRepeat: TimeInterval? { repeating?.next }

    // MARK: Pressing and letting go

    /// `flags` is what the real keyboard says is held right now. It corrects anything
    /// that was missed, such as a modifier let go while another app was in front.
    public mutating func press(
        _ key: HIDKey, from source: Source, characters: String = "", base: String = "",
        flags: KeyModifiers? = nil, at now: TimeInterval
    ) -> [Output] {
        var out: [Output] = []
        if key.modifier == nil {
            if let flags { out += matchHardware(flags, for: key) }
            for m in sticky.once { out += down(m.key, .around(key)) }
            sticky.useUp()
        }
        let isNew = !held.contains { $0.key == key }
        out += down(key, source, characters, base)
        if isNew, key.repeats { repeating = (key, now + repeatDelay) }
        return out
    }

    public mutating func release(_ key: HIDKey, from source: Source) -> [Output] {
        var out = up(key, source)
        guard !held.contains(where: { $0.key == key }) else { return out }
        if repeating?.key == key { repeating = nil }
        out += upAll(.around(key))
        if key.modifier == .command, !modifiers.contains(.command) {
            // A key's own "up" can go missing while Command is held.
            for h in held.reversed() where h.underCommand && h.sources.contains(source) {
                out += release(h.key, from: source)
            }
        }
        return out
    }

    /// Lets go of everything, ordinary keys before modifiers, and turns off the
    /// buttons that stay on.
    public mutating func releaseAll() -> [Output] {
        repeating = nil
        sticky.clear()
        var out: [Output] = []
        let ordinary = held.filter { $0.key.modifier == nil }.reversed()
        let modifiers = held.filter { $0.key.modifier != nil }.reversed()
        for h in Array(ordinary) + Array(modifiers) { out += drop(h.key) }
        return out
    }

    /// Sends the repeats that are due.
    public mutating func tick(at now: TimeInterval) -> [Output] {
        guard let r = repeating, now >= r.next, let h = held.first(where: { $0.key == r.key }) else { return [] }
        // After a hiccup, carry on from now instead of catching up in a burst.
        repeating = (r.key, max(r.next + repeatInterval, now))
        return [.key(KeyEvent(h.key, .repeat, modifiers: modifiers, characters: h.characters, baseCharacters: h.base))]
    }

    // MARK: Whole actions

    public mutating func tap(
        _ key: HIDKey, characters: String = "", base: String = "", at now: TimeInterval
    ) -> [Output] {
        press(key, from: .bar, characters: characters, base: base, at: now) + release(key, from: .bar)
    }

    public mutating func send(_ combination: KeyCombination, at now: TimeInterval) -> [Output] {
        var out: [Output] = []
        for key in combination.keys { out += press(key, from: .bar, at: now) }
        for key in combination.keys.reversed() { out += release(key, from: .bar) }
        return out
    }

    /// Text from the on-screen keyboard. It stays text, except for Return and Tab and
    /// for anything typed while a modifier button is on.
    public mutating func type(_ text: String, at now: TimeInterval) -> [Output] {
        var out: [Output] = []
        var plain = ""
        func flush(_ plain: inout String, _ out: inout [Output]) {
            if !plain.isEmpty { out.append(.text(plain)) }
            plain = ""
        }
        for c in text {
            let c: Character = c == "\r" || c == "\r\n" ? "\n" : c
            guard !sticky.isEmpty || c == "\n" || c == "\t" else {
                plain.append(c)
                continue
            }
            flush(&plain, &out)
            if let spot = USLayout.key(for: c) {
                if spot.shift { out += down(.leftShift, .around(spot.key)) }
                let typed = c == "\n" ? "\r" : String(c)
                out += tap(spot.key, characters: typed, base: c == "\n" ? "\r" : String(spot.base), at: now)
            } else {
                // No key for it: hold the modifiers around the text instead.
                out += clickDown()
                out.append(.text(String(c)))
                out += clickUp()
            }
        }
        flush(&plain, &out)
        return out
    }

    // MARK: Modifier buttons

    public mutating func tapModifier(_ modifier: Modifier, at now: TimeInterval) -> [Output] {
        let before = sticky[modifier]
        sticky.tap(modifier, at: now)
        return latchChanged(modifier, from: before)
    }

    public mutating func setModifier(_ modifier: Modifier, _ state: StickyModifiers.State) -> [Output] {
        let before = sticky[modifier]
        sticky.set(modifier, state)
        return latchChanged(modifier, from: before)
    }

    private mutating func latchChanged(_ modifier: Modifier, from before: StickyModifiers.State) -> [Output] {
        switch (before, sticky[modifier]) {
        case (.locked, .locked): []
        case (_, .locked): down(modifier.key, .latch)
        case (.locked, _): up(modifier.key, .latch)
        default: []
        }
    }

    /// Holds one-time modifiers around a click, so Command-click works from the bar.
    public mutating func clickDown() -> [Output] {
        var out: [Output] = []
        for m in sticky.once { out += down(m.key, .click) }
        sticky.useUp()
        return out
    }

    public mutating func clickUp() -> [Output] { upAll(.click) }

    // MARK: The list itself

    private mutating func matchHardware(_ flags: KeyModifiers, for key: HIDKey) -> [Output] {
        var out: [Output] = []
        for m in Modifier.allCases {
            let ours = held.filter { $0.key.modifier == m && $0.sources.contains(.hardware) }
            if flags.contains(m.flag) {
                if !modifiers.contains(m.flag) { out += down(m.key, .around(key)) }
            } else {
                for h in ours { out += up(h.key, .hardware) }
            }
        }
        return out
    }

    private mutating func down(
        _ key: HIDKey, _ source: Source, _ characters: String = "", _ base: String = ""
    ) -> [Output] {
        if let i = held.firstIndex(where: { $0.key == key }) {
            held[i].sources.insert(source)
            return []
        }
        let command = modifiers.contains(.command)
        held.append(Held(key: key, sources: [source], characters: characters, base: base, underCommand: command))
        return [.key(KeyEvent(key, .down, modifiers: modifiers, characters: characters, baseCharacters: base))]
    }

    private mutating func up(_ key: HIDKey, _ source: Source) -> [Output] {
        guard let i = held.firstIndex(where: { $0.key == key }), held[i].sources.remove(source) != nil,
              held[i].sources.isEmpty else { return [] }
        return drop(key)
    }

    private mutating func upAll(_ source: Source) -> [Output] {
        var out: [Output] = []
        for h in held.reversed() where h.sources.contains(source) { out += up(h.key, source) }
        return out
    }

    private mutating func drop(_ key: HIDKey) -> [Output] {
        guard let i = held.firstIndex(where: { $0.key == key }) else { return [] }
        let h = held.remove(at: i)
        return [.key(KeyEvent(key, .up, modifiers: modifiers, characters: h.characters, baseCharacters: h.base))]
    }
}
