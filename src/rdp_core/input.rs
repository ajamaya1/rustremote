//! Mouse and keyboard, turned into what Remote Desktop sends.
//!
//! Keys that mean the same on a US keyboard go as key presses (so they work
//! everywhere, including games and login screens); any other character is sent
//! as text, so every keyboard layout types what it says. Cmd acts as Ctrl
//! (Cmd+C copies, as on a Mac).

use ironrdp::client::rdp::{RdpInputEvent, RdpInputSender};
use ironrdp::input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp::pdu::input::fast_path::FastPathInputEvent;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Events kept while the connection is busy. Beyond that nothing new is
/// pressed, but what is held can always be released.
const MAX_WAITING: usize = 4000;
/// Longest text typed at once, in characters (up to four events each).
const MAX_TEXT: usize = 900;
/// Units of the mouse wheel per point: 50 points are one notch of 120.
const PER_POINT: f32 = 120.0 / 50.0;
/// Most notches of one movement.
const MAX_NOTCHES: i32 = 20;

/// A PC scan code, and whether it has the E0 prefix.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Scan {
    pub extended: bool,
    pub code: u8,
}

const fn k(code: u8) -> Scan {
    Scan { extended: false, code }
}
const fn e0(code: u8) -> Scan {
    Scan { extended: true, code }
}

const SHIFT: Scan = k(0x2a);
const CTRL: Scan = k(0x1d);
const ALT: Scan = k(0x38);
const WIN: Scan = e0(0x5b);
const ENTER: Scan = k(0x1c);

/// Key combinations for a "Send keys" menu.
pub const COMBOS: [(&str, &[Scan]); 8] = [
    ("Ctrl+Alt+Del", &[CTRL, ALT, e0(0x53)]),
    ("Windows key", &[WIN]),
    ("Switch window (Alt+Tab)", &[ALT, k(0x0f)]),
    ("Close window (Alt+F4)", &[ALT, k(0x3e)]),
    ("Show desktop (Win+D)", &[WIN, k(0x20)]),
    ("Lock (Win+L)", &[WIN, k(0x26)]),
    ("Task Manager (Ctrl+Shift+Esc)", &[CTRL, SHIFT, k(0x01)]),
    ("Screenshot (Win+Shift+S)", &[WIN, SHIFT, k(0x1f)]),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Button {
    Left,
    Middle,
    Right,
    Back,
    Forward,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    /// Also the Option key.
    pub alt: bool,
    /// Acts as Ctrl.
    pub cmd: bool,
    pub win: bool,
}

/// A key, as UIKit reports it (UIKey).
#[derive(Clone, Copy, Debug)]
pub struct KeyEvent<'a> {
    /// Which key: its USB HID usage (UIKey.keyCode).
    pub usage: u16,
    pub down: bool,
    /// What it types without modifiers (charactersIgnoringModifiers).
    pub base: Option<char>,
    /// What it types now (characters).
    pub text: Option<&'a str>,
    /// Held now, i.e. after this event.
    pub mods: Mods,
}

/// Keys that don't type text.
fn special(usage: u16) -> Option<Scan> {
    Some(match usage {
        0x28 => ENTER,
        0x29 => k(0x01), // Escape
        0x2a => k(0x0e), // Backspace
        0x2b => k(0x0f), // Tab
        0x3a..=0x43 => k(0x3b + (usage - 0x3a) as u8), // F1 to F10
        0x44 => k(0x57), // F11
        0x45 => k(0x58), // F12
        0x46 => e0(0x37), // Print Screen
        0x49 => e0(0x52), // Insert
        0x4a => e0(0x47), // Home
        0x4b => e0(0x49), // Page Up
        0x4c => e0(0x53), // Delete
        0x4d => e0(0x4f), // End
        0x4e => e0(0x51), // Page Down
        0x4f => e0(0x4d), // Right
        0x50 => e0(0x4b), // Left
        0x51 => e0(0x50), // Down
        0x52 => e0(0x48), // Up
        0x58 => e0(0x1c), // Enter on the number pad
        0x65 => e0(0x5d), // Menu
        0x68..=0x6a => k(0x64 + (usage - 0x68) as u8), // F13 to F15
        _ => return None,
    })
}

