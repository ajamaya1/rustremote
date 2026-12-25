import CoreGraphics
import Foundation
import Testing
@testable import SessionView

private func contents(_ lines: [String], columns: Int = 20, rows: Int = 3) -> TerminalContents {
    var c = TerminalContents(columns: columns, rows: rows)
    for (i, l) in lines.enumerated() {
        if i >= rows { c.scrollUp() }
        c.setRow(min(i, rows - 1), TerminalLine(l))
    }
    return c
}

private func at(_ line: Int, _ column: Int) -> TerminalPosition { .init(line: line, column: column) }

@Suite struct TerminalTests {
    @Test func linesKeepTheirNumbers() {
        var c = contents(["one", "two", "three", "four", "five"])
        #expect(c.history.count == 2 && c.firstScreenLine == 2)
        #expect(c[line: 1] == TerminalLine("two") && c[line: 4] == TerminalLine("five"))
        #expect(c[line: 5] == nil && c[line: -1] == nil)
        c.historyLimit = 100
        c.addHistory((0..<500).map { TerminalLine("\($0)") })
        #expect(c.history.count == 100 && c.dropped == 402)
        #expect(c[line: 401] == nil && c[line: 402] != nil)
        c.clearHistory()
        #expect(c.firstScreenLine == 502 && c[line: 502] == TerminalLine("three"))
    }

    @Test func resizeKeepsTheCursorInside() {
        var c = contents(["a"])
        c.cursor = TerminalCursor(column: 19, row: 2)
        c.resize(columns: 5, rows: 1)
        #expect(c.cursor.column == 4 && c.cursor.row == 0 && c.screen.count == 1)
        c.resize(columns: 0, rows: 0)
        #expect(c.columns == 1 && c.rows == 1)
        c.setRow(7, TerminalLine("x"))
    }

    @Test func dragSelectsBothWays() {
        let c = contents(["hello world", "second"])
        var s = TerminalSelection(at: at(0, 6), by: .character, in: c)
        s.extend(to: at(1, 2), in: c)
        #expect(s.text(in: c) == "world\nsec")
        s.extend(to: at(0, 0), in: c)
        #expect(s.text(in: c) == "hello w")
        #expect(s.columns(on: 0, width: 20) == 0..<7 && s.columns(on: 1, width: 20) == nil)
    }

    @Test func wordsAndLines() {
        let c = contents(["cd /usr/local-1 now", "x"])
        var s = TerminalSelection(at: at(0, 8), by: .word, in: c)
        #expect(s.text(in: c) == "/usr/local-1")
        s.extend(to: at(0, 17), in: c)
        #expect(s.text(in: c) == "/usr/local-1 now")
        s.extend(to: at(0, 1), in: c)
        #expect(s.text(in: c) == "cd /usr/local-1")
        #expect(TerminalSelection(at: at(0, 3), by: .line, in: c).text(in: c) == "cd /usr/local-1 now")
        #expect(TerminalSelection(all: c).text(in: c) == "cd /usr/local-1 now\nx\n")
    }

    @Test func wrappedLinesAreJoined() {
        var c = contents(["abcde", "fg"], columns: 5)
        c.setRow(0, TerminalLine(TerminalLine("abcde").cells, continues: true))
        var s = TerminalSelection(at: at(0, 0), by: .character, in: c)
        s.extend(to: at(1, 4), in: c)
        #expect(s.text(in: c) == "abcdefg")
    }

    @Test func wideCharactersAreNotCutInHalf() {
        let c = contents(["a漢b"])
        #expect(c.screen[0].cells.map(\.width) == [1, 2, 0, 1])
        #expect(TerminalSelection(at: at(0, 2), by: .character, in: c).text(in: c) == "漢")
        #expect(TerminalSelection(at: at(0, 1), by: .character, in: c).text(in: c) == "漢")
    }

    @Test func readingOlderTextIsNotDisturbed() {
        var s = TerminalScroll()
        s.linesAdded(5, lineHeight: 10, historyCount: 100)
        #expect(s.above == 0)
        let moved = s.scroll(by: 34, lineHeight: 10, historyCount: 100)
        #expect(moved)
        s.linesAdded(2, lineHeight: 10, historyCount: 102)
        #expect(s.above == 54)
        s.settle(lineHeight: 10)
        #expect(s.above == 50)
        _ = s.scroll(by: 9999, lineHeight: 10, historyCount: 102)
        #expect(s.above == 1020)
        let further = s.scroll(by: 1, lineHeight: 10, historyCount: 102)
        #expect(!further)
    }

    @Test func coloursFollowTheUsualTable() {
        let t = TerminalTheme.dark
        #expect(t.colors(.init(text: .indexed(196))).text == 0xFF0000)
        #expect(t.colors(.init(text: .indexed(244))).text == 0x808080)
        #expect(t.colors(.init(text: .rgb(1, 2, 3))).text == 0x010203)
        #expect(t.colors(.init(text: .indexed(1), marks: .bold)).text == t.named[9])
        let i = t.colors(.init(marks: .inverse))
        #expect(i.text == t.background && i.background == t.text)
        #expect(t.colors(.init()).background == nil)
    }

    @Test func manyChangesWakeTheViewOnce() {
        final class Count: @unchecked Sendable { var n = 0 }
        let screen = TerminalScreen(), count = Count()
        screen.watch { count.n += 1 }
        screen.change { $0.cursor.row = 1 }
        screen.change { $0.cursor.row = 2 }
        #expect(count.n == 1)
        #expect(screen.take().cursor.row == 2)
        screen.change { $0.cursor.row = 3 }
        #expect(count.n == 2)
    }

    /// Every named colour can be read on the theme's background.
    @Test func themesAreReadable() {
        func light(_ c: UInt32) -> Double {
            func f(_ s: UInt32) -> Double {
                let v = Double(c >> s & 255) / 255
                return v <= 0.03928 ? v / 12.92 : pow((v + 0.055) / 1.055, 2.4)
            }
            return 0.2126 * f(16) + 0.7152 * f(8) + 0.0722 * f(0)
        }
        for t in [TerminalTheme.light, .dark] {
            for (i, c) in t.named.enumerated() where !(t == .dark && i == 0) {
                let a = light(c), b = light(t.background)
                #expect((max(a, b) + 0.05) / (min(a, b) + 0.05) >= 4.5, "colour \(i)")
            }
            #expect(t.named.count == 16)
        }
    }
}
