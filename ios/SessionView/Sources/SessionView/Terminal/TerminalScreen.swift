import Foundation
import os

public enum TerminalColor: Hashable, Sendable {
    /// The theme's own text or background colour.
    case standard
    /// 0 to 15 are the named colours, the rest is the usual 256-colour table.
    case indexed(UInt8)
    case rgb(UInt8, UInt8, UInt8)
}

public struct TerminalStyle: Hashable, Sendable {
    public struct Marks: OptionSet, Hashable, Sendable {
        public var rawValue: UInt8
        public init(rawValue: UInt8) { self.rawValue = rawValue }
        public static let bold = Marks(rawValue: 1)
        public static let dim = Marks(rawValue: 2)
        public static let italic = Marks(rawValue: 4)
        public static let underline = Marks(rawValue: 8)
        public static let strikethrough = Marks(rawValue: 16)
        /// Text and background colours swapped.
        public static let inverse = Marks(rawValue: 32)
        public static let hidden = Marks(rawValue: 64)
    }

    public var text: TerminalColor
    public var background: TerminalColor
    public var marks: Marks

    public init(text: TerminalColor = .standard, background: TerminalColor = .standard, marks: Marks = []) {
        self.text = text
        self.background = background
        self.marks = marks
    }
}

public struct TerminalCell: Hashable, Sendable {
    /// One character with any accents, or empty for a blank cell.
    public var text: String
    public var style: TerminalStyle
    /// How many cells the character covers: 1 or 2, and 0 for the second half of a wide one.
    public var width: UInt8

    public init(_ text: String = "", _ style: TerminalStyle = .init(), width: UInt8 = 1) {
        self.text = text
        self.style = style
        self.width = width
    }
}

public struct TerminalLine: Hashable, Sendable {
    public var cells: [TerminalCell]
    /// The text runs on in the next line, so copying shouldn't break it there.
    public var continues: Bool

    public init(_ cells: [TerminalCell] = [], continues: Bool = false) {
        self.cells = cells
        self.continues = continues
    }

    /// Plain text in one style, with the cell widths worked out.
    public init(_ text: String, _ style: TerminalStyle = .init()) {
        self.init()
        append(text, style)
    }

    public mutating func append(_ text: String, _ style: TerminalStyle = .init()) {
        for c in text {
            let wide = Self.isWide(c)
            cells.append(TerminalCell(String(c), style, width: wide ? 2 : 1))
            if wide { cells.append(TerminalCell("", style, width: 0)) }
        }
    }

    static func isWide(_ c: Character) -> Bool {
        guard let u = c.unicodeScalars.first else { return false }
        return switch u.value {
        case 0x1100...0x115F, 0x2E80...0x303E, 0x3041...0xA4CF, 0xAC00...0xD7A3, 0xF900...0xFAFF, 0xFE30...0xFE6F,
             0xFF00...0xFF60, 0xFFE0...0xFFE6, 0x1F300...0x1F64F, 0x1F680...0x1F6FF, 0x1F900...0x1F9FF, 0x20000...0x3FFFD: true
        default: false
        }
    }
}

public struct TerminalCursor: Hashable, Sendable {
    public enum Shape: Hashable, Sendable { case block, bar, underline }
    public var column: Int
    public var row: Int
    public var shape: Shape
    public var isVisible: Bool

    public init(column: Int = 0, row: Int = 0, shape: Shape = .block, isVisible: Bool = true) {
        self.column = column
        self.row = row
        self.shape = shape
        self.isVisible = isVisible
    }
}

/// Everything a terminal shows. A terminal emulator fills it in; it does no escape
/// code handling of its own.
public struct TerminalContents: Sendable {
    public private(set) var columns: Int
    public private(set) var rows: Int
    /// The live screen, always `rows` lines.
    public private(set) var screen: [TerminalLine]
    /// Lines that scrolled off the top, oldest first.
    public private(set) var history: [TerminalLine] = []
    /// How many history lines have been thrown away. Lines are numbered from the very
    /// first one, so a selection stays put while text scrolls by.
    public private(set) var dropped = 0
    public var historyLimit = 10_000
    public var cursor = TerminalCursor()
    /// A full-screen program (an editor, `less`) is running. Scrolling sends it arrow
    /// keys instead, as there is no history to show.
    public var isFullScreenProgram = false
    /// The program asked for mouse clicks. They go out as pointer events in cells.
    public var wantsMouse = false

    public init(columns: Int = 80, rows: Int = 24) {
        self.columns = max(columns, 1)
        self.rows = max(rows, 1)
        screen = Array(repeating: TerminalLine(), count: self.rows)
    }

    /// The number of the screen's first line.
    public var firstScreenLine: Int { dropped + history.count }
    /// Every line there is, by number.
    public var lineNumbers: Range<Int> { dropped..<(firstScreenLine + rows) }

    public subscript(line number: Int) -> TerminalLine? {
        guard lineNumbers.contains(number) else { return nil }
        return number < firstScreenLine ? history[number - dropped] : screen[number - firstScreenLine]
    }

    public mutating func resize(columns: Int, rows: Int) {
        self.columns = max(columns, 1)
        self.rows = max(rows, 1)
        if screen.count > self.rows { screen.removeLast(screen.count - self.rows) }
        while screen.count < self.rows { screen.append(TerminalLine()) }
        cursor.row = min(max(cursor.row, 0), self.rows - 1)
        cursor.column = min(max(cursor.column, 0), self.columns - 1)
    }

    public mutating func setRow(_ row: Int, _ line: TerminalLine) {
        guard screen.indices.contains(row) else { return }
        screen[row] = line
    }

    public mutating func addHistory(_ lines: some Sequence<TerminalLine>) {
        history.append(contentsOf: lines)
        // Trimmed in batches: taking from the front moves everything else.
        if history.count > historyLimit + max(historyLimit / 10, 100) {
            let extra = history.count - historyLimit
            history.removeFirst(extra)
            dropped += extra
        }
    }

    /// Moves the top line into the history and leaves an empty one at the bottom.
    public mutating func scrollUp() {
        addHistory(CollectionOfOne(screen.removeFirst()))
        screen.append(TerminalLine())
    }

    public mutating func clearHistory() {
        dropped += history.count
        history = []
    }
}

/// Holds a terminal's contents where a connection can change them from any thread
/// while a view shows them.
public final class TerminalScreen: @unchecked Sendable {
    private struct State {
        var contents: TerminalContents
        var onChange: (@Sendable () -> Void)?
        var signalled = false
    }

    private let state: OSAllocatedUnfairLock<State>

    public init(_ contents: TerminalContents = TerminalContents()) {
        state = OSAllocatedUnfairLock(initialState: State(contents: contents))
    }

    public var contents: TerminalContents { state.withLock { $0.contents } }

    /// Changes the contents. Do a whole batch of output in one call.
    public func change(_ edit: @Sendable (inout TerminalContents) -> Void) {
        let wake: (@Sendable () -> Void)? = state.withLock { s in
            edit(&s.contents)
            guard !s.signalled else { return nil }
            s.signalled = true
            return s.onChange
        }
        wake?()
    }

    /// `onChange` is called on the writer's thread, once until the next `take`.
    func watch(_ onChange: (@Sendable () -> Void)?) {
        state.withLock {
            $0.onChange = onChange
            $0.signalled = false
        }
    }

    func take() -> TerminalContents {
        state.withLock {
            $0.signalled = false
            return $0.contents
        }
    }
}
