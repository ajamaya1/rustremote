//! VNC session as a tab inside the main window: the network side is the
//! library's `session` supervisor (reconnects, latency tuning); this file
//! renders the framebuffer into an egui texture and maps egui input to RFB.
//!
//! The egui -> RFB translation lives in `Input`, which only appends bytes to
//! a buffer, so it is unit-tested without a window or a server.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, ColorImage, Context, CursorIcon, Event, EventFilter, FontId, Key, Modifiers,
    MouseWheelUnit, PointerButton, Pos2, Rect, Sense, TextureHandle, TextureOptions, Vec2,
};
use rustremote::fill::{self, Fill, Press, Target, Way};
use rustremote::net::Shared;
use rustremote::session::{self, Event as SessEvent};
use rustremote::{keys, rfb};

use crate::theme;
use crate::launch::ResolvedCreds;
use crate::store::Session as StoredSession;
use crate::tabs::{behind_dialog, TabHost, TabSession, TabStatus, Wake, LINK_CHANGED, NOT_CONNECTED};
use zeroize::Zeroizing;

const MAX_LOG: usize = 200;
/// Live video: points per notch of the wheel.
const POINTS_PER_NOTCH: f32 = 30.0;
/// Touchpad / pixel scrolling: points per wheel "click" sent to the Mac.
const POINTS_PER_CLICK: f32 = 50.0;

// ------------------------------------------------------------ key mapping --

/// Non-text keys that are sent as plain press/release.
pub fn special_keysym(k: Key) -> Option<u32> {
    use Key::*;
    Some(match k {
        Backspace => 0xff08,
        Tab => 0xff09,
        Enter => 0xff0d,
        Escape => 0xff1b,
        Insert => 0xff63,
        Delete => 0xffff,
        Home => 0xff50,
        End => 0xff57,
        PageUp => 0xff55,
        PageDown => 0xff56,
        ArrowLeft => 0xff51,
        ArrowUp => 0xff52,
        ArrowRight => 0xff53,
        ArrowDown => 0xff54,
        F1 => 0xffbe, F2 => 0xffbf, F3 => 0xffc0, F4 => 0xffc1, F5 => 0xffc2,
        F6 => 0xffc3, F7 => 0xffc4, F8 => 0xffc5, F9 => 0xffc6, F10 => 0xffc7,
        F11 => 0xffc8, F12 => 0xffc9, F13 => 0xffca, F14 => 0xffcb, F15 => 0xffcc,
        _ => return None,
    })
}

/// Unshifted keysym of a text key; used only while Ctrl/Alt is held (shortcuts
/// like Cmd+C). Plain typing goes through `Event::Text` so layouts/Shift work.
pub fn printable_keysym(k: Key) -> Option<u32> {
    use Key::*;
    let c = match k {
        A => 'a', B => 'b', C => 'c', D => 'd', E => 'e', F => 'f', G => 'g', H => 'h',
        I => 'i', J => 'j', K => 'k', L => 'l', M => 'm', N => 'n', O => 'o', P => 'p',
        Q => 'q', R => 'r', S => 's', T => 't', U => 'u', V => 'v', W => 'w', X => 'x',
        Y => 'y', Z => 'z',
        Num0 => '0', Num1 => '1', Num2 => '2', Num3 => '3', Num4 => '4',
        Num5 => '5', Num6 => '6', Num7 => '7', Num8 => '8', Num9 => '9',
        Space => ' ', Backtick => '`', Backslash => '\\', Comma => ',', Equals => '=',
        OpenBracket => '[', CloseBracket => ']', Minus => '-', Period => '.',
        Semicolon => ';', Slash => '/', Quote => '\'',
        _ => return None,
    };
    Some(c as u32)
}

/// Which modifier keysyms should be held for this modifier state. With `swap`
/// the Windows Ctrl acts as Command (so Ctrl+C/V/Tab behave like on a Mac).
pub fn modifier_keysyms(m: Modifiers, swap: bool) -> Vec<u32> {
    let mut v = Vec::new();
    if m.shift {
        v.push(keys::SHIFT_L);
    }
    if m.ctrl {
        v.push(if swap { keys::SUPER_L } else { keys::CONTROL_L });
    }
    if m.alt {
        v.push(keys::ALT_L);
    }
    if m.mac_cmd {
        v.push(keys::SUPER_L);
    }
    v
}

/// Pointer position in remote-screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ptr {
    pub x: u16,
    pub y: u16,
    pub inside: bool,
}

/// Maps a screen position to remote pixels, given where the image is drawn.
pub fn map_pointer(pos: Pos2, img_min: Pos2, scale: f32, fbw: usize, fbh: usize) -> Option<Ptr> {
    if scale <= 0.0 || fbw == 0 || fbh == 0 {
        return None;
    }
    let fx = (pos.x - img_min.x) / scale;
    let fy = (pos.y - img_min.y) / scale;
    Some(Ptr {
        x: fx.clamp(0.0, (fbw - 1) as f32) as u16,
        y: fy.clamp(0.0, (fbh - 1) as f32) as u16,
        inside: fx >= 0.0 && fy >= 0.0 && fx < fbw as f32 && fy < fbh as f32,
    })
}

/// Where the image goes inside `avail`: scaled to fit, aspect preserved,
/// centred. Unless `fill`, it is never enlarged beyond 1 remote pixel per
/// physical pixel.
pub fn fit_rect(avail: Rect, fbw: usize, fbh: usize, ppp: f32, fill: bool) -> (Rect, f32) {
    if fbw == 0 || fbh == 0 || avail.width() <= 0.0 || avail.height() <= 0.0 {
        return (Rect::from_min_size(avail.min, Vec2::ZERO), 1.0);
    }
    let mut s = (avail.width() / fbw as f32).min(avail.height() / fbh as f32);
    if !fill {
        s = s.min(1.0 / ppp.max(0.1));
    }
    let size = Vec2::new(fbw as f32 * s, fbh as f32 * s);
    (Rect::from_center_size(avail.center(), size), s)
}

// ----------------------------------------------------------- input encoder --

/// Turns egui input into RFB client messages (appended to an internal buffer).
pub struct Input {
    pub swap: bool,
    out: Vec<u8>,
    held_mods: Vec<u32>,
    held_keys: HashMap<Key, u32>,
    mask: u8,
    last: Option<(u8, u16, u16)>,
    last_time: Instant,
    pending_move: bool,
    wheel_acc: (f32, f32),
    /// Connected in live video mode, which scrolls smoothly.
    pub live: bool,
}

impl Input {
    pub fn new(swap: bool) -> Self {
        Self {
            swap,
            out: Vec::new(),
            held_mods: Vec::new(),
            held_keys: HashMap::new(),
            mask: 0,
            last: None,
            last_time: Instant::now(),
            pending_move: false,
            wheel_acc: (0.0, 0.0),
            live: false,
        }
    }

    /// Everything queued so far (send it as one packet).
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    pub fn has_held(&self) -> bool {
        !self.held_mods.is_empty() || !self.held_keys.is_empty() || self.mask != 0
    }

    /// A throttled pointer move is waiting for its slot.
    pub fn pending_move(&self) -> bool {
        self.pending_move
    }

    pub fn buttons(&self) -> u8 {
        self.mask
    }

    fn key_msg(&mut self, down: bool, sym: u32) {
        self.out.extend(rfb::key_event(down, sym));
    }

    /// Make the remote's held modifiers match `m`.
    pub fn sync_mods(&mut self, m: Modifiers) {
        let want = modifier_keysyms(m, self.swap);
        let release: Vec<u32> = self.held_mods.iter().rev().copied().filter(|s| !want.contains(s)).collect();
        for s in release {
            self.key_msg(false, s);
            self.held_mods.retain(|h| *h != s);
        }
        for s in want {
            if !self.held_mods.contains(&s) {
                self.key_msg(true, s);
                self.held_mods.push(s);
            }
        }
    }

    pub fn key(&mut self, key: Key, pressed: bool, m: Modifiers) {
        if pressed {
            self.sync_mods(m);
            let combo = m.ctrl || m.alt || m.mac_cmd;
            let sym = special_keysym(key).or_else(|| if combo { printable_keysym(key) } else { None });
            if let Some(sym) = sym {
                self.held_keys.insert(key, sym);
                self.key_msg(true, sym); // repeats arrive as further presses
            }
        } else {
            if let Some(sym) = self.held_keys.remove(&key) {
                self.key_msg(false, sym);
            }
            self.sync_mods(m);
        }
    }

    /// Typed characters (already shifted / layout-translated by the OS).
    pub fn text(&mut self, s: &str, m: Modifiers) {
        self.sync_mods(m);
        for c in s.chars() {
            if let Some(sym) = keys::char_keysym(c as u32) {
                self.key_msg(true, sym);
                self.key_msg(false, sym);
            }
        }
    }

    /// Tap a letter with the current modifiers (egui reports Ctrl+C/X/V as
    /// Copy/Cut/Paste events instead of key events).
    pub fn shortcut(&mut self, ch: char, m: Modifiers) {
        self.sync_mods(m);
        self.key_msg(true, ch as u32);
        self.key_msg(false, ch as u32);
    }

    /// Release every key and button (focus lost, tab hidden).
    pub fn release_all(&mut self) {
        let keys: Vec<u32> = self.held_keys.drain().map(|(_, s)| s).collect();
        for s in keys {
            self.key_msg(false, s);
        }
        let mods: Vec<u32> = self.held_mods.drain(..).rev().collect();
        for s in mods {
            self.key_msg(false, s);
        }
        if self.mask != 0 {
            self.mask = 0;
            if let Some((_, x, y)) = self.last {
                self.out.extend(rfb::pointer_event(0, x, y));
                self.last = Some((0, x, y));
            }
        }
        self.pending_move = false;
    }