/// The typing keys of a US keyboard: HID usage, scan code, and what they type
/// without and with Shift.
#[rustfmt::skip]
const US: [(u16, u8, char, char); 48] = [
    (0x1e, 0x02, '1', '!'), (0x1f, 0x03, '2', '@'), (0x20, 0x04, '3', '#'), (0x21, 0x05, '4', '$'),
    (0x22, 0x06, '5', '%'), (0x23, 0x07, '6', '^'), (0x24, 0x08, '7', '&'), (0x25, 0x09, '8', '*'),
    (0x26, 0x0a, '9', '('), (0x27, 0x0b, '0', ')'), (0x2d, 0x0c, '-', '_'), (0x2e, 0x0d, '=', '+'),
    (0x14, 0x10, 'q', 'Q'), (0x1a, 0x11, 'w', 'W'), (0x08, 0x12, 'e', 'E'), (0x15, 0x13, 'r', 'R'),
    (0x17, 0x14, 't', 'T'), (0x1c, 0x15, 'y', 'Y'), (0x18, 0x16, 'u', 'U'), (0x0c, 0x17, 'i', 'I'),
    (0x12, 0x18, 'o', 'O'), (0x13, 0x19, 'p', 'P'), (0x2f, 0x1a, '[', '{'), (0x30, 0x1b, ']', '}'),
    (0x04, 0x1e, 'a', 'A'), (0x16, 0x1f, 's', 'S'), (0x07, 0x20, 'd', 'D'), (0x09, 0x21, 'f', 'F'),
    (0x0a, 0x22, 'g', 'G'), (0x0b, 0x23, 'h', 'H'), (0x0d, 0x24, 'j', 'J'), (0x0e, 0x25, 'k', 'K'),
    (0x0f, 0x26, 'l', 'L'), (0x33, 0x27, ';', ':'), (0x34, 0x28, '\'', '"'), (0x35, 0x29, '`', '~'),
    (0x31, 0x2b, '\\', '|'), (0x1d, 0x2c, 'z', 'Z'), (0x1b, 0x2d, 'x', 'X'), (0x06, 0x2e, 'c', 'C'),
    (0x19, 0x2f, 'v', 'V'), (0x05, 0x30, 'b', 'B'), (0x11, 0x31, 'n', 'N'), (0x10, 0x32, 'm', 'M'),
    (0x36, 0x33, ',', '<'), (0x37, 0x34, '.', '>'), (0x38, 0x35, '/', '?'), (0x2c, 0x39, ' ', ' '),
];

fn us_char(c: char) -> Option<(Scan, char, char)> {
    US.iter().find(|u| u.2 == c || u.3 == c).map(|u| (k(u.1), u.2, u.3))
}
fn us_key(usage: u16) -> Option<(Scan, char, char)> {
    US.iter().find(|u| u.0 == usage).map(|u| (k(u.1), u.2, u.3))
}

/// The PC scan code for a key's USB HID usage, as on a US keyboard.
pub fn scan_code(usage: u16) -> Option<Scan> {
    special(usage).or_else(|| us_key(usage).map(|u| u.0)).or(match usage {
        0xe0 => Some(CTRL),
        0xe1 => Some(SHIFT),
        0xe2 => Some(ALT),
        0xe3 | 0xe7 => Some(WIN),
        0xe4 => Some(e0(0x1d)),
        0xe5 => Some(k(0x36)),
        0xe6 => Some(e0(0x38)),
        _ => None,
    })
}

