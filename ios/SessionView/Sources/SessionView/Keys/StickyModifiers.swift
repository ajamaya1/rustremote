import Foundation

/// The modifier buttons on the key bar. One tap holds a modifier for the next key or
/// click, a quick second tap keeps it on, and another tap turns it off.
public struct StickyModifiers: Equatable, Sendable {
    public enum State: Equatable, Sendable { case off, once, locked }

    /// The longest gap between two taps that still counts as a double-tap.
    public static let doubleTap: TimeInterval = 0.4

    private var states: [Modifier: State] = [:]
    private var lastTap: (modifier: Modifier, time: TimeInterval)?

    public init() {}

    public static func == (a: Self, b: Self) -> Bool { a.states == b.states }

    public subscript(_ modifier: Modifier) -> State { states[modifier] ?? .off }

    public var once: [Modifier] { Modifier.allCases.filter { self[$0] == .once } }
    public var locked: [Modifier] { Modifier.allCases.filter { self[$0] == .locked } }
    public var isEmpty: Bool { states.isEmpty }

    mutating func tap(_ modifier: Modifier, at time: TimeInterval) {
        let quick = lastTap.map { $0.modifier == modifier && time - $0.time <= Self.doubleTap } ?? false
        switch self[modifier] {
        case .off: states[modifier] = .once
        case .once: states[modifier] = quick ? .locked : nil
        case .locked: states[modifier] = nil
        }
        lastTap = (modifier, time)
    }

    mutating func set(_ modifier: Modifier, _ state: State) {
        states[modifier] = state == .off ? nil : state
    }

    /// Turns off the modifiers that were only meant for one key.
    mutating func useUp() {
        states = states.filter { $0.value != .once }
        lastTap = nil
    }

    mutating func clear() {
        states = [:]
        lastTap = nil
    }
}