    /// Forget everything without sending (the server forgot it on disconnect).
    pub fn reset(&mut self) {
        self.out.clear();
        self.held_keys.clear();
        self.held_mods.clear();
        self.mask = 0;
        self.last = None;
        self.pending_move = false;
    }

    fn send_pointer(&mut self, p: Ptr, now: Instant) {
        self.out.extend(rfb::pointer_event(self.mask, p.x, p.y));
        self.last = Some((self.mask, p.x, p.y));
        self.last_time = now;
        self.pending_move = false;
    }

    /// Plain pointer movement, rate limited to `interval`.
    pub fn moved(&mut self, p: Ptr, interval: Duration, now: Instant) {
        let moved = self.last.is_none_or(|(_, x, y)| (x, y) != (p.x, p.y));
        if !moved {
            self.pending_move = false;
        } else if self.last.is_none() || now.duration_since(self.last_time) >= interval {
            self.send_pointer(p, now);
        } else {
            self.pending_move = true;
        }
    }

    /// Button press/release (`bit`: 1 left, 2 middle, 4 right); sent at once.
    pub fn button(&mut self, bit: u8, pressed: bool, p: Ptr, now: Instant) {
        let before = self.mask;
        if pressed {
            self.mask |= bit;
        } else {
            self.mask &= !bit;
        }
        if self.mask != before {
            self.send_pointer(p, now);
        }
    }

    /// Scroll wheel -> buttons 4/5 (vertical), 6/7 (horizontal). Positive
    /// egui deltas move the content down/right, i.e. scroll up/left.
    pub fn wheel(&mut self, unit: MouseWheelUnit, delta: Vec2, p: Ptr, now: Instant) {
        if self.live {
            let points = match unit {
                MouseWheelUnit::Point => 1.0,
                MouseWheelUnit::Line => POINTS_PER_NOTCH,
                MouseWheelUnit::Page => POINTS_PER_NOTCH * 10.0,
            };
            let (x, y) = (self.wheel_acc.0 + delta.x * points, self.wheel_acc.1 + delta.y * points);
            self.wheel_acc = (x.fract(), y.fract());
            if x.trunc() != 0.0 || y.trunc() != 0.0 {
                self.out.extend(rustremote::hp::scroll(p.x, p.y, x as i32, y as i32));
            }
            return;
        }
        let clicks = |acc: &mut f32, d: f32| -> (usize, bool) {
            if d == 0.0 {
                return (0, true);
            }
            match unit {
                MouseWheelUnit::Line | MouseWheelUnit::Page => ((d.abs().round() as usize).max(1), d > 0.0),
                MouseWheelUnit::Point => {
                    if *acc != 0.0 && (*acc > 0.0) != (d > 0.0) {
                        *acc = 0.0;
                    }
                    *acc += d;
                    let n = (acc.abs() / POINTS_PER_CLICK) as usize;
                    *acc -= n as f32 * POINTS_PER_CLICK * acc.signum();
                    (n, d > 0.0)
                }
            }
        };
        let (mut ax, mut ay) = self.wheel_acc;
        let (ny, up) = clicks(&mut ay, delta.y);
        let (nx, left) = clicks(&mut ax, delta.x);
        self.wheel_acc = (ax, ay);
        let burst = |bit: u8, n: usize, this: &mut Self| {
            for _ in 0..n {
                this.out.extend(rfb::pointer_event(this.mask | bit, p.x, p.y));
                this.out.extend(rfb::pointer_event(this.mask, p.x, p.y));
            }
        };
        if ny > 0 {
            burst(if up { 8 } else { 16 }, ny, self);
        }
        if nx > 0 {
            burst(if left { 32 } else { 64 }, nx, self);
        }
        if ny > 0 || nx > 0 {
            self.last = Some((self.mask, p.x, p.y));
            self.last_time = now;
        }
    }
}

// ---------------------------------------------------------------- imaging --

impl Speed {
    fn show(&mut self, sh: &Shared, ctx: &Context) -> &str {
        let t = self.since.elapsed();
        if t >= Duration::from_secs(1) {
            let n = sh.pictures.load(Ordering::Relaxed);
            let fps = (n.saturating_sub(self.pictures) as f64 / t.as_secs_f64()).round();
            let ms = sh.rtt_us.load(Ordering::Relaxed).div_ceil(1000);
            self.text = format!("{fps} fps, {ms} ms");
            (self.since, self.pictures) = (Instant::now(), n);
            let now = [n, sh.bytes.load(Ordering::Relaxed), sh.receive_us.load(Ordering::Relaxed)];
            let secs = self.logged.0.elapsed().as_secs_f64();
            if secs >= 10.0 {
                let d: Vec<u64> = now.iter().zip(self.logged.1).map(|(a, b)| a.saturating_sub(b)).collect();
                if d[0] >= 30 {
                    self.note = Some(format!("Speed: {:.0} fps, {ms} ms round trip, {} KB and {:.1} ms to receive per picture", d[0] as f64 / secs, d[1] / d[0] / 1024, d[2] as f64 / d[0] as f64 / 1e3));
                }
                self.logged = (Instant::now(), now);
            }
            if fps > 0.0 {
                ctx.request_repaint_after(Duration::from_millis(1050)); // back to 0 when it's still
            }
        }
        &self.text
    }
}

fn color(p: u32) -> Color32 {
    Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, p as u8)
}

/// Copies a sub-rectangle of a `0x00RRGGBB` buffer into an egui image.
pub fn rect_image(pixels: &[u32], stride: usize, x: usize, y: usize, w: usize, h: usize) -> ColorImage {
    let mut v = Vec::with_capacity(w * h);
    for row in y..y + h {
        v.extend(pixels[row * stride + x..row * stride + x + w].iter().map(|&p| color(p)));
    }
    ColorImage { size: [w, h], pixels: v }
}

/// Every how many pixels to take so a `w` x `h` screen fits in a texture.
pub(crate) fn texture_step(w: usize, h: usize, max_side: usize) -> usize {
    w.max(h).div_ceil(max_side.max(1)).max(1)
}

/// The whole screen, taking every `step`th pixel.
pub(crate) fn shrunk_image(pixels: &[u32], w: usize, h: usize, step: usize) -> ColorImage {
    let mut v = Vec::with_capacity(w.div_ceil(step) * h.div_ceil(step));
    for row in (0..h).step_by(step) {
        v.extend(pixels[row * w..(row + 1) * w].iter().step_by(step).map(|&p| color(p)));
    }
    ColorImage { size: [w.div_ceil(step), h.div_ceil(step)], pixels: v }
}

#[cfg(test)]
mod texture_tests {
    use super::*;

    #[test]
    fn oversized_screens_are_shrunk_to_fit() {
        assert_eq!(texture_step(1920, 1080, 2048), 1);
        for (w, h) in [(16384, 1), (1, 16384), (8193, 4000)] {
            let img = shrunk_image(&vec![0; w * h], w, h, texture_step(w, h, 8192));
            assert!(img.size[0] <= 8192 && img.size[1] <= 8192);
            assert_eq!(img.pixels.len(), img.size[0] * img.size[1]);
        }
    }
}

/// Text the server chose, for one line of the log.
fn server_text(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).take(100).collect()
}

struct CursorTex {
    #[cfg(windows)]
    shape: rustremote::decode::Cursor,
    #[cfg(windows)]
    native: Option<crate::wincursor::NativeCursor>,
    tex: TextureHandle,
    size: Vec2,
    hot: Vec2,
}

// ------------------------------------------------------------- the tab -----

enum Msg {
    Connected { shared: Arc<Shared>, desc: String, name: String, pointer_interval: Duration },
    Failed(String),
    Event(SessEvent),
}

// ------------------------------------------------------- Mac commands ---

const CMD: u32 = keys::SUPER_L;
const OPT: u32 = keys::ALT_L;
const CTRL: u32 = keys::CONTROL_L;
const SHIFT: u32 = keys::SHIFT_L;
const K_TAB: u32 = 0xff09;
const K_RETURN: u32 = 0xff0d;
const K_ESC: u32 = 0xff1b;
const K_LEFT: u32 = 0xff51;
const K_UP: u32 = 0xff52;
const K_RIGHT: u32 = 0xff53;
const K_DOWN: u32 = 0xff54;
const K_F3: u32 = 0xffc0;

/// A Mac keyboard shortcut: modifiers held while `key` is tapped.
pub struct MacCombo {
    pub label: &'static str,
    pub keys: &'static str,
    pub mods: &'static [u32],
    pub key: u32,
}

const fn mc(label: &'static str, keys: &'static str, mods: &'static [u32], key: u32) -> MacCombo {
    MacCombo { label, keys, mods, key }
}

