//! The terminal: what the server sent, as a screen that can be drawn, and the
//! bytes a key press sends. The keys are those of the desktop tab.

use std::num::NonZeroU16;
use std::ops::Range;

use rustremote::osc_cap::OscCap;
pub use vt100::Color;

/// Lines kept after they left the top of the screen.
const HISTORY: usize = 5000;
/// Answers waiting to go back to the server. A server that keeps asking gets no more.
const MAX_REPLIES: usize = 4096;

/// A copy of the screen at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    /// Top to bottom, one per row.
    pub lines: Vec<Line>,
    /// Row and column. None while it is hidden.
    pub cursor: Option<(u16, u16)>,
    /// Lines are numbered from the very first one. These have left the top of
    /// the screen and can be had from `Session::history`; the screen's first
    /// line has the number `history.end`. A taller screen takes lines back
    /// from here, so `end` can also become smaller.
    pub history: Range<u64>,
    /// A full-screen program (less, vim) is running. It has no older lines, so
    /// scrolling should send it arrow keys.
    pub full_screen_program: bool,
}

/// Stretches of text that look the same, left to right.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub runs: Vec<Run>,
    /// The text runs on in the next line, so copying shouldn't break it there.
    pub continues: bool,
}

/// Text that starts at column `col` and fills `cells` columns. A wide
/// character is always a run of its own with `cells` 2.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub col: u16,
    pub cells: u16,
    pub text: String,
    pub style: Style,
}

/// The desktop shows bold text in the colours 0 to 7 as 8 to 15.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
}

/// Keys that don't simply type text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Key {
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    /// F1 to F12.
    F(u8),
    Enter,
    Backspace,
    Tab,
    Escape,
    /// Ctrl with a letter, space or one of `[ \ ] -`.
    Ctrl(char),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

/// Bytes to send for a key, as in the desktop tab. None if it means nothing.
pub fn key_bytes(key: Key, m: Mods, app_cursor: bool) -> Option<Vec<u8>> {
    let md = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
    let letter = |c: char, plain: char| if md > 1 { format!("\x1b[1;{md}{c}") } else { format!("\x1b{plain}{c}") };
    let cursor = |c: char| letter(c, if app_cursor { 'O' } else { '[' });
    let tilde = |n: u8| if md > 1 { format!("\x1b[{n};{md}~") } else { format!("\x1b[{n}~") };
    let s = match key {
        Key::Up => cursor('A'),
        Key::Down => cursor('B'),
        Key::Right => cursor('C'),
        Key::Left => cursor('D'),
        Key::Home => cursor('H'),
        Key::End => cursor('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F(n @ 1..=4) => letter((b'P' + n - 1) as char, 'O'),
        Key::F(n @ 5..=12) => tilde([15, 17, 18, 19, 20, 21, 23, 24][n as usize - 5]),
        Key::F(_) => return None,
        Key::Enter if m.alt => "\x1b\r".into(),
        Key::Enter => "\r".into(),
        Key::Backspace if m.ctrl => "\x08".into(),
        Key::Backspace if m.alt => "\x1b\x7f".into(),
        Key::Backspace => "\x7f".into(),
        Key::Tab if m.shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Escape => "\x1b".into(),
        Key::Ctrl(c) => {
            return Some(vec![match c.to_ascii_uppercase() {
                c @ 'A'..='Z' => c as u8 - b'A' + 1,
                ' ' => 0,
                '[' => 0x1b,
                '\\' => 0x1c,
                ']' => 0x1d,
                '-' => 0x1f,
                _ => return None,
            }])
        }
    };
    Some(s.into_bytes())
}

/// Bytes for pasting `text` (bracketed if the program on the server asked for it).
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let t = text.replace("\r\n", "\r").replace('\n', "\r").replace("\x1b[201~", "");
    // Copied text can hide control codes that act like key presses.
    let t: String = t.chars().filter(|c| !c.is_control() || matches!(c, '\r' | '\t')).collect();
    if bracketed {
        format!("\x1b[200~{t}\x1b[201~").into_bytes()
    } else {
        t.into_bytes()
    }
}

