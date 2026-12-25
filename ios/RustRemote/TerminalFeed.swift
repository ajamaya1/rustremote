import Foundation
import RustRemoteCore
import SessionView

/// Copies the core's terminal into the one on the screen. Used on one queue.
final class TerminalFeed: @unchecked Sendable {
    private let screen: TerminalScreen
    /// Lines up to this number are in the history already.
    private var synced: UInt64 = 0

    init(_ screen: TerminalScreen) { self.screen = screen }

    /// False if there was nothing to read.
    func read(_ id: UInt64) -> Bool {
        guard var j = fetch(id, since: synced), var end = number(j["history_end"]) else { return false }
        // A taller screen takes lines back out of the history.
        let again = end < synced
        if again {
            guard let whole = fetch(id, since: 0), let its = number(whole["history_end"]) else { return false }
            (j, end) = (whole, its)
        }
        synced = end
        let older = lines(j["older"]), now = lines(j["lines"])
        let columns = j["cols"] as? Int ?? 80, rows = j["rows"] as? Int ?? now.count
        let cursor = j["cursor"] as? [Int] ?? []
        let isFullScreen = j["full_screen"] as? Bool ?? false
        screen.change { c in
            if again { c.clearHistory() }
            c.addHistory(older)
            if (c.columns, c.rows) != (columns, rows) { c.resize(columns: columns, rows: rows) }
            for (i, line) in now.enumerated() { c.setRow(i, line) }
            c.cursor = cursor.count == 2 ? TerminalCursor(column: cursor[1], row: cursor[0]) : TerminalCursor(isVisible: false)
            c.isFullScreenProgram = isFullScreen
        }
        return true
    }

    private func fetch(_ id: UInt64, since: UInt64) -> [String: Any]? {
        guard let data = try? Core.take(rr_screen_terminal(id, since)) else { return nil }
        return try? JSONSerialization.jsonObject(with: data) as? [String: Any]
    }

    private func number(_ v: Any?) -> UInt64? { (v as? NSNumber)?.uint64Value }

    /// Each line is `[runs on, [column, cells, text, colour, background, marks], ...]`.
    private func lines(_ v: Any?) -> [TerminalLine] {
        (v as? [[Any]] ?? []).map { parts in
            var line = TerminalLine(continues: parts.first as? Bool ?? false)
            for run in parts.dropFirst() {
                guard let run = run as? [Any], run.count == 6, let column = run[0] as? Int, let count = run[1] as? Int, let text = run[2] as? String,
                      let ink = run[3] as? Int, let paper = run[4] as? Int, let marks = run[5] as? Int else { continue }
                while line.cells.count < column { line.cells.append(TerminalCell()) }
                let style = TerminalStyle(text: color(ink), background: color(paper), marks: .init(rawValue: UInt8(clamping: marks)))
                let letters = Array(text)
                if letters.count == 1, count == 2 {
                    line.cells += [TerminalCell(text, style, width: 2), TerminalCell("", style, width: 0)]
                } else {
                    for i in 0..<count { line.cells.append(TerminalCell(i < letters.count ? String(letters[i]) : "", style)) }
                }
            }
            // Nothing to see: not to be copied either.
            while let last = line.cells.last, last.text == " " || last.text.isEmpty, last.width == 1,
                  last.style.background == .standard, last.style.marks.isDisjoint(with: [.inverse, .underline]) { line.cells.removeLast() }
            return line
        }
    }

    private func color(_ n: Int) -> TerminalColor {
        switch n {
        case ..<0: .standard
        case 0...255: .indexed(UInt8(n))
        default: .rgb(UInt8(n >> 16 & 255), UInt8(n >> 8 & 255), UInt8(n & 255))
        }
    }
}