/// The "Mac" menu, in groups.
pub const MAC_MENU: &[(&str, &[MacCombo])] = &[
    (
        "Apps & windows",
        &[
            mc("App switcher", "⌘ Tab", &[CMD], K_TAB),
            mc("Next window of this app", "⌘ `", &[CMD], '`' as u32),
            mc("Close window", "⌘ W", &[CMD], 'w' as u32),
            mc("Minimize window", "⌘ M", &[CMD], 'm' as u32),
            mc("Hide app", "⌘ H", &[CMD], 'h' as u32),
            mc("Quit app", "⌘ Q", &[CMD], 'q' as u32),
            mc("Full screen on/off", "⌃ ⌘ F", &[CTRL, CMD], 'f' as u32),
            mc("Force Quit…", "⌥ ⌘ Esc", &[OPT, CMD], K_ESC),
        ],
    ),
    (
        "System",
        &[
            mc("Spotlight search", "⌘ Space", &[CMD], ' ' as u32),
            mc("Mission Control", "⌃ ↑", &[CTRL], K_UP),
            mc("App windows (App Exposé)", "⌃ ↓", &[CTRL], K_DOWN),
            mc("Show desktop", "⌘ F3", &[CMD], K_F3),
            mc("Previous desktop (Space)", "⌃ ←", &[CTRL], K_LEFT),
            mc("Next desktop (Space)", "⌃ →", &[CTRL], K_RIGHT),
            mc("Emoji & symbols", "⌃ ⌘ Space", &[CTRL, CMD], ' ' as u32),
            mc("Lock screen", "⌃ ⌘ Q", &[CTRL, CMD], 'q' as u32),
            mc("Log out…", "⇧ ⌘ Q", &[SHIFT, CMD], 'q' as u32),
        ],
    ),
    (
        "Screenshots (saved on the Mac)",
        &[
            mc("Whole screen", "⇧ ⌘ 3", &[SHIFT, CMD], '3' as u32),
            mc("Selected area", "⇧ ⌘ 4", &[SHIFT, CMD], '4' as u32),
            mc("Screenshot / recording toolbar", "⇧ ⌘ 5", &[SHIFT, CMD], '5' as u32),
        ],
    ),
    (
        "Control key (Terminal and editors)",
        &[
            mc("Interrupt", "⌃ C", &[CTRL], 'c' as u32),
            mc("End of input / exit shell", "⌃ D", &[CTRL], 'd' as u32),
            mc("Suspend", "⌃ Z", &[CTRL], 'z' as u32),
            mc("Clear screen", "⌃ L", &[CTRL], 'l' as u32),
            mc("Start of line", "⌃ A", &[CTRL], 'a' as u32),
            mc("End of line", "⌃ E", &[CTRL], 'e' as u32),
        ],
    ),
];

/// Bytes for pressing `mods`, tapping `key`, then releasing in reverse.
pub fn combo_bytes(mods: &[u32], key: u32) -> Vec<u8> {
    let mut out = Vec::new();
    for &m in mods {
        out.extend(rfb::key_event(true, m));
    }
    out.extend(rfb::key_event(true, key));
    out.extend(rfb::key_event(false, key));
    for &m in mods.iter().rev() {
        out.extend(rfb::key_event(false, m));
    }
    out
}

/// Characters that need Shift on a US keyboard.
fn needs_shift(c: char) -> bool {
    c.is_ascii_uppercase() || "~!@#$%^&*()_+{}|:\"<>?".contains(c)
}

/// Keystrokes that type `text` on the Mac (newline = Return, tab = Tab).
/// Control characters are skipped; returns (bytes, skipped count).
pub fn type_text_bytes(text: &str) -> (Vec<u8>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for c in text.chars() {
        let sym = match c {
            '\r' => continue,
            '\n' => Some(K_RETURN),
            '\t' => Some(K_TAB),
            _ => keys::char_keysym(c as u32),
        };
        match sym {
            Some(sym) if needs_shift(c) => out.extend(combo_bytes(&[SHIFT], sym)),
            Some(sym) => {
                out.extend(rfb::key_event(true, sym));
                out.extend(rfb::key_event(false, sym));
            }
            None => skipped += 1,
        }
    }
    (out, skipped)
}

/// Keystrokes that type a login on the Mac.
fn login_bytes(fill: &Fill) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(4 * 8 * (2 * fill::MAX + 2))); // no copies left behind
    for p in fill.presses() {
        match p {
            Press::Char(c) if needs_shift(c) => out.extend(combo_bytes(&[SHIFT], c as u32)),
            Press::Char(c) => out.extend(combo_bytes(&[], c as u32)), // plain ASCII: `Fill::check`
            Press::Tab => out.extend(combo_bytes(&[], K_TAB)),
            Press::Enter => out.extend(combo_bytes(&[], K_RETURN)),
        }
    }
    out
}

/// Keysym for a key name typed in the custom-shortcut box.
pub fn parse_key_name(name: &str) -> Option<u32> {
    let n = name.trim().to_lowercase();
    let mut chars = n.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        return keys::char_keysym(c as u32);
    }
    if let Some(f) = n.strip_prefix('f').and_then(|d| d.parse::<u32>().ok()) {
        if (1..=19).contains(&f) {
            return Some(0xffbe + f - 1);
        }
    }
    Some(match n.as_str() {
        "tab" => K_TAB,
        "space" => ' ' as u32,
        "esc" | "escape" => K_ESC,
        "return" | "enter" => K_RETURN,
        "delete" | "backspace" => 0xff08,
        "fwddelete" | "forwarddelete" | "del" => 0xffff,
        "up" => K_UP,
        "down" => K_DOWN,
        "left" => K_LEFT,
        "right" => K_RIGHT,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" | "pgup" => 0xff55,
        "pagedown" | "pgdn" => 0xff56,
        _ => return None,
    })
}

/// The "Custom shortcut" builder in the Mac menu.
#[derive(Default)]
struct CustomCombo {
    cmd: bool,
    opt: bool,
    ctrl: bool,
    shift: bool,
    key: String,
}

impl CustomCombo {
    fn mods(&self) -> Vec<u32> {
        let mut m = Vec::new();
        if self.ctrl {
            m.push(CTRL);
        }
        if self.opt {
            m.push(OPT);
        }
        if self.shift {
            m.push(SHIFT);
        }
        if self.cmd {
            m.push(CMD);
        }
        m
    }
}

pub struct VncTab {
    ctx: Context,
    wake: Wake,
    /// The window whose pointer shape this tab may have changed.
    #[cfg(windows)]
    cursor_on: isize,
    host: String,
    status: TabStatus,
    log: Arc<Mutex<Vec<String>>>,
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    shared: Option<Arc<Shared>>,
    pointer_interval: Duration,
    view_only: bool,
    /// Live video, which is encrypted. Otherwise the standard mode.
    live: bool,
    clipboard: bool,
    input: Input,
    tex: Option<(TextureHandle, [usize; 2])>,
    cursor: Option<CursorTex>,
    fill: bool,
    was_focused: bool,
    focus_requested: bool,
    last_clip: String,
    custom: CustomCombo,
    /// Counts connections, so a login picked for one isn't typed into the next.
    link: u64,
    /// Toolbar feedback, e.g. "Sent ⌘ Tab".
    notice: Option<(String, Instant)>,
    speed: Speed,
}

/// "30 fps, 42 ms", refreshed every second.
struct Speed {
    since: Instant,
    pictures: u64,
    text: String,
    /// For the log: since when, and the totals then.
    logged: (Instant, [u64; 3]),
    note: Option<String>,
}

impl VncTab {
    pub fn start(s: &StoredSession, c: &ResolvedCreds, ctx: &Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let wake = Wake::new(ctx);
        let cancel = Arc::new(AtomicBool::new(false));
        let live = s.vnc.live && rustremote::hp::SUPPORTED;
        let log = Arc::new(Mutex::new(vec![format!("Connecting to {}:{} ...", s.host, s.port)]));
        spawn_connect(
            s.host.clone(),
            s.port,
            c.username.clone(),
            c.password.clone(),
            s.vnc.quality,
            s.vnc.allow_public,
            s.vnc.allow_old_login,
            live,
            wake.clone(),
            tx,
            cancel.clone(),
        );
        Self {
            ctx: ctx.clone(),
            wake,
            #[cfg(windows)]
            cursor_on: 0,
            host: format!("{}:{}", s.host, s.port),
            status: TabStatus::Connecting,
            log,
            rx,
            cancel,
            shared: None,
            pointer_interval: Duration::from_millis(16),
            view_only: s.vnc.view_only,
            live,
            clipboard: s.vnc.clipboard,
            input: Input::new(!s.vnc.no_swap && !cfg!(target_os = "macos")),
            tex: None,
            cursor: None,
            fill: true,
            was_focused: false,
            focus_requested: false,
            last_clip: String::new(),
            custom: CustomCombo::default(),
            link: 0,
            notice: None,
            speed: Speed { since: Instant::now(), pictures: 0, text: String::new(), logged: (Instant::now(), [0; 3]), note: None },
        }
    }

    fn live_shared(&self) -> Option<Arc<Shared>> {
        match (&self.shared, &self.status) {
            (Some(s), TabStatus::Connected) if !self.view_only => Some(s.clone()),
            _ => None,
        }
    }

    /// Send raw key bytes to the Mac, then give the keyboard back to the screen.
    fn send_keys(&mut self, bytes: Vec<u8>, what: String) {
        let Some(sh) = self.live_shared() else { return };
        // Anything still held locally would mix into the shortcut.
        self.input.release_all();
        let mut out = self.input.take();
        out.extend(bytes);
        sh.input(&out);
        self.push_log(format!("Sent {what}"));
        self.notice = Some((format!("Sent {what}"), Instant::now()));
        self.focus_requested = false; // focus the screen again
    }