#[derive(Default)]
struct Extra {
    /// Fixed answers to the questions programs ask a terminal. fish and vim wait for them.
    replies: Vec<u8>,
    /// Lines that are gone because there were more than `HISTORY`.
    dropped: u64,
}

impl vt100::Callbacks for Extra {
    fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate_screen: bool) {
        self.dropped += u64::from(!alternate_screen);
    }

    fn unhandled_csi(&mut self, screen: &mut vt100::Screen, i1: Option<u8>, _: Option<u8>, params: &[&[u16]], c: char) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        let reply = match (i1, c, first) {
            (None, 'n', 5) => "\x1b[0n".to_string(),
            (None, 'n', 6) => {
                let ((row, col), (rows, cols)) = (screen.cursor_position(), screen.size());
                format!("\x1b[{};{}R", (row + 1).min(rows.get()), (col + 1).min(cols.get()))
            }
            // What kind of terminal: a VT220 with colours.
            (None, 'c', 0) => "\x1b[?62;22c".to_string(),
            _ => return,
        };
        if self.replies.len() + reply.len() <= MAX_REPLIES {
            self.replies.extend_from_slice(reply.as_bytes());
        }
    }
}

pub struct Terminal {
    parser: vt100::Parser<Extra>,
    /// In front of the parser, against an endless window title.
    cap: OscCap,
}

/// The sizes the desktop tab allows.
pub fn clamp_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.clamp(2, 500), rows.clamp(1, 300))
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

impl Terminal {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self { parser: vt100::Parser::new_with_callbacks(nz(rows), nz(cols), HISTORY, Extra::default()), cap: OscCap::default() }
    }

    /// Takes in what the server sent; returns what to answer.
    pub fn process(&mut self, data: &[u8]) -> Vec<u8> {
        self.cap.feed(data, |d| self.parser.process(d));
        std::mem::take(&mut self.parser.callbacks_mut().replies)
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        self.parser.set_size(nz(rows), nz(cols));
    }

    pub fn app_cursor(&self) -> bool {
        self.parser.screen().application_cursor()
    }

    pub fn bracketed_paste(&self) -> bool {
        self.parser.screen().bracketed_paste()
    }

    pub fn snapshot(&self) -> Screen {
        let s = self.parser.screen();
        let (rows, cols) = s.size();
        let dropped = self.parser.callbacks().dropped;
        Screen {
            cols: cols.get(),
            rows: rows.get(),
            lines: (0..rows.get()).map(|r| line(s, r)).collect(),
            cursor: (!s.hide_cursor()).then(|| s.cursor_position()),
            history: dropped..dropped + s.scrollback_len() as u64,
            full_screen_program: s.alternate_screen(),
        }
    }

    /// The lines with these numbers, as far as they are kept, and the number
    /// of the first.
    pub fn history(&mut self, wanted: Range<u64>) -> (u64, Vec<Line>) {
        let dropped = self.parser.callbacks().dropped;
        let s = self.parser.screen_mut();
        let kept = s.scrollback_len();
        let index = |n: u64| usize::try_from(n.saturating_sub(dropped)).unwrap_or(kept).min(kept);
        let (from, to) = (index(wanted.start), index(wanted.end));
        let rows = usize::from(s.size().0.get());
        let mut lines = Vec::new();
        let mut at = from;
        while at < to {
            s.set_scrollback(kept - at); // `at` is now the top row
            let n = rows.min(to - at);
            lines.extend((0..n as u16).map(|r| line(s, r)));
            at += n;
        }
        s.set_scrollback(0);
        (dropped + from as u64, lines)
    }
}

