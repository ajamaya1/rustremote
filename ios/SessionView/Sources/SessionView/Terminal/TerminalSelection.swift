import Foundation

/// A place in a terminal: a line by its number from the very start, and a column.
public struct TerminalPosition: Hashable, Comparable, Sendable {
    public var line: Int
    public var column: Int

    public init(line: Int, column: Int) {
        self.line = line
        self.column = column
    }

    public static func < (a: Self, b: Self) -> Bool { (a.line, a.column) < (b.line, b.column) }
}

/// Selected text, from where the finger started to where it is now, both included.
public struct TerminalSelection: Equatable, Sendable {
    public enum Unit: Sendable { case character, word, line }

    public private(set) var start: TerminalPosition
    public private(set) var end: TerminalPosition
    private var anchor: ClosedRange<TerminalPosition>
    private let unit: Unit

    public init(at p: TerminalPosition, by unit: Unit, in contents: TerminalContents) {
        self.unit = unit
        anchor = Self.around(p, unit, contents)
        start = anchor.lowerBound
        end = anchor.upperBound
    }

    public init(all contents: TerminalContents) {
        unit = .line
        let lines = contents.lineNumbers
        anchor = TerminalPosition(line: lines.lowerBound, column: 0)
            ... TerminalPosition(line: lines.upperBound - 1, column: contents.columns - 1)
        start = anchor.lowerBound
        end = anchor.upperBound
    }

    /// Stretches to another place, still taking whole words or lines.
    public mutating func extend(to p: TerminalPosition, in contents: TerminalContents) {
        let other = Self.around(p, unit, contents)
        start = min(anchor.lowerBound, other.lowerBound)
        end = max(anchor.upperBound, other.upperBound)
    }

    /// The selected columns of one line.
    public func columns(on line: Int, width: Int) -> Range<Int>? {
        guard line >= start.line, line <= end.line else { return nil }
        let from = line == start.line ? start.column : 0
        let to = line == end.line ? end.column + 1 : width
        return from < to ? from..<to : nil
    }

    /// The text to copy. Spaces at line ends are left out, and lines that only wrapped
    /// are joined again.
    public func text(in contents: TerminalContents) -> String {
        var out = ""
        let lines = contents.lineNumbers.clamped(to: start.line..<(end.line + 1))
        for number in lines {
            guard let line = contents[line: number] else { continue }
            let width = max(contents.columns, line.cells.count)
            var part = ""
            if let columns = columns(on: number, width: width) {
                for cell in line.cells[columns.clamped(to: line.cells.indices)] where cell.width != 0 {
                    part += cell.text.isEmpty ? " " : cell.text
                }
            }
            let joins = line.continues && number != lines.last
            if !joins { while part.last == " " { part.removeLast() } }
            out += part
            if !joins, number != lines.last { out += "\n" }
        }
        return out
    }

    /// Letters that belong to a word: also those in paths, addresses and options.
    private static func isWord(_ cell: TerminalCell) -> Bool {
        if cell.width == 0 { return true }
        guard let c = cell.text.first else { return false }
        return c.isLetter || c.isNumber || "_-./~:@%+#=?&".contains(c)
    }

    private static func around(
        _ p: TerminalPosition, _ unit: Unit, _ contents: TerminalContents
    ) -> ClosedRange<TerminalPosition> {
        guard let cells = contents[line: p.line]?.cells else { return p...p }
        switch unit {
        case .line:
            return TerminalPosition(line: p.line, column: 0) ... TerminalPosition(line: p.line, column: max(contents.columns - 1, 0))
        case .character, .word:
            guard cells.indices.contains(p.column) else { return p...p }
            var from = p.column, to = p.column
            if unit == .word, isWord(cells[p.column]) {
                while from > 0, isWord(cells[from - 1]) { from -= 1 }
                while to + 1 < cells.count, isWord(cells[to + 1]) { to += 1 }
            } else {
                // Never half of a wide character.
                if cells[from].width == 0, from > 0 { from -= 1 }
                if cells[to].width == 2, to + 1 < cells.count { to += 1 }
            }
            return TerminalPosition(line: p.line, column: from) ... TerminalPosition(line: p.line, column: to)
        }
    }
}

/// Which lines are on screen, in points, so scrolling is smooth.
struct TerminalScroll: Equatable {
    /// Points between the newest line and the bottom of the view. 0 follows new output.
    private(set) var above: CGFloat = 0

    /// Returns whether it moved.
    mutating func scroll(by dy: CGFloat, lineHeight: CGFloat, historyCount: Int) -> Bool {
        let old = above
        above = min(max(above + dy, 0), CGFloat(historyCount) * lineHeight)
        return above != old
    }

    /// Someone reading older text shouldn't have it slide away as output arrives.
    mutating func linesAdded(_ n: Int, lineHeight: CGFloat, historyCount: Int) {
        guard above > 0 else { return }
        _ = scroll(by: CGFloat(n) * lineHeight, lineHeight: lineHeight, historyCount: historyCount)
    }

    /// Settles on a whole line, so text isn't cut off at the edges.
    mutating func settle(lineHeight: CGFloat) { above = (above / lineHeight).rounded() * lineHeight }

    mutating func toBottom() { above = 0 }
}