    fn mac_toolbar(&mut self, ui: &mut egui::Ui) {
        let enabled = self.live_shared().is_some();
        let mut send: Option<(Vec<u8>, String)> = None;
        ui.add_enabled_ui(enabled, |ui| {
            for (label, tip, mods, key) in [
                ("Switch app", "⌘ Tab", &[CMD][..], K_TAB),
                ("Spotlight", "⌘ Space", &[CMD][..], ' ' as u32),
                ("Mission Control", "⌃ ↑", &[CTRL][..], K_UP),
                ("Force Quit", "⌥ ⌘ Esc", &[OPT, CMD][..], K_ESC),
            ] {
                if theme::tool(ui, false, label).on_hover_text(tip).clicked() {
                    send = Some((combo_bytes(mods, key), tip.to_string()));
                }
            }
            ui.menu_button("Mac commands", |ui| {
                ui.set_min_width(300.0);
                for (group, combos) in MAC_MENU {
                    ui.label(egui::RichText::new(*group).strong());
                    for c in *combos {
                        let text = format!("{}    {}", c.label, c.keys);
                        if ui.button(text).clicked() {
                            send = Some((combo_bytes(c.mods, c.key), format!("{} ({})", c.label, c.keys)));
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                }
                ui.label(egui::RichText::new("Custom shortcut").strong());
                ui.horizontal(|ui| {
                    for (on, sign, name) in [
                        (&mut self.custom.ctrl, "⌃", "Control"),
                        (&mut self.custom.opt, "⌥", "Option"),
                        (&mut self.custom.shift, "⇧", "Shift"),
                        (&mut self.custom.cmd, "⌘", "Command"),
                    ] {
                        theme::named(ui.checkbox(on, sign), name).on_hover_text(name);
                    }
                    theme::Field::new(&mut self.custom.key, "Key").hint("a, tab, f5, up…").width(120.0).show(ui);
                    let key = parse_key_name(&self.custom.key);
                    if ui.add_enabled(key.is_some(), egui::Button::new("Send")).clicked() {
                        let mods = self.custom.mods();
                        let names: Vec<&str> = [(self.custom.ctrl, "⌃"), (self.custom.opt, "⌥"), (self.custom.shift, "⇧"), (self.custom.cmd, "⌘")]
                            .iter()
                            .filter(|(on, _)| *on)
                            .map(|(_, n)| *n)
                            .collect();
                        send = Some((combo_bytes(&mods, key.unwrap()), format!("{} {}", names.join(" "), self.custom.key.trim())));
                        ui.close_menu();
                    }
                });
                ui.separator();
                if ui
                    .add_enabled(!rustremote::policy::get().no_clipboard, egui::Button::new("Type clipboard text"))
                    .on_hover_text("Types this computer's clipboard as keystrokes, for places where paste doesn't work (login window, password prompts, recovery). Works even if \"Share clipboard\" is off.")
                    .on_disabled_hover_text(rustremote::policy::MANAGED)
                    .clicked()
                {
                    let text = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()).unwrap_or_default();
                    let text: String = text.chars().take(4000).collect();
                    let (bytes, skipped) = type_text_bytes(&text);
                    let n = text.chars().filter(|c| *c != '\r').count() - skipped;
                    let mut what = format!("{n} typed characters");
                    if skipped > 0 {
                        what.push_str(&format!(" ({skipped} unsupported skipped)"));
                    }
                    send = Some((bytes, what));
                    ui.close_menu();
                }
            });
        });
        if let Some((bytes, what)) = send {
            self.send_keys(bytes, what);
        }
        if let Some((n, t)) = &self.notice {
            if t.elapsed() < Duration::from_secs(3) {
                ui.weak(n.as_str());
                ui.ctx().request_repaint_after(Duration::from_millis(500));
            }
        }
    }

    fn push_log(&self, line: String) {
        if let Ok(mut l) = self.log.lock() {
            l.push(line);
            let excess = l.len().saturating_sub(MAX_LOG);
            l.drain(..excess);
        }
    }

    /// Handle messages from the background thread.
    fn pump(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Connected { shared, desc, name, pointer_interval } => {
                    self.push_log(format!("Connected to \"{}\": {desc}", server_text(&name)));
                    self.pointer_interval = pointer_interval;
                    self.shared = Some(shared);
                    if self.status == TabStatus::Connecting {
                        self.status = TabStatus::Connected;
                    }
                }
                Msg::Failed(e) => {
                    self.push_log(format!("Connection failed: {e}"));
                    self.status = TabStatus::Closed(Some(e));
                }
                Msg::Event(ev) => match ev {
                    SessEvent::Bell => {}
                    SessEvent::Clipboard(t) => {
                        if self.clipboard {
                            self.ctx.copy_text(t.clone());
                            self.last_clip = t;
                        }
                    }
                    SessEvent::Reconnecting(why) => {
                        self.push_log(format!("Connection lost ({why}); reconnecting ..."));
                        self.input.reset(); // the server forgets held keys on disconnect
                        self.link += 1;
                        if let Some(sh) = &self.shared {
                            sh.clear_outbox();
                        }
                        self.status = TabStatus::Reconnecting(why);
                    }
                    SessEvent::Reconnected(desc) => {
                        self.push_log(format!("Reconnected: {desc}"));
                        self.input.reset();
                        self.status = TabStatus::Connected;
                    }
                    SessEvent::Closed(e) => {
                        match &e {
                            Some(e) => self.push_log(format!("Disconnected: {e}")),
                            None => self.push_log("Disconnected".into()),
                        }
                        if !matches!(self.status, TabStatus::Closed(_)) {
                            self.status = TabStatus::Closed(e);
                        }
                    }
                },
            }
        }
    }

    /// Bring the egui texture up to date; returns the remote size.
    fn update_texture(&mut self, shared: &Shared) -> Option<(usize, usize)> {
        let damage = shared.take_damage();
        let fb = shared.fb.lock().unwrap();
        let (w, h) = (fb.width, fb.height);
        if w == 0 || h == 0 || fb.pixels.len() < w * h {
            return None;
        }
        let opts = TextureOptions::LINEAR;
        // A screen larger than the graphics card's textures is drawn smaller.
        let step = texture_step(w, h, self.ctx.input(|i| i.max_texture_side));
        match &mut self.tex {
            _ if step > 1 => {
                if !damage.is_empty() || self.tex.is_none() {
                    let img = shrunk_image(&fb.pixels, w, h, step);
                    match &mut self.tex {
                        Some((tex, size)) => {
                            tex.set(img, opts);
                            *size = [w, h];
                        }
                        None => self.tex = Some((self.ctx.load_texture("vnc-framebuffer", img, opts), [w, h])),
                    }
                }
            }
            Some((tex, size)) if *size == [w, h] => {
                for d in damage {
                    let x2 = (d.x + d.w).min(w);
                    let y2 = (d.y + d.h).min(h);
                    if d.x < x2 && d.y < y2 {
                        let img = rect_image(&fb.pixels, w, d.x, d.y, x2 - d.x, y2 - d.y);
                        tex.set_partial([d.x, d.y], img, opts);
                    }
                }
            }
            Some((tex, size)) => {
                tex.set(rect_image(&fb.pixels, w, 0, 0, w, h), opts);
                *size = [w, h];
            }
            None => {
                let img = rect_image(&fb.pixels, w, 0, 0, w, h);
                self.tex = Some((self.ctx.load_texture("vnc-framebuffer", img, opts), [w, h]));
            }
        }
        Some((w, h))
    }

    fn update_cursor(&mut self, shared: &Shared) {
        if !shared.cursor_changed.swap(false, Ordering::AcqRel) {
            return;
        }
        let c = shared.cursor.lock().unwrap().clone();
        let max_side = self.ctx.input(|i| i.max_texture_side);
        self.cursor = c.and_then(|c| {
            if c.w == 0 || c.h == 0 || c.w.max(c.h) > max_side || c.pixels.len() < c.w * c.h || c.mask.len() < c.w * c.h {
                return None;
            }
            // An empty shape would make the pointer vanish: keep the usual arrow.
            if !c.mask.contains(&true) {
                return None;
            }
            let pixels = (0..c.w * c.h)
                .map(|i| if c.mask[i] { color(c.pixels[i]) } else { Color32::TRANSPARENT })
                .collect();
            let img = ColorImage { size: [c.w, c.h], pixels };
            Some(CursorTex {
                tex: self.ctx.load_texture("vnc-cursor", img, TextureOptions::NEAREST),
                size: Vec2::new(c.w as f32, c.h as f32),
                hot: Vec2::new(c.hot_x as f32, c.hot_y as f32),
                #[cfg(windows)]
                native: None,
                #[cfg(windows)]
                shape: c,
            })
        });
    }

    fn center_message(ui: &egui::Ui, rect: Rect, text: &str, sub: Option<&str>) {
        let p = ui.painter_at(rect);
        let galley_rect = p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(18.0), theme::REMOTE_TEXT);
        if let Some(sub) = sub {
            p.text(
                galley_rect.center_bottom() + Vec2::new(0.0, 6.0),
                Align2::CENTER_TOP,
                sub,
                FontId::proportional(14.0),
                theme::REMOTE_TEXT2,
            );
        }
    }

    /// Push the local clipboard to the Mac (when the tab gains focus).
    fn push_local_clipboard(&mut self, shared: &Shared) {
        let text = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok());
        if let Some(text) = text {
            if text != self.last_clip && shared.send_clipboard(&text) {
                self.last_clip = text;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_connect(
    host: String,
    port: u16,
    user: String,
    password: String,
    quality: rustremote::tuning::Quality,
    allow_public: bool,
    allow_old_login: bool,
    live: bool,
    ctx: Wake,
    tx: Sender<Msg>,
    cancel: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let conn = session::connector_with(host, port, user, password, quality, allow_public, live, allow_old_login, cancel.clone());
        let (stream, info) = match conn() {
            Ok(v) => v,
            Err(e) => {
                let _ = tx.send(Msg::Failed(format!("{e:#}")));
                ctx.request_repaint();
                return;
            }
        };
        let (desc, name, pointer_interval) = (session::describe(&info), info.name.clone(), info.tuning.pointer_interval);
        let sess = match session::start(stream, info, Some(conn)) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(Msg::Failed(format!("{e:#}")));
                ctx.request_repaint();
                return;
            }
        };
        let session::Session { shared, events } = sess;
        let c2 = ctx.clone();
        shared.set_wake(Arc::new(move || c2.request_repaint()));
        if cancel.load(Ordering::Acquire) {
            shared.close(); // disconnected while still connecting
        }
        let _ = tx.send(Msg::Connected { shared: shared.clone(), desc, name, pointer_interval });
        ctx.request_repaint();
        for ev in events {
            let closed = matches!(ev, SessEvent::Closed(_));
            if tx.send(Msg::Event(ev)).is_err() {
                shared.close(); // the tab is gone
                break;
            }
            ctx.request_repaint();
            if closed {
                break;
            }
        }
    });
}

