//! The terminal: what the server sent, as a screen that can be drawn, and the
//! bytes a key press sends. The looks and keys are those of the desktop tab.

use std::num::NonZeroU16;

const SCROLLBACK: usize = 5000;
/// Answers waiting to go back to the server. A server that keeps asking gets no more.
const MAX_REPLIES: usize = 4096;
const FG: [u8; 3] = [0xcc; 3];
const BG: [u8; 3] = [0x1c; 3];

/// A copy of the screen at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub cols: u16,
    pub rows: u16,
    /// Top to bottom, one entry per row. Each row is a list of stretches of
    /// text that look the same, left to right.
    pub lines: Vec<Vec<Run>>,
    /// Row and column. None while it is hidden or you look at older lines.
    pub cursor: Option<(u16, u16)>,
    /// How many lines back you are looking, out of how many there are.
    pub scrolled: usize,
    pub scrollback: usize,
    /// A full-screen program (less, vim) is running. It has no older lines, so
    /// `scroll` sends it arrow keys.
    pub full_screen_program: bool,
}

/// Text that starts at column `col` and fills `cells` columns. A wide
/// character is always a run of its own with `cells` 2.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub col: u16,
    pub cells: u16,
    pub text: String,
    pub look: Look,
}

/// Red, green, blue; bright, faint and swapped colours are already worked in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub fg: [u8; 3],
    pub bg: [u8; 3],
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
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

/// Fixed answers to the questions programs ask a terminal. fish and vim wait for them.
#[derive(Default)]
struct Replies(Vec<u8>);

impl vt100::Callbacks for Replies {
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
        if self.0.len() + reply.len() <= MAX_REPLIES {
            self.0.extend_from_slice(reply.as_bytes());
        }
    }
}

pub struct Terminal {
    parser: vt100::Parser<Replies>,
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
        Self { parser: vt100::Parser::new_with_callbacks(nz(rows), nz(cols), SCROLLBACK, Replies::default()) }
    }

    /// Takes in what the server sent; returns what to answer.
    pub fn process(&mut self, data: &[u8]) -> Vec<u8> {
        self.parser.process(data);
        std::mem::take(&mut self.parser.callbacks_mut().0)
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

    pub fn full_screen_program(&self) -> bool {
        self.parser.screen().alternate_screen()
    }

    /// Scrolls `lines` towards older ones (negative: newer).
    pub fn scroll(&mut self, lines: i32) {
        let now = self.parser.screen().scrollback();
        let step = lines.unsigned_abs() as usize;
        let to = if lines > 0 { now.saturating_add(step) } else { now.saturating_sub(step) };
        self.parser.screen_mut().set_scrollback(to.min(SCROLLBACK));
    }

    pub fn to_newest(&mut self) {
        self.parser.screen_mut().set_scrollback(0);
    }

    /// The text from one (row, column) to another, both included, in either order.
    pub fn text(&self, a: (u16, u16), b: (u16, u16)) -> String {
        let ((r1, c1), (r2, c2)) = (a.min(b), a.max(b));
        let (rows, cols) = self.parser.screen().size();
        let (r1, r2) = (r1.min(rows.get() - 1), r2.min(rows.get() - 1));
        let (c1, end) = (c1.min(cols.get()), c2.saturating_add(1).min(cols.get()));
        self.parser.screen().contents_between(r1, c1, r2, end).trim_end().to_string()
    }

    pub fn snapshot(&self) -> Screen {
        let s = self.parser.screen();
        let (rows, cols) = (s.size().0.get(), s.size().1.get());
        let lines = (0..rows)
            .map(|r| {
                let mut line: Vec<Run> = Vec::new();
                for col in 0..cols {
                    let Some(cell) = s.cell(r, col).filter(|c| !c.is_wide_continuation()) else { continue };
                    let (look, text) = (look(cell), if cell.has_contents() { cell.contents() } else { " " });
                    match line.last_mut() {
                        // A wide character's run never grows.
                        Some(run) if !cell.is_wide() && run.look == look && run.cells != WIDE && run.col + run.cells == col => {
                            run.text.push_str(text);
                            run.cells += 1;
                        }
                        _ => line.push(Run { col, cells: if cell.is_wide() { WIDE } else { 1 }, text: text.into(), look }),
                    }
                }
                for run in &mut line {
                    if run.cells == WIDE {
                        run.cells = 2;
                    }
                }
                line
            })
            .collect();
        let visible = s.scrollback() == 0 && !s.hide_cursor();
        Screen {
            cols,
            rows,
            lines,
            cursor: visible.then(|| s.cursor_position()),
            scrolled: s.scrollback(),
            scrollback: s.scrollback_len(),
            full_screen_program: s.alternate_screen(),
        }
    }
}