fn line(s: &vt100::Screen, row: u16) -> Line {
    let mut runs: Vec<Run> = Vec::new();
    let mut after_wide = false;
    for col in 0..s.size().1.get() {
        let Some(cell) = s.cell(row, col).filter(|c| !c.is_wide_continuation()) else { continue };
        let (style, text) = (style(cell), if cell.has_contents() { cell.contents() } else { " " });
        match runs.last_mut() {
            Some(run) if !after_wide && !cell.is_wide() && run.style == style => {
                run.text.push_str(text);
                run.cells += 1;
            }
            _ => runs.push(Run { col, cells: 1 + u16::from(cell.is_wide()), text: text.into(), style }),
        }
        after_wide = cell.is_wide();
    }
    Line { runs, continues: s.row_wrapped(row) }
}

fn style(c: &vt100::Cell) -> Style {
    Style { fg: c.fgcolor(), bg: c.bgcolor(), bold: c.bold(), dim: c.dim(), italic: c.italic(), underline: c.underline(), inverse: c.inverse() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn text(l: &Line) -> String {
        l.runs.iter().map(|x| x.text.as_str()).collect::<String>().trim_end().to_string()
    }

    #[test]
    fn keys_match_the_desktop() {
        let k = |key, m| key_bytes(key, m, false).map(|b| String::from_utf8(b).unwrap());
        let (none, shift) = (Mods::default(), Mods { shift: true, ..Mods::default() });
        let (alt, ctrl) = (Mods { alt: true, ..none }, Mods { ctrl: true, ..none });
        assert_eq!(k(Key::Up, none).unwrap(), "\x1b[A");
        assert_eq!(key_bytes(Key::Up, none, true).unwrap(), b"\x1bOA");
        assert_eq!(k(Key::Left, ctrl).unwrap(), "\x1b[1;5D");
        assert_eq!(k(Key::Right, alt).unwrap(), "\x1b[1;3C");
        assert_eq!(k(Key::Delete, none).unwrap(), "\x1b[3~");
        assert_eq!(k(Key::PageUp, shift).unwrap(), "\x1b[5;2~");
        assert_eq!(k(Key::F(1), none).unwrap(), "\x1bOP");
        assert_eq!(k(Key::F(4), shift).unwrap(), "\x1b[1;2S");
        assert_eq!(k(Key::F(5), none).unwrap(), "\x1b[15~");
        assert_eq!(k(Key::F(12), none).unwrap(), "\x1b[24~");
        assert_eq!(k(Key::F(13), none), None);
        assert_eq!(k(Key::F(0), none), None);
        assert_eq!(k(Key::Backspace, none).unwrap(), "\x7f");
        assert_eq!(k(Key::Tab, shift).unwrap(), "\x1b[Z");
        assert_eq!(k(Key::Ctrl('c'), none).unwrap(), "\x03");
        assert_eq!(k(Key::Ctrl('é'), none), None);
    }

    #[test]
    fn pasted_text_cannot_press_keys() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(paste_bytes("x\x1b[201~\x1b[A\x03y", true), b"\x1b[200~x[Ay\x1b[201~");
    }

    #[test]
    fn runs_styles_and_wide_characters() {
        let mut t = Terminal::new(20, 3);
        t.process("ab\x1b[1;31mcd\x1b[0m\u{4f60}\u{597d}e".as_bytes());
        let s = t.snapshot();
        let l = &s.lines[0].runs;
        assert_eq!((l[0].text.as_str(), l[0].col, l[0].cells, l[0].style.fg), ("ab", 0, 2, Color::Default));
        assert_eq!((l[1].text.as_str(), l[1].style.fg, l[1].style.bold), ("cd", Color::Idx(1), true));
        assert_eq!((l[2].text.as_str(), l[2].col, l[2].cells), ("\u{4f60}", 4, 2));
        assert_eq!((l[3].text.as_str(), l[3].col, l[3].cells), ("\u{597d}", 6, 2));
        assert_eq!((l[4].text.trim_end(), l[4].col, l[4].cells), ("e", 8, 12));
        assert_eq!(s.cursor, Some((0, 9)));
        t.process(b"\x1b[?25l");
        assert_eq!(t.snapshot().cursor, None);
    }

    #[test]
    fn history_keeps_its_numbers() {
        let mut t = Terminal::new(10, 2);
        for i in 0..9 {
            t.process(format!("{i}\r\n").as_bytes());
        }
        let numbers = |t: &mut Terminal, r| {
            let (first, lines) = t.history(r);
            (first, lines.iter().map(text).collect::<Vec<_>>())
        };
        assert_eq!(t.snapshot().history, 0..8);
        assert_eq!(numbers(&mut t, 0..99).1, ["0", "1", "2", "3", "4", "5", "6", "7"]);
        assert_eq!(numbers(&mut t, 3..6), (3, vec!["3".into(), "4".into(), "5".into()]));
        assert_eq!(text(&t.snapshot().lines[0]), "8", "looking back doesn't move the screen");
        // A taller screen takes lines back, a lower one gives them again.
        t.resize(10, 5);
        let s = t.snapshot();
        assert_eq!((s.history.clone(), text(&s.lines[0])), (0..5, "5".to_string()));
        t.resize(10, 2);
        assert_eq!(t.snapshot().history, 0..8);
        // More than is kept: the numbers go on.
        for i in 9..6000 {
            t.process(format!("{i}\r\n").as_bytes());
        }
        let h = t.snapshot().history;
        assert_eq!(h, 999..5999);
        assert_eq!(numbers(&mut t, 0..1000), (999, vec!["999".to_string()]));
        assert_eq!(numbers(&mut t, 5998..u64::MAX).1, ["5998"]);
        #[allow(clippy::reversed_empty_ranges)]
        for r in [7000..8000, 5500..5400, 3..3] {
            assert!(numbers(&mut t, r).1.is_empty());
        }
    }

    #[test]
    fn long_lines_are_marked() {
        let mut t = Terminal::new(4, 3);
        t.process(b"abcdef\r\ng");
        let s = t.snapshot();
        assert_eq!([0, 1, 2].map(|i| s.lines[i].continues), [true, false, false]);
    }

    #[test]
    fn answers_questions_but_not_without_end() {
        let mut t = Terminal::new(10, 2);
        assert!(t.process(b"ab\x1b[").is_empty());
        assert_eq!(t.process(b"6n"), b"\x1b[1;3R", "also when the question comes in two parts");
        assert_eq!(t.process(b"\x1b[c\x1b[5n"), b"\x1b[?62;22c\x1b[0n");
        assert!(t.process(&b"\x1b[6n".repeat(100_000)).len() <= MAX_REPLIES);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// Whatever a server sends, the screen can be drawn and is whole.
        #[test]
        fn any_bytes_make_a_whole_screen(
            parts in prop::collection::vec((prop::collection::vec(any::<u8>(), 0..200), "(\x1b\\[[0-9;]{0,12}[@-~]|[ -~]|\u{4f60}){0,40}", any::<(u16, u16, u64)>()), 0..8)
        ) {
            let mut t = Terminal::new(80, 24);
            for (raw, codes, (cols, rows, from)) in parts {
                t.process(&raw);
                t.process(codes.as_bytes());
                let (cols, rows) = clamp_size(cols, rows);
                t.resize(cols, rows);
                t.history(from..from.saturating_add(1000));
                t.history(0..u64::MAX);
                let s = t.snapshot();
                prop_assert_eq!(s.lines.len(), rows as usize);
                for l in &s.lines {
                    let mut at = 0;
                    for r in &l.runs {
                        prop_assert!(r.col >= at && r.cells > 0);
                        at = r.col + r.cells;
                    }
                    // A wide character cut off by a smaller size may stick out by one.
                    prop_assert!(at <= cols + 1);
                }
            }
        }
    }
}