pub struct Input {
    db: Database,
    /// Which scan code each held key was sent as.
    held: HashMap<u16, Scan>,
    mods: Vec<Scan>,
    out: Vec<FastPathInputEvent>,
    sender: Option<RdpInputSender>,
    /// Connected. Otherwise input is thrown away.
    up: bool,
    /// Where the pointer goes with the next movement.
    move_to: Option<MousePosition>,
    last_move: Option<Instant>,
    move_every: Duration,
    /// Scrolled less than one unit so far.
    scrolled: (f32, f32),
}

impl Input {
    pub fn new(slow: bool) -> Self {
        Self {
            db: Database::new(),
            held: HashMap::new(),
            mods: Vec::new(),
            out: Vec::new(),
            sender: None,
            up: false,
            move_to: None,
            last_move: None,
            move_every: Duration::from_millis(if slow { 50 } else { 12 }),
            scrolled: (0.0, 0.0),
        }
    }

    pub fn set_sender(&mut self, s: Option<RdpInputSender>) {
        self.reset(false);
        self.sender = s;
    }

    pub fn sender(&self) -> Option<RdpInputSender> {
        self.sender.clone()
    }

    /// Forgets everything: a new connection starts with nothing held.
    fn reset(&mut self, up: bool) {
        self.db = Database::new();
        self.held.clear();
        self.mods.clear();
        self.out.clear();
        self.move_to = None;
        self.scrolled = (0.0, 0.0);
        self.up = up;
    }

    pub fn connected(&mut self) {
        self.reset(true);
        // Both sides start with Caps Lock off and Num Lock on; capitals arrive as typed.
        self.out.push(ironrdp::input::synchronize_event(false, true, false, false));
    }

    pub fn close(&mut self) {
        self.reset(false);
        if let Some(s) = &self.sender {
            s.request_close();
        }
    }

    /// Sends what is waiting; keeps it for later if the connection is busy.
    pub fn flush(&mut self) {
        if self.last_move.is_none_or(|t| t.elapsed() >= self.move_every) {
            self.settle();
        }
        let Some(sender) = &self.sender else { return };
        while !self.out.is_empty() {
            let n = self.out.len().min(15);
            let part = self.out[..n].iter().cloned().collect();
            if sender.try_send(RdpInputEvent::FastPath(part)).is_err() {
                break;
            }
            self.out.drain(..n);
        }
    }

    /// When to call [`Input::flush`] again, if something is waiting.
    pub fn next_flush(&self) -> Option<Instant> {
        if !self.up {
            None
        } else if !self.out.is_empty() {
            Some(Instant::now() + Duration::from_millis(20))
        } else {
            self.move_to.and(self.last_move).map(|t| t + self.move_every)
        }
    }

    fn op(&mut self, op: Operation) {
        let release = matches!(op, Operation::KeyReleased(_) | Operation::UnicodeKeyReleased(_) | Operation::MouseButtonReleased(_));
        if self.up && (release || self.out.len() < MAX_WAITING) {
            self.out.extend(self.db.apply([op]));
        }
    }

    // ----------------------------------------------------------- mouse --

    pub fn mouse_move(&mut self, x: u16, y: u16) {
        if self.up {
            self.move_to = Some(MousePosition { x, y });
        }
    }

    /// Moves the pointer now, so that what follows happens at the right place.
    fn settle(&mut self) {
        if let Some(p) = self.move_to.take() {
            self.last_move = Some(Instant::now());
            self.op(Operation::MouseMove(p));
        }
    }

    pub fn button(&mut self, b: Button, down: bool) {
        self.settle();
        let b = match b {
            Button::Left => MouseButton::Left,
            Button::Middle => MouseButton::Middle,
            Button::Right => MouseButton::Right,
            Button::Back => MouseButton::X1,
            Button::Forward => MouseButton::X2,
        };
        self.op(if down { Operation::MouseButtonPressed(b) } else { Operation::MouseButtonReleased(b) });
    }