impl Drop for VncTab {
    fn drop(&mut self) {
        self.disconnect();
    }
}

impl TabSession for VncTab {
    fn fill_target(&mut self) -> Result<Target, String> {
        self.pump(); // the connection may have dropped since the last frame
        if self.view_only {
            return Err("This session is view only: nothing can be typed into it.".into());
        }
        let up = self.live_shared().is_some_and(|s| !s.is_closed());
        if !up {
            return Err(NOT_CONNECTED.into());
        }
        Ok(Target { link: self.link, way: Way::KeyNames, asks: true })
    }

    fn type_login(&mut self, fill: Fill, link: u64) -> Result<(), String> {
        let t = self.fill_target()?;
        if t.link != link {
            return Err(LINK_CHANGED.into());
        }
        fill.check(t.way)?;
        let Some(sh) = self.live_shared() else { return Err(NOT_CONNECTED.into()) };
        self.input.release_all(); // a held key would turn the text into shortcuts
        let held = self.input.take();
        if !held.is_empty() {
            sh.input(&held);
        }
        sh.input(&login_bytes(&fill));
        self.focus_requested = false; // focus the screen again
        Ok(())
    }

    fn ui(&mut self, ui: &mut egui::Ui, host: &TabHost) {
        #[cfg(windows)]
        crate::wincursor::release(self.cursor_on); // until it turns out to be over the screen
        self.pump();

        let tools = |ui: &mut egui::Ui| {
            for (fill, name) in [(true, "Fit"), (false, "Actual size")] {
                if theme::tool(ui, self.fill == fill, name).clicked() {
                    self.fill = fill;
                }
            }
            theme::tool_gap(ui);
            if self.view_only {
                theme::small(ui, "View only");
            } else {
                self.mac_toolbar(ui);
            }
            if let (Some(sh), TabStatus::Connected) = (&self.shared, &self.status) {
                theme::tool_gap(ui);
                theme::small(ui, self.speed.show(sh, ui.ctx())).on_hover_text("Pictures per second (only counts changes) and round-trip time");
                if !self.live {
                    theme::small(ui, "Standard VNC").on_hover_text("This mode doesn't encrypt the screen or what you type. That is fine on your own network, and over Tailscale or a VPN, which encrypt everything.");
                }
            }
        };
        if host.tools() {
            theme::tool_row(ui, tools);
        }

        if let Some(n) = self.speed.note.take() {
            self.push_log(n);
        }
        let rect = host.area(ui);
        // Not a counted name: the buttons above come and go in full screen.
        let resp = ui.interact(rect, ui.id().with("remote screen"), Sense::click_and_drag());
        ui.painter_at(rect).rect_filled(rect, 0.0, theme::REMOTE);

        let shared = match (&self.shared, &self.status) {
            (Some(s), TabStatus::Connected | TabStatus::Reconnecting(_)) => s.clone(),
            (_, TabStatus::Connecting) => {
                Self::center_message(ui, rect, &format!("Connecting to {} ...", self.host), None);
                return;
            }
            (_, TabStatus::Closed(e)) if self.tex.is_none() => {
                let e = e.clone();
                Self::center_message(ui, rect, "Not connected", e.as_deref());
                return;
            }
            _ => return,
        };
        shared.set_hidden(ui.input(|i| i.viewport().minimized) == Some(true));
        self.input.live = shared.is_live();
        if self.input.live && shared.pictures.load(Ordering::Relaxed) == 0 {
            Self::center_message(ui, rect, "Starting live video ...", None);
            return;
        }
        // Late frames from a closed session still show (dimmed) below.
        let Some((fbw, fbh)) = self.update_texture(&shared) else { return };
        self.update_cursor(&shared);
        let Some((tex, _)) = &self.tex else { return };
        let tex_id = tex.id();

        let ppp = ui.ctx().pixels_per_point();
        let (img_rect, scale) = fit_rect(rect, fbw, fbh, ppp, self.fill);
        let painter = ui.painter_at(rect);
        painter.image(tex_id, img_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), theme::AS_IS);

        let reconnecting = matches!(self.status, TabStatus::Reconnecting(_));
        let live = !self.view_only && !reconnecting;