/// Marks a wide character's run while a line is put together.
const WIDE: u16 = u16::MAX;

fn look(cell: &vt100::Cell) -> Look {
    let mut fg = colour(cell.fgcolor(), FG, cell.bold());
    let mut bg = colour(cell.bgcolor(), BG, false);
    if cell.inverse() {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.dim() {
        for (f, b) in fg.iter_mut().zip(bg) {
            *f = ((*f as u16 * 6 + b as u16 * 4) / 10) as u8;
        }
    }
    Look { fg, bg, bold: cell.bold(), italic: cell.italic(), underline: cell.underline() }
}

fn colour(c: vt100::Color, default: [u8; 3], bold: bool) -> [u8; 3] {
    const BASE: [u32; 16] = [
        0x1c1c1c, 0xcd3131, 0x0dbc79, 0xe5e510, 0x2472c8, 0xbc3fbc, 0x11a8cd, 0xe5e5e5, 0x666666, 0xf14c4c, 0x23d18b,
        0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xffffff,
    ];
    let i = match c {
        vt100::Color::Default => return default,
        vt100::Color::Rgb(r, g, b) => return [r, g, b],
        vt100::Color::Idx(i) if bold && i < 8 => i + 8,
        vt100::Color::Idx(i) => i,
    };
    match i {
        0..=15 => {
            let [_, r, g, b] = BASE[i as usize].to_be_bytes();
            [r, g, b]
        }
        16..=231 => {
            let v = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            let n = i - 16;
            [v(n / 36), v((n / 6) % 6), v(n % 6)]
        }
        _ => [8 + 10 * (i - 232); 3],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn row(s: &Screen, r: usize) -> String {
        s.lines[r].iter().map(|x| x.text.as_str()).collect::<String>().trim_end().to_string()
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
    fn runs_colours_and_wide_characters() {
        let mut t = Terminal::new(20, 3);
        t.process("ab\x1b[1;31mcd\x1b[0m\u{4f60}\u{597d}e".as_bytes());
        let s = t.snapshot();
        let l = &s.lines[0];
        assert_eq!((l[0].text.as_str(), l[0].col, l[0].cells), ("ab", 0, 2));
        assert_eq!((l[1].text.as_str(), l[1].look.fg, l[1].look.bold), ("cd", [0xf1, 0x4c, 0x4c], true));
        assert_eq!((l[2].text.as_str(), l[2].col, l[2].cells), ("\u{4f60}", 4, 2));
        assert_eq!((l[3].text.as_str(), l[3].col, l[3].cells), ("\u{597d}", 6, 2));
        assert_eq!((l[4].text.trim_end(), l[4].col, l[4].cells), ("e", 8, 12));
        assert_eq!(s.cursor, Some((0, 9)));
        assert_eq!(t.text((0, 3), (0, 0)), "abcd");
        t.text((9, 999), (0, 0));
    }

    #[test]
    fn scrolls_back_and_stays_in_bounds() {
        let mut t = Terminal::new(10, 2);
        for i in 0..9 {
            t.process(format!("{i}\r\n").as_bytes());
        }
        t.scroll(3);
        let s = t.snapshot();
        assert_eq!((s.scrolled, row(&s, 0).as_str(), s.cursor), (3, "5", None));
        t.scroll(i32::MAX);
        assert_eq!(row(&t.snapshot(), 0), "0");
        t.scroll(i32::MIN);
        assert_eq!(t.snapshot().scrolled, 0);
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
            parts in prop::collection::vec((prop::collection::vec(any::<u8>(), 0..200), "(\x1b\\[[0-9;]{0,12}[@-~]|[ -~]|\u{4f60}){0,40}", any::<(u16, u16, i32)>()), 0..8)
        ) {
            let mut t = Terminal::new(80, 24);
            for (raw, text, (cols, rows, lines)) in parts {
                t.process(&raw);
                t.process(text.as_bytes());
                let (cols, rows) = clamp_size(cols, rows);
                t.resize(cols, rows);
                t.scroll(lines);
                let s = t.snapshot();
                prop_assert_eq!(s.lines.len(), rows as usize);
                for l in &s.lines {
                    let mut at = 0;
                    for r in l {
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