    pub fn scroll(&mut self, x: f32, y: f32) {
        if !self.up || !x.is_finite() || !y.is_finite() {
            return;
        }
        self.settle();
        let units = |points: f32| points.clamp(-9999.0, 9999.0) * PER_POINT;
        let (x, y) = (self.scrolled.0 + units(x), self.scrolled.1 + units(y));
        self.scrolled = (x.fract(), y.fract());
        // The other way round sideways: a positive wheel turn goes to the right.
        for (is_vertical, units) in [(true, y as i32), (false, (x as i32).saturating_neg())] {
            let mut left = units.clamp(-120 * MAX_NOTCHES, 120 * MAX_NOTCHES);
            while left != 0 {
                let step = left.clamp(-120, 120);
                left -= step;
                self.op(Operation::WheelRotations(WheelRotations { is_vertical, rotation_units: step as i16 }));
            }
        }
    }

    // -------------------------------------------------------- keyboard --

    fn set(&mut self, s: Scan, down: bool) {
        let sc = Scancode::from_u8(s.extended, s.code);
        self.op(if down { Operation::KeyPressed(sc) } else { Operation::KeyReleased(sc) });
    }

    fn tap(&mut self, s: Scan) {
        self.set(s, true);
        self.set(s, false);
    }

    /// Presses the keys together, e.g. Ctrl+Alt+Del.
    pub fn combo(&mut self, keys: &[Scan]) {
        for (_, s) in std::mem::take(&mut self.held) {
            self.set(s, false);
        }
        self.sync_mods(Mods::default());
        for s in keys {
            self.set(*s, true);
        }
        for s in keys.iter().rev() {
            self.set(*s, false);
        }
    }

    fn sync_mods(&mut self, m: Mods) {
        let want = [(m.ctrl || m.cmd, CTRL), (m.shift, SHIFT), (m.alt, ALT), (m.win, WIN)];
        self.hold(want.into_iter().filter(|(on, _)| *on).map(|(_, s)| s).collect());
    }

    /// Holds exactly these modifier keys.
    fn hold(&mut self, want: Vec<Scan>) {
        for s in std::mem::take(&mut self.mods) {
            if want.contains(&s) {
                self.mods.push(s);
            } else {
                self.set(s, false);
            }
        }
        for s in want {
            if !self.mods.contains(&s) {
                self.set(s, true);
                self.mods.push(s);
            }
        }
    }

    /// Releases every key and mouse button.
    pub fn release_all(&mut self) {
        self.settle();
        self.held.clear();
        self.mods.clear();
        if self.up {
            self.out.extend(self.db.release_all());
        }
    }

    /// Text that isn't a US key: Alt must not turn it into a menu shortcut.
    fn typed(&mut self, t: &str) {
        let alt = self.mods.contains(&ALT);
        if alt {
            self.set(ALT, false);
        }
        for c in t.chars().filter(|c| !c.is_control()) {
            self.op(Operation::UnicodeKeyPressed(c));
            self.op(Operation::UnicodeKeyReleased(c));
        }
        if alt {
            self.set(ALT, true);
        }
    }

    pub fn key(&mut self, e: &KeyEvent<'_>) {
        self.settle();
        if !e.down {
            if let Some(s) = self.held.remove(&e.usage) {
                self.set(s, false);
            }
            return self.sync_mods(e.mods);
        }
        let m = e.mods;
        self.sync_mods(m);
        if let Some(s) = special(e.usage) {
            self.held.insert(e.usage, s);
            return self.set(s, true);
        }
        // UIKit names keys without text like this; the ones we know are above.
        let text = e.text.filter(|t| !t.is_empty() && !t.starts_with("UIKeyInput"));
        let us = e.base.and_then(us_char).or_else(|| us_key(e.usage));
        let one = text.and_then(|t| {
            let mut c = t.chars();
            c.next().filter(|_| c.next().is_none())
        });
        let same = matches!((us, one), (Some((_, lo, up)), Some(c)) if c == if m.shift { up } else { lo });
        // Option+L is "@" on a German keyboard: that is typing. Otherwise Option is Alt.
        let option_typing = m.alt && !same && one.is_some_and(|c| c.is_ascii_punctuation());
        match (us, text) {
            (Some((s, ..)), _) if m.ctrl || m.cmd || m.win || same || (m.alt && !option_typing) => {
                self.set(s, true);
                if m.cmd {
                    self.set(s, false); // the system may not report the release
                } else {
                    self.held.insert(e.usage, s);
                }
            }
            (_, Some(t)) => self.typed(t),
            // From a key bar, which only says which key.
            (Some((s, ..)), None) if e.base.is_none() => {
                self.set(s, true);
                self.held.insert(e.usage, s);
            }
            _ => {}
        }
    }