        // ---- focus ----
        if behind_dialog(ui) {
            resp.surrender_focus();
            self.focus_requested = false; // taken when the dialog has gone
        } else if !self.focus_requested {
            resp.request_focus();
            self.focus_requested = true;
        }
        if resp.clicked() || resp.drag_started() || resp.is_pointer_button_down_on() {
            resp.request_focus();
        }
        if resp.has_focus() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    resp.id,
                    EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true },
                )
            });
        }
        let window_focused = ui.ctx().input(|i| i.viewport().focused).unwrap_or(true);
        let focused = resp.has_focus() && window_focused;

        if focused && !self.was_focused && live && self.clipboard {
            self.push_local_clipboard(&shared);
        }
        if !focused && self.was_focused {
            self.input.release_all();
        }
        self.was_focused = focused;

        // ---- input ----
        let hovered = resp.hovered() && window_focused;
        let now = Instant::now();
        if live {
            let (events, mods, pos) = ui.input(|i| (i.events.clone(), i.modifiers, i.pointer.latest_pos()));
            let map = |p: Pos2| map_pointer(p, img_rect.min, scale, fbw, fbh);
            for ev in &events {
                match ev {
                    Event::Key { key, pressed, modifiers, .. } if focused => self.input.key(*key, *pressed, *modifiers),
                    Event::Text(t) if focused => self.input.text(t, mods),
                    Event::Copy if focused => self.input.shortcut('c', mods),
                    Event::Cut if focused => self.input.shortcut('x', mods),
                    Event::Paste(t) if focused => {
                        if *t != self.last_clip && shared.send_clipboard(t) {
                            self.last_clip = t.clone();
                        }
                        self.input.shortcut('v', mods);
                    }
                    Event::PointerButton { pos, button, pressed, .. } => {
                        let bit = match button {
                            PointerButton::Primary => 1,
                            PointerButton::Middle => 2,
                            PointerButton::Secondary => 4,
                            _ => continue,
                        };
                        let allowed = if *pressed { hovered && rect.contains(*pos) } else { self.input.buttons() & bit != 0 };
                        if let (true, Some(p)) = (allowed, map(*pos)) {
                            self.input.button(bit, *pressed, p, now);
                        }
                    }
                    Event::MouseWheel { unit, delta, .. } if hovered => {
                        if let Some(p) = pos.and_then(map) {
                            self.input.wheel(*unit, *delta, p, now);
                        }
                    }
                    _ => {}
                }
            }
            if focused {
                self.input.sync_mods(mods);
                // Keep egui's own shortcuts / focus navigation away from keys we consumed.
                ui.input_mut(|i| {
                    i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)))
                });
            }
            if hovered || self.input.buttons() != 0 {
                if let Some(p) = pos.and_then(map) {
                    self.input.moved(p, self.pointer_interval, now);
                }
            }
            if self.input.pending_move() {
                ui.ctx().request_repaint_after(self.pointer_interval);
            }
            let out = self.input.take();
            if !out.is_empty() {
                shared.input(&out);
            }
        }

        // ---- local cursor ----
        if hovered && live {
            let pos = ui.input(|i| i.pointer.latest_pos()).filter(|p| img_rect.contains(*p));
            if let (Some(c), Some(pos)) = (&mut self.cursor, pos) {
                // Never smaller than its own size, or it gets hard to see.
                let scale = scale.max(1.0 / ppp);
                #[cfg(windows)]
                let native = {
                    if c.native.as_ref().is_none_or(|n| n.scale != scale * ppp) {
                        c.native = crate::wincursor::NativeCursor::new(&c.shape, scale * ppp);
                    }
                    self.cursor_on = host.parent_hwnd;
                    c.native.as_ref().filter(|_| host.parent_hwnd != 0).map(|n| n.show(host.parent_hwnd)).is_some()
                };
                #[cfg(not(windows))]
                let native = false;
                if !native {
                    ui.ctx().set_cursor_icon(CursorIcon::None);
                    let min = pos - c.hot * scale;
                    painter.image(
                        c.tex.id(),
                        Rect::from_min_size(min, c.size * scale),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        theme::AS_IS,
                    );
                }
            }
        }

        // ---- overlays ----
        match &self.status {
            TabStatus::Reconnecting(why) => {
                painter.rect_filled(rect, 0.0, theme::REMOTE_SHADE);
                Self::center_message(ui, rect, &format!("Reconnecting\u{2026} {why}"), None);
            }
            TabStatus::Closed(e) => {
                painter.rect_filled(rect, 0.0, theme::REMOTE_SHADE);
                let sub = e.clone();
                Self::center_message(ui, rect, "Disconnected", sub.as_deref());
            }
            _ => {}
        }
    }

    fn note(&self) -> Option<&'static str> {
        (self.status == TabStatus::Connected && self.shared.as_ref().is_some_and(|s| s.is_live())).then_some("Live video")
    }

    fn hidden(&mut self) {
        #[cfg(windows)]
        crate::wincursor::release(self.cursor_on);
        self.pump();
        if let Some(sh) = &self.shared {
            sh.set_hidden(true);
        }
        if self.was_focused || self.input.has_held() {
            self.input.release_all();
            let out = self.input.take();
            if let (Some(sh), false) = (&self.shared, out.is_empty()) {
                sh.send(&out);
            }
        }
        self.was_focused = false;
    }

    fn moved(&mut self, to: egui::ViewportId) {
        self.wake.move_to(to);
        self.focus_requested = false; // each window has a keyboard focus of its own
    }

    fn status(&self) -> TabStatus {
        self.status.clone()
    }

    fn disconnect(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(sh) = &self.shared {
            sh.close();
        }
        if !matches!(self.status, TabStatus::Closed(_)) {
            self.push_log("Disconnected".into());
            self.status = TabStatus::Closed(None);
        }
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

// ------------------------------------------------------------------ tests --

#[cfg(test)]
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn server_names_stay_on_one_short_line() {
        assert_eq!(server_text("a\r\nb\0"), "ab");
        assert_eq!(server_text(&"x".repeat(65536)).len(), 100);
    }

    #[test]
    fn mac_combos_press_and_release_in_order() {
        let b = combo_bytes(&[CTRL, CMD], 'q' as u32);
        assert_eq!(
            keys_of(&b),
            vec![(true, CTRL), (true, CMD), (true, 'q' as u32), (false, 'q' as u32), (false, CMD), (false, CTRL)]
        );
        for (_, combos) in MAC_MENU {
            for c in *combos {
                let k = keys_of(&combo_bytes(c.mods, c.key));
                assert_eq!(k.len(), 2 + 2 * c.mods.len(), "{}", c.label);
            }
        }
    }

    #[test]
    fn typing_text_uses_shift_and_return() {
        let (b, skipped) = type_text_bytes("aB!\r\n");
        assert_eq!(skipped, 0);
        let k = keys_of(&b);
        assert_eq!(k[0], (true, 'a' as u32));
        assert_eq!(&k[2..6], &[(true, SHIFT), (true, 'B' as u32), (false, 'B' as u32), (false, SHIFT)]);
        assert!(k.contains(&(true, K_RETURN)));
        let (_, skipped) = type_text_bytes("x\u{7}y");
        assert_eq!(skipped, 1);
    }

    #[test]
    fn custom_key_names() {
        assert_eq!(parse_key_name("A"), Some('a' as u32));
        assert_eq!(parse_key_name("tab"), Some(K_TAB));
        assert_eq!(parse_key_name("F5"), Some(0xffc2));
        assert_eq!(parse_key_name(" Up "), Some(K_UP));
        assert_eq!(parse_key_name("nonsense"), None);
    }

    fn mods(ctrl: bool, shift: bool) -> Modifiers {
        Modifiers { ctrl, shift, command: ctrl, ..Default::default() }
    }

    /// Parses client->server RFB messages into (type, payload) pairs.
    /// Leaves out a last one that isn't all there yet.
    fn parse(mut b: &[u8]) -> Vec<Vec<u8>> {
        let mut v = Vec::new();
        while !b.is_empty() && b.len() >= if matches!(b[0], 2 | 6) { 8 } else { 1 } {
            let n = match b[0] {
                0 => 20,
                2 => 4 + 4 * u16::from_be_bytes([b[2], b[3]]) as usize,
                3 => 10,
                4 => 8,
                5 => 6,
                6 => 8 + u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as usize,
                t => panic!("unknown client message {t}"),
            };
            let Some(m) = b.get(..n) else { break };
            v.push(m.to_vec());
            b = &b[n..];
        }
        v
    }
    fn keys_of(b: &[u8]) -> Vec<(bool, u32)> {
        parse(b).iter().filter(|m| m[0] == 4).map(|m| (m[1] == 1, u32::from_be_bytes([m[4], m[5], m[6], m[7]]))).collect()
    }
    fn ptrs_of(b: &[u8]) -> Vec<(u8, u16, u16)> {
        parse(b)
            .iter()
            .filter(|m| m[0] == 5)
            .map(|m| (m[1], u16::from_be_bytes([m[2], m[3]]), u16::from_be_bytes([m[4], m[5]])))
            .collect()
    }

    #[test]
    fn typed_text_and_shift() {
        let mut i = Input::new(true);
        i.key(Key::A, true, mods(false, true)); // plain text key: not sent as a key
        i.text("A", mods(false, true));
        i.key(Key::A, false, mods(false, true));
        i.sync_mods(Modifiers::NONE);
        assert_eq!(
            keys_of(&i.take()),
            vec![(true, keys::SHIFT_L), (true, 'A' as u32), (false, 'A' as u32), (false, keys::SHIFT_L)]
        );
    }

    #[test]
    fn ctrl_becomes_command_when_swapped() {
        let mut i = Input::new(true);
        i.key(Key::Tab, true, mods(true, false));
        i.key(Key::Tab, false, mods(true, false));
        i.sync_mods(Modifiers::NONE);
        assert_eq!(
            keys_of(&i.take()),
            vec![(true, keys::SUPER_L), (true, 0xff09), (false, 0xff09), (false, keys::SUPER_L)]
        );
        let mut i = Input::new(false);
        i.key(Key::C, true, mods(true, false));
        assert_eq!(keys_of(&i.take()), vec![(true, keys::CONTROL_L), (true, 'c' as u32)]);
        i.release_all();
        assert_eq!(keys_of(&i.take()), vec![(false, 'c' as u32), (false, keys::CONTROL_L)]);
        assert!(!i.has_held());
    }

    #[test]
    fn copy_paste_events_become_cmd_shortcuts() {
        let mut i = Input::new(true);
        i.shortcut('v', mods(true, false));
        i.sync_mods(Modifiers::NONE);
        assert_eq!(
            keys_of(&i.take()),
            vec![(true, keys::SUPER_L), (true, 'v' as u32), (false, 'v' as u32), (false, keys::SUPER_L)]
        );
    }

    #[test]
    fn pointer_mapping_and_throttle() {
        let (min, s) = (Pos2::new(100.0, 50.0), 0.5);
        assert_eq!(map_pointer(Pos2::new(100.0, 50.0), min, s, 800, 600).unwrap(), Ptr { x: 0, y: 0, inside: true });
        let p = map_pointer(Pos2::new(200.0, 150.0), min, s, 800, 600).unwrap();
        assert_eq!((p.x, p.y, p.inside), (200, 200, true));
        let p = map_pointer(Pos2::new(5000.0, -10.0), min, s, 800, 600).unwrap();
        assert_eq!((p.x, p.y, p.inside), (799, 0, false));

        let mut i = Input::new(true);
        let t0 = Instant::now();
        let iv = Duration::from_millis(50);
        let at = |x| Ptr { x, y: 1, inside: true };
        i.moved(at(1), iv, t0);
        i.moved(at(2), iv, t0 + Duration::from_millis(10)); // throttled
        assert!(i.pending_move());
        i.moved(at(3), iv, t0 + Duration::from_millis(60));
        assert!(!i.pending_move());
        i.button(1, true, at(3), t0 + Duration::from_millis(61)); // immediate
        i.button(1, false, at(3), t0 + Duration::from_millis(62));
        assert_eq!(ptrs_of(&i.take()), vec![(0, 1, 1), (0, 3, 1), (1, 3, 1), (0, 3, 1)]);
    }

    #[test]
    fn live_video_scrolls_smoothly() {
        let mut i = Input::new(true);
        i.live = true;
        let (p, t) = (Ptr { x: 5, y: 6, inside: true }, Instant::now());
        i.wheel(MouseWheelUnit::Line, Vec2::new(0.0, 1.0), p, t);
        assert_eq!(i.take(), rustremote::hp::scroll(5, 6, 0, 30));
        // Small steps add up instead of getting lost.
        for _ in 0..4 {
            i.wheel(MouseWheelUnit::Point, Vec2::new(0.0, -0.25), p, t);
        }
        assert_eq!(i.take(), rustremote::hp::scroll(5, 6, 0, -1));
    }

    #[test]
    fn wheel_buttons() {
        let mut i = Input::new(true);
        let p = Ptr { x: 5, y: 6, inside: true };
        let t = Instant::now();
        i.wheel(MouseWheelUnit::Line, Vec2::new(0.0, 2.0), p, t); // up x2
        i.wheel(MouseWheelUnit::Line, Vec2::new(0.0, -1.0), p, t); // down
        i.wheel(MouseWheelUnit::Line, Vec2::new(-1.0, 0.0), p, t); // right
        i.wheel(MouseWheelUnit::Point, Vec2::new(0.0, 30.0), p, t); // not enough yet
        i.wheel(MouseWheelUnit::Point, Vec2::new(0.0, 30.0), p, t); // one click up
        let masks: Vec<u8> = ptrs_of(&i.take()).iter().map(|p| p.0).collect();
        assert_eq!(masks, vec![8, 0, 8, 0, 16, 0, 64, 0, 8, 0]);
    }

    #[test]
    fn layout_and_image() {
        let avail = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::new(400.0, 400.0));
        let (r, s) = fit_rect(avail, 800, 400, 1.0, true);
        assert_eq!((s, r.width(), r.height()), (0.5, 400.0, 200.0));
        assert_eq!(r.center(), avail.center());
        let (_, s) = fit_rect(avail, 100, 100, 1.0, false);
        assert_eq!(s, 1.0, "no upscaling in actual-size mode");
        let img = rect_image(&[0x010203, 0x040506, 0x070809, 0x0a0b0c], 2, 1, 0, 1, 2);
        assert_eq!(img.pixels, vec![Color32::from_rgb(4, 5, 6), Color32::from_rgb(10, 11, 12)]);
    }

    // ---- end to end against a fake server ----

    fn read_n(s: &mut impl Read, n: usize) -> Vec<u8> {
        let mut v = vec![0; n];
        s.read_exact(&mut v).unwrap();
        v
    }

    /// Handshake + one 8x4 red Raw frame (32-bit), then records every byte received.
    fn fake_server(l: TcpListener, rx_log: Arc<Mutex<Vec<u8>>>) {
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            s.write_all(b"RFB 003.889\n").unwrap();
            read_n(&mut s, 12);
            s.write_all(&[1, 1]).unwrap();
            read_n(&mut s, 1);
            s.write_all(&0u32.to_be_bytes()).unwrap();
            read_n(&mut s, 1);
            let mut init = vec![0, 8, 0, 4];
            init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
            init.extend_from_slice(&2u32.to_be_bytes());
            init.extend_from_slice(b"ft");
            s.write_all(&init).unwrap();
            read_n(&mut s, 20);
            let hdr = read_n(&mut s, 4);
            read_n(&mut s, u16::from_be_bytes([hdr[2], hdr[3]]) as usize * 4);
            // Keys may come before the first request for a picture: all of it is recorded.
            let mut msg = vec![0u8, 0, 0, 1, 0, 0, 0, 0, 0, 8, 0, 4];
            msg.extend_from_slice(&0i32.to_be_bytes());
            for _ in 0..32 {
                msg.extend_from_slice(&[0, 0, 0xff, 0]); // B,G,R,pad -> red
            }
            s.write_all(&msg).unwrap();
            let mut buf = [0u8; 4096];
            while let Ok(n) = s.read(&mut buf) {
                if n == 0 {
                    break;
                }
                rx_log.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
    }

    fn frame(ctx: &Context, tab: &mut VncTab, events: Vec<Event>, m: Modifiers) {
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(808.0, 640.0))),
            events,
            modifiers: m,
            ..Default::default()
        };
        let host = TabHost { parent_hwnd: 0, pixels_per_point: 1.0, full: None };
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| tab.ui(ui, &host));
        });
    }

    fn wait_for(mut f: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            if f() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("timed out");
    }

    #[test]
    fn tab_connects_renders_and_sends_input() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let got = Arc::new(Mutex::new(Vec::new()));
        fake_server(l, got.clone());

        let mut s = StoredSession::default();
        s.vnc.live = false; // a classic test server
        s.host = "127.0.0.1".into();
        s.port = port;
        s.vnc.quality = rustremote::tuning::Quality::Lan;
        let creds = ResolvedCreds { username: String::new(), password: String::new(), domain: String::new() };
        let ctx = Context::default();
        let mut tab = VncTab::start(&s, &creds, &ctx);
        assert_eq!(tab.status(), TabStatus::Connecting);

        wait_for(|| {
            frame(&ctx, &mut tab, vec![], Modifiers::NONE);
            // Connected comes first, with an empty picture.
            tab.tex.is_some() && tab.shared.as_ref().is_some_and(|s| s.fb.lock().unwrap().pixels[0] != 0)
        });
        assert_eq!(tab.status(), TabStatus::Connected);
        assert!(tab.log().iter().any(|l| l.contains("Connected to")), "{:?}", tab.log());
        let shared = tab.shared.clone().unwrap();
        assert_eq!(shared.fb.lock().unwrap().pixels[0], 0xFF0000);
        frame(&ctx, &mut tab, vec![], Modifiers::NONE); // layout known -> hover works

        // The 8x4 image is shown at 1:1 centred in the panel; aim at the middle.
        let center = Pos2::new(404.0, 330.0);
        let ev = vec![
            Event::PointerMoved(center),
            Event::PointerButton { pos: center, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE },
        ];
        frame(&ctx, &mut tab, ev, Modifiers::NONE);
        let up = vec![Event::PointerButton { pos: center, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }];
        frame(&ctx, &mut tab, up, Modifiers::NONE);
        frame(&ctx, &mut tab, vec![Event::Text("x".into())], Modifiers::NONE);
        let mut m = mods(true, false);
        if cfg!(target_os = "macos") {
            m = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
        }
        frame(&ctx, &mut tab, vec![Event::Copy], m);
        frame(&ctx, &mut tab, vec![], Modifiers::NONE);

        std::thread::sleep(Duration::from_millis(500));
        wait_for(|| keys_of(&got.lock().unwrap()).len() >= 6);
        let bytes = got.lock().unwrap().clone();
        let p = ptrs_of(&bytes);
        assert!(p.iter().any(|&(m, _, _)| m == 1), "no button press: {p:?}");
        assert!(p.iter().all(|&(_, x, y)| x < 8 && y < 4), "mapped outside the 8x4 screen: {p:?}");
        assert_eq!(
            keys_of(&bytes),
            vec![
                (true, 'x' as u32),
                (false, 'x' as u32),
                (true, keys::SUPER_L),
                (true, 'c' as u32),
                (false, 'c' as u32),
                (false, keys::SUPER_L)
            ]
        );

        tab.disconnect();
        assert_eq!(tab.status(), TabStatus::Closed(None));
        wait_for(|| matches!(tab.rx.try_recv(), Ok(Msg::Event(SessEvent::Closed(None)))));
    }

    /// Classic sessions and live video take the same key messages.
    #[test]
    fn a_login_is_typed_or_refused_whole() {
        let connect = |view_only| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut s = StoredSession::default();
            (s.vnc.live, s.vnc.view_only, s.vnc.clipboard) = (false, view_only, false);
            (s.host, s.port) = ("127.0.0.1".into(), l.local_addr().unwrap().port());
            let got = Arc::new(Mutex::new(Vec::new()));
            fake_server(l, got.clone());
            let ctx = Context::default();
            let mut tab = VncTab::start(&s, &ResolvedCreds { username: String::new(), password: String::new(), domain: String::new() }, &ctx);
            assert!(tab.fill_target().is_err(), "not connected yet");
            wait_for(|| {
                frame(&ctx, &mut tab, vec![], Modifiers::NONE);
                tab.tex.is_some()
            });
            (ctx, tab, got)
        };
        let one = |t: &str| Fill::one(t.to_string().into(), false);

        let (ctx, mut tab, got) = connect(false);
        let t = tab.fill_target().unwrap();
        assert_eq!(t.way, Way::KeyNames);
        // Refused: nothing at all goes out.
        assert!(tab.type_login(one("caf\u{e9}"), t.link).is_err());
        assert!(tab.type_login(one("a\nb"), t.link).is_err());
        assert_eq!(tab.type_login(one("ab"), t.link + 1), Err(LINK_CHANGED.to_string()));
        // Ctrl is held here: it goes up first.
        frame(&ctx, &mut tab, vec![Event::Key { key: Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers: mods(true, false) }], mods(true, false));
        let both = Fill::both("me".to_string().into(), "P w!".to_string().into(), true);
        tab.type_login(both, t.link).unwrap();
        wait_for(|| keys_of(&got.lock().unwrap()).contains(&(false, K_RETURN)));
        let keys = keys_of(&got.lock().unwrap());
        let start = keys.iter().position(|k| *k == (true, 'm' as u32)).unwrap();
        for (down, k) in &keys[..start] {
            assert!(!down || keys[..start].contains(&(false, *k)), "still held: {k:x}");
        }
        let tap = |k: u32| [(true, k), (false, k)];
        let shifted = |k: u32| [(true, SHIFT), (true, k), (false, k), (false, SHIFT)];
        let want = [&tap('m' as u32)[..], &tap('e' as u32), &tap(K_TAB), &shifted('P' as u32), &tap(' ' as u32), &tap('w' as u32), &shifted('!' as u32), &tap(K_RETURN)].concat();
        assert_eq!(keys[start..], want);
        assert!(!tab.log().join("\n").contains("P w!"));

        // The link drops and comes back while the person is choosing.
        let (tx, rx) = mpsc::channel();
        tab.rx = rx;
        tx.send(Msg::Event(SessEvent::Reconnecting("test".into()))).unwrap();
        let all = || keys_of(&got.lock().unwrap()).len(); // from the start: a message may be half there
        let before = all();
        assert_eq!(tab.type_login(one("ab"), t.link), Err(NOT_CONNECTED.to_string()));
        tx.send(Msg::Event(SessEvent::Reconnected("test".into()))).unwrap();
        assert_eq!(tab.type_login(one("ab"), t.link), Err(LINK_CHANGED.to_string()));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(all(), before);
        tab.disconnect();
        assert!(tab.fill_target().is_err());

        let (_, mut tab, got) = connect(true);
        assert!(tab.fill_target().unwrap_err().contains("view only"));
        assert!(tab.type_login(one("ab"), 0).is_err());
        assert_eq!(keys_of(&got.lock().unwrap()), []);
    }

    /// "Log in" is open for another session while this one connects: its first
    /// picture must not take the keyboard from a half typed password.
    #[test]
    fn a_first_picture_leaves_the_keyboard_to_a_dialog() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let got = Arc::new(Mutex::new(Vec::new()));
        fake_server(l, got.clone());
        let mut s = StoredSession { host: "127.0.0.1".into(), port, ..Default::default() };
        s.vnc.live = false;
        s.vnc.quality = rustremote::tuning::Quality::Lan;
        let creds = ResolvedCreds { username: String::new(), password: String::new(), domain: String::new() };
        let ctx = Context::default();
        let mut tab = VncTab::start(&s, &creds, &ctx);
        let (mut password, mut asked) = (String::new(), false);
        let mut both = |tab: &mut VncTab, typed: &str| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(808.0, 640.0))),
                events: if typed.is_empty() { vec![] } else { vec![Event::Text(typed.into())] },
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| tab.ui(ui, &TabHost { parent_hwnd: 0, pixels_per_point: 1.0, full: None }));
                egui::Modal::new(egui::Id::new("dialog")).show(ctx, |ui| {
                    let r = ui.text_edit_singleline(&mut password);
                    if !std::mem::replace(&mut asked, true) {
                        r.request_focus();
                    }
                });
            });
            password.clone()
        };
        both(&mut tab, "");
        assert_eq!(both(&mut tab, "s"), "s");
        wait_for(|| {
            both(&mut tab, "");
            tab.tex.is_some() && tab.shared.as_ref().is_some_and(|s| s.fb.lock().unwrap().pixels[0] != 0)
        });
        both(&mut tab, "");
        assert_eq!(both(&mut tab, "ecret"), "secret");
        // The dialog has gone: now the session gets it.
        frame(&ctx, &mut tab, vec![], Modifiers::NONE);
        frame(&ctx, &mut tab, vec![], Modifiers::NONE);
        frame(&ctx, &mut tab, vec![Event::Text("x".into())], Modifiers::NONE);
        frame(&ctx, &mut tab, vec![], Modifiers::NONE);
        wait_for(|| keys_of(&got.lock().unwrap()).len() >= 2);
        assert_eq!(keys_of(&got.lock().unwrap()), vec![(true, 'x' as u32), (false, 'x' as u32)]);
        tab.disconnect();
    }

    #[test]
    fn failed_connect_reports_closed() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let mut s = StoredSession::default();
        s.vnc.live = false;
        s.host = "127.0.0.1".into();
        s.port = port;
        let creds = ResolvedCreds { username: String::new(), password: String::new(), domain: String::new() };
        let ctx = Context::default();
        let mut tab = VncTab::start(&s, &creds, &ctx);
        wait_for(|| {
            frame(&ctx, &mut tab, vec![], Modifiers::NONE);
            matches!(tab.status(), TabStatus::Closed(Some(_)))
        });
    }
}

