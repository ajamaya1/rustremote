import Observation
import SessionView

/// A pretend terminal: it shows sample output and echoes what is typed.
@MainActor
@Observable
final class FakeShell: SessionLink {
    let controller = SessionController()
    let screen = TerminalScreen(TerminalContents(columns: 80, rows: 24))
    var log = ""
    @ObservationIgnored private var line = ""

    private static let prompt: [(String, TerminalStyle)] = [
        ("guest@example", .init(text: .indexed(2), marks: .bold)), (" ", .init()),
        ("~/project", .init(text: .indexed(4))), (" $ ", .init()),
    ]

    init() {
        controller.link = self
        for i in 1...60 { print([("older line \(i)", .init(marks: .dim))]) }
        print(Self.prompt + [("ls --color", .init())])
        print([("README.md   ", .init()), ("src", .init(text: .indexed(4), marks: .bold)), ("   ", .init()),
               ("build.sh", .init(text: .indexed(2), marks: .bold)), ("   ", .init()),
               ("broken-link", .init(text: .indexed(0), background: .indexed(1)))])
        print([("bold ", .init(marks: .bold)), ("dim ", .init(marks: .dim)), ("italic ", .init(marks: .italic)),
               ("underline", .init(marks: .underline)), (" ", .init()), ("struck", .init(marks: .strikethrough)), (" ", .init()),
               ("inverse", .init(marks: .inverse)), ("  wide: 漢字 かな  accents: é ñ ü  emoji: 🙂🚀", .init())])
        for start in [0, 8] {
            print((start..<start + 8).flatMap { i in
                [(" \(i < 10 ? " " : "")\(i) ", TerminalStyle(text: .indexed(UInt8(i)))),
                 ("  ", TerminalStyle(background: .indexed(UInt8(i)))), (" ", TerminalStyle())]
            })
        }
        print((16..<88).map { ("\u{2584}", .init(text: .indexed(UInt8($0 + 72)), background: .indexed(UInt8($0)))) })
        print([("┌──────────────┬──────────┐", .init())])
        print([("│ name         │ size     │", .init())])
        print([("├──────────────┼──────────┤", .init())])
        print([("│ picture.bin  │ ███▌     │", .init())])
        print([("└──────────────┴──────────┘", .init())])
        showPrompt()
    }

    private func note(_ s: String) { log = String((log + " " + s).suffix(400)) }

    private func print(_ parts: [(String, TerminalStyle)]) {
        screen.change { c in
            var l = TerminalLine()
            for (text, style) in parts { l.append(text, style) }
            if c.cursor.row >= c.rows - 1 { c.scrollUp() } else { c.cursor.row += 1 }
            c.setRow(c.cursor.row - 1 < 0 ? 0 : c.cursor.row - 1, l)
        }
    }

    private func showPrompt() {
        let line = line, prompt = Self.prompt
        screen.change { c in
            var l = TerminalLine()
            for (text, style) in prompt { l.append(text, style) }
            l.append(line)
            c.cursor.column = min(l.cells.count, c.columns - 1)
            c.setRow(c.cursor.row, l)
        }
    }

    func pointer(_ event: PointerEvent) {}

    func key(_ e: KeyEvent) {
        note(describe(e))
        guard e.phase != .up else { return }
        switch e.key {
        case .returnKey:
            print(Self.prompt + [(line, .init())])
            if !line.isEmpty { print([("you typed: \(line)", .init(text: .indexed(6)))]) }
            line = ""
        case .backspace: _ = line.popLast()
        case .c where e.modifiers.contains(.control):
            print(Self.prompt + [(line + "^C", .init())])
            line = ""
        default: break
        }
        showPrompt()
    }

    func text(_ text: String) {
        note("text:\(text)")
        line += text
        showPrompt()
    }

    func resized(_ size: SessionSize) {
        note("size:\(size.columns)x\(size.rows)")
        screen.change { c in
            // Keep the prompt on screen, as a real shell does.
            while c.cursor.row >= size.rows {
                c.scrollUp()
                c.cursor.row -= 1
            }
            c.resize(columns: size.columns, rows: size.rows)
        }
        showPrompt()
    }
}
