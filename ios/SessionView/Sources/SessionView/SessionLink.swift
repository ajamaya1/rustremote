import CoreGraphics
import Foundation

/// What a connection has to offer the views. Everything the person does comes out
/// here, on the main thread and in order. Pictures go the other way, into a
/// `SessionPicture` or a `TerminalScreen`, from any thread.
@MainActor
public protocol SessionLink: AnyObject {
    func pointer(_ event: PointerEvent)
    func key(_ event: KeyEvent)
    /// Text from the on-screen keyboard or dictation, which has no key behind it.
    func text(_ text: String)
    /// Pasted text. A terminal should strip control codes and bracket it.
    func paste(_ text: String)
    /// The room the session has. Sent once things settle, not on every frame.
    func resized(_ size: SessionSize)
}

extension SessionLink {
    public func paste(_ text: String) { self.text(text) }
    public func resized(_ size: SessionSize) {}
}

public struct SessionSize: Equatable, Sendable {
    /// Size in real screen pixels, without the on-screen keyboard's share.
    public var pixelWidth: Int
    public var pixelHeight: Int
    /// Real pixels per point (2 on every current iPad).
    public var displayScale: CGFloat
    /// Terminal cells, 0 for a picture.
    public var columns: Int
    public var rows: Int

    public init(pixelWidth: Int, pixelHeight: Int, displayScale: CGFloat, columns: Int = 0, rows: Int = 0) {
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
        self.displayScale = displayScale
        self.columns = columns
        self.rows = rows
    }
}

// MARK: - Pointer

/// A mouse button, numbered from 0. The set below uses the same order as bits.
public struct PointerButton: RawRepresentable, Hashable, Sendable {
    public var rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }

    public static let left = PointerButton(rawValue: 0)
    public static let right = PointerButton(rawValue: 1)
    public static let middle = PointerButton(rawValue: 2)
    public static let back = PointerButton(rawValue: 3)
    public static let forward = PointerButton(rawValue: 4)
}

public struct PointerButtons: OptionSet, Hashable, Sendable {
    public var rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }
    public init(_ button: PointerButton) { rawValue = 1 << button.rawValue }

    public static let left = PointerButtons(.left)
    public static let right = PointerButtons(.right)
    public static let middle = PointerButtons(.middle)
    public static let back = PointerButtons(.back)
    public static let forward = PointerButtons(.forward)

    /// The buttons in this set, lowest first.
    public var each: [PointerButton] {
        (0..<16).filter { rawValue & (1 << $0) != 0 }.map(PointerButton.init(rawValue:))
    }
}

public struct ScrollAmount: Equatable, Sendable {
    /// Exact distance in points. Positive y is wheel up (towards the start of a
    /// page), positive x is wheel left.
    public var x: CGFloat
    public var y: CGFloat
    /// Whole wheel clicks, saved up from the exact distance. For connections that
    /// only know wheel clicks; often 0.
    public var stepsX: Int
    public var stepsY: Int

    public init(x: CGFloat, y: CGFloat, stepsX: Int = 0, stepsY: Int = 0) {
        self.x = x
        self.y = y
        self.stepsX = stepsX
        self.stepsY = stepsY
    }
}

public struct PointerEvent: Equatable, Sendable {
    public enum Action: Equatable, Sendable {
        case move
        case down(PointerButton)
        case up(PointerButton)
        case scroll(ScrollAmount)
    }

    public var action: Action
    /// Remote pixels, or the cell (column, row) in a terminal. Always inside the picture.
    public var position: CGPoint
    /// Every button held after this event.
    public var buttons: PointerButtons

    public init(_ action: Action, at position: CGPoint, buttons: PointerButtons) {
        self.action = action
        self.position = position
        self.buttons = buttons
    }
}

// MARK: - Keys

public struct KeyEvent: Equatable, Sendable {
    public enum Phase: Equatable, Sendable { case down, `repeat`, up }

    public var key: HIDKey
    public var phase: Phase
    /// Modifiers held after this event.
    public var modifiers: KeyModifiers
    /// What the key types in the person's keyboard layout, with modifiers applied.
    /// Empty for keys that type nothing.
    public var characters: String
    /// The same without modifiers.
    public var baseCharacters: String

    public init(
        _ key: HIDKey, _ phase: Phase, modifiers: KeyModifiers = [],
        characters: String = "", baseCharacters: String = ""
    ) {
        self.key = key
        self.phase = phase
        self.modifiers = modifiers
        self.characters = characters
        self.baseCharacters = baseCharacters
    }
}