/// Not a test: a real window showing a busy fake Mac, to measure what drawing
/// costs. RR_CURSOR=1 sends the pointer shape again with every picture.
/// RR_TYPE=1 measures how long a typed letter takes to show instead.
#[cfg(all(test, windows))]
mod live_window {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn serve(l: TcpListener, cursor_each: bool) {
        let (mut s, _) = l.accept().unwrap();
        let get = |s: &mut std::net::TcpStream, n: usize| {
            let mut v = vec![0; n];
            s.read_exact(&mut v).map(|_| v)
        };
        s.write_all(b"RFB 003.889\n").unwrap();
        get(&mut s, 12).unwrap();
        s.write_all(&[1, 1]).unwrap();
        get(&mut s, 1).unwrap();
        s.write_all(&[0; 4]).unwrap();
        get(&mut s, 1).unwrap();
        let mut init = vec![7, 128, 4, 56, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, 0, 0, 0, 1, b'x'];
        s.write_all(&init).unwrap();
        init.clear();
        get(&mut s, 20).unwrap();
        let n = get(&mut s, 4).unwrap()[3] as usize;
        get(&mut s, n * 4).unwrap();
        let mut frame = 0u32;
        let typing = std::env::var_os("RR_TYPE").is_some();
        let (mut asked, mut typed) = (false, true);
        loop {
            let Ok(t) = get(&mut s, 1) else { return };
            let rest = match t[0] { 3 => 9, 4 => 7, 5 => 5, _ => return };
            let Ok(m) = get(&mut s, rest) else { return };
            if typing {
                asked |= t[0] == 3;
                typed |= t[0] == 4 && m[0] == 1;
                if !(asked && typed) {
                    continue;
                }
                (asked, typed) = (false, false);
            } else if t[0] != 3 {
                continue;
            } else {
                std::thread::sleep(Duration::from_millis(10));
            }
            frame += 1;
            let cursor = cursor_each || frame == 1;
            let (w, h) = if typing { (16, 24) } else { (900u16, 600u16) };
            let mut m = vec![0u8, 0, 0, 1 + cursor as u8];
            if cursor {
                for v in [8u16, 8, 32, 32] { m.extend(v.to_be_bytes()); }
                m.extend((-239i32).to_be_bytes());
                let shade = if std::env::var_os("RR_SAME").is_some() { 1 } else { frame % 2 };
                m.resize(m.len() + 32 * 32 * 4, shade as u8 * 200);
                m.resize(m.len() + 4 * 32, 0xff);
            }
            for v in [100 + (frame % 200) as u16, 100, w, h] { m.extend(v.to_be_bytes()); }
            m.extend(0i32.to_be_bytes());
            m.resize(m.len() + w as usize * h as usize * 4, frame as u8);
            if s.write_all(&m).is_err() {
                return;
            }
        }
    }