    /// Types text from an on-screen keyboard. Returns false, having typed
    /// nothing, if it is too long or can't be sent now.
    pub fn text(&mut self, t: &str, mods: Mods) -> bool {
        if !self.up || t.chars().count() > MAX_TEXT || self.out.len() + MAX_TEXT * 4 > MAX_WAITING {
            return false;
        }
        self.settle();
        let before = self.mods.clone();
        let shortcut = mods.ctrl || mods.cmd || mods.alt || mods.win;
        for c in t.replace("\r\n", "\n").chars() {
            let key = match c {
                '\n' | '\r' => Some((ENTER, false)),
                '\t' => Some((k(0x0f), false)),
                '\u{8}' | '\u{7f}' => Some((k(0x0e), false)),
                // Ctrl with a capital from the on-screen keyboard is still just Ctrl.
                _ => us_char(c).map(|(s, lo, _)| (s, c != lo && !(shortcut && c.is_ascii_uppercase()))),
            };
            match key {
                Some((s, shift)) => {
                    self.sync_mods(Mods { shift: mods.shift || shift, ..mods });
                    self.tap(s);
                }
                None => {
                    self.sync_mods(mods);
                    self.typed(c.encode_utf8(&mut [0; 4]));
                }
            }
        }
        self.hold(before);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp::pdu::input::fast_path::KeyboardFlags;

    #[derive(Debug, PartialEq, Clone)]
    enum K {
        Down(u8),
        Up(u8),
        Text(u16),
        Mouse(i16, u16, u16),
    }

    fn up() -> Input {
        let mut i = Input::new(false);
        i.reset(true);
        i
    }

    fn take(i: &mut Input) -> Vec<K> {
        std::mem::take(&mut i.out)
            .into_iter()
            .filter_map(|e| match e {
                FastPathInputEvent::KeyboardEvent(f, c) => Some(if f.contains(KeyboardFlags::RELEASE) { K::Up(c) } else { K::Down(c) }),
                FastPathInputEvent::UnicodeKeyboardEvent(f, c) if !f.contains(KeyboardFlags::RELEASE) => Some(K::Text(c)),
                FastPathInputEvent::MouseEvent(m) => Some(K::Mouse(m.number_of_wheel_rotation_units, m.x_position, m.y_position)),
                _ => None,
            })
            .collect()
    }

    const NONE: Mods = Mods { ctrl: false, shift: false, alt: false, cmd: false, win: false };
    const OPT: Mods = Mods { alt: true, ..NONE };

    fn press(i: &mut Input, usage: u16, base: char, text: &str, mods: Mods) {
        i.key(&KeyEvent { usage, down: true, base: Some(base), text: Some(text), mods });
    }
    fn release(i: &mut Input, usage: u16, mods: Mods) {
        i.key(&KeyEvent { usage, down: false, base: None, text: None, mods });
    }

    #[test]
    fn ordinary_typing_uses_key_presses() {
        let mut i = up();
        press(&mut i, 0x04, 'a', "a", NONE);
        release(&mut i, 0x04, NONE);
        assert_eq!(take(&mut i), [K::Down(0x1e), K::Up(0x1e)]);
        // Shift+1 = "!", whether the system says "1" or "!" for the key itself
        for base in ['1', '!'] {
            press(&mut i, 0x1e, base, "!", Mods { shift: true, ..NONE });
            assert_eq!(take(&mut i), [K::Down(0x2a), K::Down(0x02)]);
            release(&mut i, 0x1e, NONE);
            assert_eq!(take(&mut i), [K::Up(0x02), K::Up(0x2a)]);
        }
        // Keys without text, as UIKit reports them
        press(&mut i, 0x50, 'U', "UIKeyInputLeftArrow", NONE);
        release(&mut i, 0x50, NONE);
        assert_eq!(take(&mut i), [K::Down(0x4b), K::Up(0x4b)]);
        i.key(&KeyEvent { usage: 0x70, down: true, base: None, text: Some("UIKeyInputF21"), mods: NONE });
        assert_eq!(take(&mut i), []);
    }

    #[test]
    fn other_layouts_type_what_they_say() {
        let mut i = up();
        // French keyboard: the key at the US "Q" types "a"
        press(&mut i, 0x14, 'a', "a", NONE);
        release(&mut i, 0x14, NONE);
        assert_eq!(take(&mut i), [K::Down(0x1e), K::Up(0x1e)]);
        // "é" does not exist on a US keyboard; Caps Lock "B" neither without Shift
        press(&mut i, 0x1f, 'é', "é", NONE);
        assert_eq!(take(&mut i), [K::Text(0xe9)]);
        press(&mut i, 0x05, 'b', "B", NONE);
        assert_eq!(take(&mut i), [K::Text(b'B' as u16)]);
        // German keyboard: Option+L = "@", typed without Alt
        press(&mut i, 0x0f, 'l', "@", OPT);
        assert_eq!(take(&mut i), [K::Down(0x38), K::Up(0x38), K::Text(b'@' as u16), K::Down(0x38)]);
    }

    #[test]
    fn shortcuts() {
        let cmd = Mods { cmd: true, ..NONE };
        let mut i = up();
        press(&mut i, 0x06, 'c', "c", cmd);
        assert_eq!(take(&mut i), [K::Down(0x1d), K::Down(0x2e), K::Up(0x2e)]);
        release(&mut i, 0x06, NONE);
        assert_eq!(take(&mut i), [K::Up(0x1d)]);
        // Ctrl+Alt+Del from the key bar: keys without text
        let (ctrl, both) = (Mods { ctrl: true, ..NONE }, Mods { ctrl: true, alt: true, ..NONE });
        for (usage, down, mods) in [(0xe0, true, ctrl), (0xe2, true, both), (0x4c, true, both), (0x4c, false, both), (0xe2, false, ctrl), (0xe0, false, NONE)] {
            i.key(&KeyEvent { usage, down, base: None, text: None, mods });
        }
        let del = take(&mut i);
        assert_eq!(del, [K::Down(0x1d), K::Down(0x38), K::Down(0x53), K::Up(0x53), K::Up(0x38), K::Up(0x1d)]);
        i.key(&KeyEvent { usage: 0x04, down: true, base: None, text: None, mods: NONE });
        i.key(&KeyEvent { usage: 0x04, down: false, base: None, text: None, mods: NONE });
        assert_eq!(take(&mut i), [K::Down(0x1e), K::Up(0x1e)]);
        // Option+F opens a menu although the iPad would type "ƒ"
        press(&mut i, 0x09, 'f', "ƒ", OPT);
        assert_eq!(take(&mut i), [K::Down(0x38), K::Down(0x21)]);
        i.release_all();
        let released = take(&mut i);
        assert!(released.contains(&K::Up(0x38)) && released.contains(&K::Up(0x21)), "{released:?}");
        i.combo(COMBOS[0].1);
        assert_eq!(take(&mut i), [K::Down(0x1d), K::Down(0x38), K::Down(0x53), K::Up(0x53), K::Up(0x38), K::Up(0x1d)]);
    }

    #[test]
    fn text_from_the_screen_keyboard() {
        let mut i = up();
        assert!(i.text("aB\n", NONE));
        assert_eq!(
            take(&mut i),
            [K::Down(0x1e), K::Up(0x1e), K::Down(0x2a), K::Down(0x30), K::Up(0x30), K::Up(0x2a), K::Down(0x1c), K::Up(0x1c)]
        );
        // Outside the basic characters: two units
        assert!(i.text("é😀", NONE));
        assert_eq!(take(&mut i), [K::Text(0xe9), K::Text(0xd83d), K::Text(0xde00)]);
        // With Ctrl switched on in the toolbar, also if the keyboard says "C"
        for t in ["c", "C"] {
            assert!(i.text(t, Mods { ctrl: true, ..NONE }));
            assert_eq!(take(&mut i), [K::Down(0x1d), K::Down(0x2e), K::Up(0x2e), K::Up(0x1d)]);
        }
        assert!(!i.text(&"x".repeat(MAX_TEXT + 1), NONE));
        assert_eq!(take(&mut i), []);
    }

    #[test]
    fn every_key_has_its_own_code() {
        let codes: Vec<_> = (0..0xe3).filter_map(scan_code).collect();
        for (n, c) in codes.iter().enumerate() {
            assert!(!codes[..n].contains(c), "{c:?} twice");
        }
        assert_eq!(codes.len(), 48 + 32 + 3);
        assert_eq!(scan_code(0x43), Some(k(0x44))); // F10
        assert_eq!(scan_code(0x6a), Some(k(0x66))); // F15
    }

    #[test]
    fn the_pointer_is_in_place_before_a_click() {
        let mut i = up();
        i.mouse_move(5, 6);
        i.flush();
        i.mouse_move(7, 8);
        i.flush();
        assert_eq!(take(&mut i), [K::Mouse(0, 5, 6)], "the second movement waits a little");
        assert!(i.next_flush().is_some());
        i.button(Button::Left, true);
        i.button(Button::Left, false);
        assert_eq!(take(&mut i), [K::Mouse(0, 7, 8), K::Mouse(0, 7, 8), K::Mouse(0, 7, 8)]);
        assert!(i.next_flush().is_none());
        i.scroll(0.0, -125.0);
        assert_eq!(take(&mut i), [K::Mouse(-120, 7, 8), K::Mouse(-120, 7, 8), K::Mouse(-60, 7, 8)]);
        for _ in 0..10 {
            i.scroll(0.25, 0.0); // slowly: adds up to 6 units to the left
        }
        let left: i16 = take(&mut i).iter().map(|k| if let K::Mouse(n, ..) = k { *n } else { 0 }).sum();
        assert!((-6..=-5).contains(&left), "{left}");
        i.scroll(f32::NAN, 1.0);
        i.scroll(0.0, f32::MAX);
        assert_eq!(take(&mut i).len(), MAX_NOTCHES as usize);
        i.scroll(0.0, 50.0);
        assert_eq!(take(&mut i).len(), 1);
    }

    #[test]
    fn a_stuck_connection_leaves_no_key_held() {
        let mut i = up();
        press(&mut i, 0x04, 'a', "a", NONE);
        for _ in 0..MAX_WAITING {
            i.scroll(0.0, 50.0);
        }
        let full = i.out.len();
        assert!(full <= MAX_WAITING + 1);
        press(&mut i, 0x05, 'b', "b", NONE);
        assert_eq!(i.out.len(), full, "nothing new is pressed");
        assert!(!i.text("x", NONE));
        release(&mut i, 0x04, NONE);
        release(&mut i, 0x05, NONE);
        assert_eq!(take(&mut i).last(), Some(&K::Up(0x1e)));
        // Not connected: nothing is kept for later.
        i.reset(false);
        press(&mut i, 0x04, 'a', "a", NONE);
        i.mouse_move(1, 1);
        i.button(Button::Left, true);
        assert!(i.out.is_empty() && !i.text("x", NONE));
    }
}
