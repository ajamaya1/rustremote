import Foundation

/// What the key bar offers. The session type picks one and adds its own combinations.
public struct KeyBarLayout: Equatable, Sendable {
    public struct ModifierKey: Hashable, Sendable {
        public var modifier: Modifier
        /// On the button.
        public var name: String
        /// Read out by VoiceOver.
        public var spokenName: String

        public init(_ modifier: Modifier, _ name: String, spokenName: String? = nil) {
            self.modifier = modifier
            self.name = name
            self.spokenName = spokenName ?? name
        }
    }

    public var modifiers: [ModifierKey]
    public var combinations: [KeyCombination]
    /// The button that switches between touching and the trackpad mode.
    public var showsPointerMode: Bool

    public init(modifiers: [ModifierKey], combinations: [KeyCombination] = [], showsPointerMode: Bool = true) {
        self.modifiers = modifiers
        self.combinations = combinations
        self.showsPointerMode = showsPointerMode
    }

    /// A remote Mac.
    public static func mac(_ combinations: [KeyCombination] = []) -> KeyBarLayout {
        KeyBarLayout(
            modifiers: [
                .init(.command, "Cmd", spokenName: "Command"), .init(.option, "Option"),
                .init(.control, "Control"), .init(.shift, "Shift"),
            ], combinations: combinations)
    }

    /// A remote Windows PC.
    public static func windows(_ combinations: [KeyCombination] = []) -> KeyBarLayout {
        KeyBarLayout(
            modifiers: [
                .init(.control, "Ctrl", spokenName: "Control"), .init(.option, "Alt"),
                .init(.command, "Win", spokenName: "Windows key"), .init(.shift, "Shift"),
            ], combinations: combinations)
    }

    /// A terminal, where the Command key means nothing.
    public static func terminal(_ combinations: [KeyCombination] = []) -> KeyBarLayout {
        KeyBarLayout(
            modifiers: [
                .init(.control, "Ctrl", spokenName: "Control"), .init(.option, "Alt"), .init(.shift, "Shift"),
            ], combinations: combinations, showsPointerMode: false)
    }
}