    struct Win { tab: VncTab, hwnd: isize, frames: u32, start: Option<(Instant, f64, u64)>, i: u32, key: Option<(Instant, u64)>, delays: Vec<f64>, last_key: Instant }

    impl Win {
        /// Presses a key every 50 ms or so; how long until the answer is drawn?
        fn typing(&mut self, ctx: &Context, pictures: u64) {
            if let Some((at, _)) = self.key.filter(|(_, n)| pictures > *n) {
                self.delays.push(at.elapsed().as_secs_f64() * 1e3);
                self.key = None;
            }
            if self.delays.len() == 100 {
                self.delays.sort_by(f64::total_cmp);
                println!("a letter shows after {:.2} ms (middle of 100), {:.2} ms (90 of 100)", self.delays[50], self.delays[90]);
                self.delays.clear();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            ctx.request_repaint_after(Duration::from_millis(67));
        }
    }

    fn cpu() -> f64 {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadTimes};
        // SAFETY: fills four plain structs.
        unsafe {
            let mut t = [std::mem::zeroed::<windows_sys::Win32::Foundation::FILETIME>(); 4];
            let [a, b, k, u] = &mut t;
            GetThreadTimes(GetCurrentThread(), a, b, k, u);
            (k.dwLowDateTime as f64 + u.dwLowDateTime as f64) / 1e7
        }
    }

    impl eframe::App for Win {
        fn raw_input_hook(&mut self, _: &Context, raw: &mut egui::RawInput) {
            self.i += 1;
            if self.i.is_multiple_of(3) { raw.events.push(Event::PointerMoved(Pos2::new(400.0 + (self.i % 50) as f32, 300.0))); }
            if let Some(v) = raw.viewports.get_mut(&raw.viewport_id) { v.focused = Some(true); }
            raw.focused = true;
            if let (Some(sh), true, true) = (&self.tab.shared, self.key.is_none() && std::env::var_os("RR_TYPE").is_some(), self.last_key.elapsed() > Duration::from_millis(45)) {
                raw.events.push(Event::Text("a".into()));
                self.last_key = Instant::now();
                self.key = Some((self.last_key, sh.pictures.load(Ordering::Relaxed)));
            }
        }
        fn update(&mut self, ctx: &Context, _: &mut eframe::Frame) {
            let host = TabHost { parent_hwnd: self.hwnd, pixels_per_point: ctx.pixels_per_point(), full: None };
            egui::CentralPanel::default().show(ctx, |ui| self.tab.ui(ui, &host));
            if std::env::var_os("RR_MOUSE").is_some() { ctx.request_repaint(); } // a mouse that never stops
            let Some(sh) = &self.tab.shared else { return };
            self.frames += 1;
            let n = sh.pictures.load(Ordering::Relaxed);
            if std::env::var_os("RR_TYPE").is_some() {
                return self.typing(ctx, n);
            }
            if self.frames == 60 { self.start = Some((Instant::now(), cpu(), n)); }
            if let Some((t, c, n0)) = self.start {
                let s = t.elapsed().as_secs_f64();
                if s > 4.0 {
                    println!("{:.0} pictures/s, {:.0} redraws/s, window thread {:.0}% busy", (n - n0) as f64 / s, (self.frames - 60) as f64 / s, (cpu() - c) / s * 100.0);
                    self.start = None;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn measure_drawing() {
        crate::winsec::harden_process(); // as in the app
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let each = std::env::var_os("RR_CURSOR").is_some();
        std::thread::spawn(move || serve(l, each));
        let drawn = std::env::var_os("RR_DRAWN").is_some();
        let o = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_title("RustRemote speed test").with_inner_size([1150.0, 720.0]).with_active(false),
            vsync: std::env::var_os("RR_NOSYNC").is_none(),
            event_loop_builder: Some(Box::new(|b| { b.with_any_thread(true); })),
            ..Default::default()
        };
        eframe::run_native("rr-speed-test", o, Box::new(move |cc| {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            let hwnd = match cc.window_handle().unwrap().as_raw() { RawWindowHandle::Win32(h) if !drawn => h.hwnd.get(), _ => 0 };
            let mut s = StoredSession { host: "127.0.0.1".into(), port, ..StoredSession::default() };
            s.vnc.clipboard = false;
            s.vnc.live = std::env::var_os("RR_LIVE").is_some();
            let mut c = ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() };
            // Live video from the library's stand-in (see hp/tests.rs).
            if let Some(port) = std::env::var("RR_LIVE").ok().and_then(|p| p.parse().ok()) {
                (s.host, s.port) = ("127.0.0.2".into(), port);
                (c.username, c.password) = ("someone".into(), "test-only".into());
            }
            Ok(Box::new(Win { tab: VncTab::start(&s, &c, &cc.egui_ctx), hwnd, frames: 0, start: None, i: 0, key: None, delays: Vec::new(), last_key: Instant::now() }))
        })).unwrap();
    }
}
