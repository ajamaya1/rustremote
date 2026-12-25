//! RDP in a tab for macOS (and other systems without Microsoft's control),
//! using IronRDP. Same interface as the Windows version in rdp_embed.rs.
//!
//! The connection runs on a thread of its own (rdp_engine.rs) and keeps a copy
//! of the remote screen; the tab here draws it and sends input.

#[path = "rdp_engine.rs"]
mod engine;

/// The certificates the user chose to trust.
const KNOWN: &str = "rdp-known-pcs.txt";

/// Forgets the certificate of a PC. False: none was remembered.
pub fn forget_certificate(dir: &std::path::Path, host: &str, port: u16) -> Result<bool> {
    forget_fingerprint(&dir.join(KNOWN), &Destination::from_parts(host, port).to_string())
}

use self::engine::*;
use crate::theme;
use crate::launch::{split_user, ResolvedCreds};
use crate::store::{RdpNetwork, Session};
use crate::tabs::{behind_dialog, TabHost, TabSession, TabStatus, Wake, LINK_CHANGED, NOT_CONNECTED};
use crate::vnc_tab::{fit_rect, map_pointer, texture_step};
use anyhow::Result;
use ironrdp::client::config::Destination;
use eframe::egui::{
    self, Align2, Color32, ColorImage, Context, CursorIcon, Event, EventFilter, FontId, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2,
    Rect, RichText, Sense, TextureHandle, TextureOptions, Vec2,
};
use ironrdp::client::rdp::RdpInputEvent;
use ironrdp::input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp::pdu::input::fast_path::FastPathInputEvent;
use rustremote::fill::{Fill, Press, Target, Way};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const RESIZE_DEBOUNCE: Duration = Duration::from_millis(400);
/// Largest pointer picture drawn; Remote Desktop's own limit is 384 x 384.
const MAX_POINTER: usize = 512;

// ------------------------------------------------------------- keyboard --

/// Keys that don't type text: PC scan code (and whether it has the E0 prefix).
fn special(k: Key) -> Option<(bool, u8)> {
    use Key::*;
    Some(match k {
        Escape => (false, 0x01),
        Backspace => (false, 0x0e),
        Tab => (false, 0x0f),
        Enter => (false, 0x1c),
        Insert => (true, 0x52),
        Delete => (true, 0x53),
        Home => (true, 0x47),
        End => (true, 0x4f),
        PageUp => (true, 0x49),
        PageDown => (true, 0x51),
        ArrowUp => (true, 0x48),
        ArrowDown => (true, 0x50),
        ArrowLeft => (true, 0x4b),
        ArrowRight => (true, 0x4d),
        F1 => (false, 0x3b), F2 => (false, 0x3c), F3 => (false, 0x3d), F4 => (false, 0x3e), F5 => (false, 0x3f),
        F6 => (false, 0x40), F7 => (false, 0x41), F8 => (false, 0x42), F9 => (false, 0x43), F10 => (false, 0x44),
        F11 => (false, 0x57), F12 => (false, 0x58), F13 => (false, 0x64), F14 => (false, 0x65), F15 => (false, 0x66),
        _ => return None,
    })
}

/// Scan code of a typing key on a US keyboard, and what it types without and with Shift.
fn us_key(k: Key) -> Option<(u8, char, char)> {
    use Key::*;
    Some(match k {
        Num1 => (0x02, '1', '!'), Num2 => (0x03, '2', '@'), Num3 => (0x04, '3', '#'), Num4 => (0x05, '4', '$'),
        Num5 => (0x06, '5', '%'), Num6 => (0x07, '6', '^'), Num7 => (0x08, '7', '&'), Num8 => (0x09, '8', '*'),
        Num9 => (0x0a, '9', '('), Num0 => (0x0b, '0', ')'), Minus => (0x0c, '-', '_'), Equals => (0x0d, '=', '+'),
        Q => (0x10, 'q', 'Q'), W => (0x11, 'w', 'W'), E => (0x12, 'e', 'E'), R => (0x13, 'r', 'R'), T => (0x14, 't', 'T'),
        Y => (0x15, 'y', 'Y'), U => (0x16, 'u', 'U'), I => (0x17, 'i', 'I'), O => (0x18, 'o', 'O'), P => (0x19, 'p', 'P'),
        OpenBracket => (0x1a, '[', '{'), CloseBracket => (0x1b, ']', '}'),
        A => (0x1e, 'a', 'A'), S => (0x1f, 's', 'S'), D => (0x20, 'd', 'D'), F => (0x21, 'f', 'F'), G => (0x22, 'g', 'G'),
        H => (0x23, 'h', 'H'), J => (0x24, 'j', 'J'), K => (0x25, 'k', 'K'), L => (0x26, 'l', 'L'),
        Semicolon => (0x27, ';', ':'), Quote => (0x28, '\'', '"'), Backtick => (0x29, '`', '~'), Backslash => (0x2b, '\\', '|'),
        Z => (0x2c, 'z', 'Z'), X => (0x2d, 'x', 'X'), C => (0x2e, 'c', 'C'), V => (0x2f, 'v', 'V'), B => (0x30, 'b', 'B'),
        N => (0x31, 'n', 'N'), M => (0x32, 'm', 'M'), Comma => (0x33, ',', '<'), Period => (0x34, '.', '>'), Slash => (0x35, '/', '?'),
        Space => (0x39, ' ', ' '),
        _ => return None,
    })
}

const SHIFT: (bool, u8) = (false, 0x2a);
const CTRL: (bool, u8) = (false, 0x1d);
const ALT: (bool, u8) = (false, 0x38);
const WIN: (bool, u8) = (true, 0x5b);

/// Turns local key events into RDP input. Keys that mean the same on a US
/// keyboard go as key presses (so they work everywhere, including games and
/// login screens); any other character is sent as text, so every keyboard
/// layout types what it says. Cmd acts as Ctrl (Cmd+C copies, as on a Mac).
struct Keys {
    db: Database,
    held: HashMap<Key, (bool, u8)>,
    mods: Vec<(bool, u8)>,
    out: Vec<FastPathInputEvent>,
}

impl Keys {
    fn new() -> Self {
        Self { db: Database::new(), held: HashMap::new(), mods: Vec::new(), out: Vec::new() }
    }

    fn op(&mut self, op: Operation) {
        self.out.extend(self.db.apply([op]));
    }
    fn set(&mut self, (ext, code): (bool, u8), down: bool) {
        let sc = Scancode::from_u8(ext, code);
        self.op(if down { Operation::KeyPressed(sc) } else { Operation::KeyReleased(sc) });
    }
    fn tap(&mut self, k: (bool, u8)) {
        self.set(k, true);
        self.set(k, false);
    }
    fn unicode(&mut self, s: &str) {
        for c in s.chars() {
            self.op(Operation::UnicodeKeyPressed(c));
            self.op(Operation::UnicodeKeyReleased(c));
        }
    }

    /// Presses the keys together, e.g. Ctrl+Alt+Del.
    fn combo(&mut self, keys: &[(bool, u8)]) {
        self.release_keys();
        for k in keys {
            self.set(*k, true);
        }
        for k in keys.iter().rev() {
            self.set(*k, false);
        }
    }

    fn sync_mods(&mut self, m: Modifiers) {
        let want: Vec<_> =
            [(m.ctrl || m.mac_cmd, CTRL), (m.shift, SHIFT), (m.alt, ALT)].into_iter().filter(|(on, _)| *on).map(|(_, k)| k).collect();
        for k in std::mem::take(&mut self.mods) {
            if want.contains(&k) {
                self.mods.push(k);
            } else {
                self.set(k, false);
            }
        }
        for k in want {
            if !self.mods.contains(&k) {
                self.set(k, true);
                self.mods.push(k);
            }
        }
    }

    fn release_keys(&mut self) {
        for (_, k) in std::mem::take(&mut self.held) {
            self.set(k, false);
        }
        self.sync_mods(Modifiers::NONE);
    }

    /// Releases every key and mouse button.
    fn release_all(&mut self) {
        self.held.clear();
        self.mods.clear();
        self.out.extend(self.db.release_all());
    }

    /// Forgets everything: a new connection starts with nothing held.
    fn reset(&mut self) {
        *self = Self::new();
    }

    fn events(&mut self, events: &[Event], now: Modifiers) {
        let mut i = 0;
        while i < events.len() {
            let ev = &events[i];
            i += 1;
            match ev {
                Event::Key { key, physical_key, pressed: false, modifiers, .. } => {
                    if let Some(k) = self.held.remove(&physical_key.unwrap_or(*key)) {
                        self.set(k, false);
                    }
                    self.sync_mods(*modifiers);
                }
                Event::Key { key, physical_key, pressed: true, modifiers: m, .. } => {
                    // The text this key typed, if any, follows right away.
                    let text = match events.get(i) {
                        Some(Event::Text(t)) => {
                            i += 1;
                            Some(t.as_str())
                        }
                        _ => None,
                    };
                    self.sync_mods(*m);
                    self.press(*key, physical_key.unwrap_or(*key), *m, text);
                }
                Event::Text(t) => {
                    self.sync_mods(now);
                    self.typed(t);
                }
                Event::Copy => self.shortcut(0x2e, now),
                Event::Cut => self.shortcut(0x2d, now),
                Event::Paste(_) => self.shortcut(0x2f, now),
                _ => {}
            }
        }
        self.sync_mods(now);
    }

    fn shortcut(&mut self, code: u8, now: Modifiers) {
        self.sync_mods(Modifiers { ctrl: true, ..now });
        self.set((false, code), true);
        self.set((false, code), false);
    }

    /// Text that isn't a US key: Alt must not turn it into a menu shortcut.
    fn typed(&mut self, t: &str) {
        let alt = self.mods.contains(&ALT);
        if alt {
            self.set(ALT, false);
        }
        self.unicode(t);
        if alt {
            self.set(ALT, true);
        }
    }

    fn press(&mut self, key: Key, phys: Key, m: Modifiers, text: Option<&str>) {
        if let Some(k) = special(key).or_else(|| special(phys)) {
            self.held.insert(phys, k);
            return self.set(k, true);
        }
        let us = us_key(key).or_else(|| us_key(phys));
        let one = text.and_then(|t| {
            let mut c = t.chars();
            c.next().filter(|_| c.next().is_none())
        });
        let same = matches!((us, one), (Some((_, lo, up)), Some(c)) if c == if m.shift { up } else { lo });
        // Option+L is "@" on a German Mac: that is typing. Otherwise Option is Alt.
        let option_typing = m.alt && !same && one.is_some_and(|c| c.is_ascii_punctuation());
        match (us, text) {
            (Some((code, ..)), _) if m.ctrl || m.mac_cmd || same || (m.alt && !option_typing) => {
                self.set((false, code), true);
                if m.mac_cmd {
                    self.set((false, code), false); // macOS may not report the release
                } else {
                    self.held.insert(phys, (false, code));
                }
            }
            (_, Some(t)) => self.typed(t),
            _ => {}
        }
    }
}

// ------------------------------------------------------------------ tab --

struct CursorTex {
    tex: TextureHandle,
    size: Vec2,
    hot: Vec2,
}

#[cfg(target_os = "macos")]
mod clip {
    use super::*;
    use ironrdp::cliprdr::backend::{ClipboardMessage, ClipboardMessageProxy};
    use ironrdp_cliprdr_native::MacClipboard;

    struct Proxy(Arc<Shared>);
    impl std::fmt::Debug for Proxy {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Proxy")
        }
    }
    impl ClipboardMessageProxy for Proxy {
        fn send_clipboard_message(&self, message: ClipboardMessage) {
            if let Some(i) = &lock(&self.0.st).input {
                let _ = i.send_clipboard(message);
            }
        }
    }

    /// The Mac's clipboard. Lives on the main thread.
    pub struct Clip(MacClipboard);
    impl Clip {
        pub fn new(sh: &Arc<Shared>) -> Option<(Self, ClipFactory)> {
            // SAFETY: no arguments, no side effects.
            if unsafe { libc::pthread_main_np() } == 0 {
                return None;
            }
            match MacClipboard::new(Proxy(sh.clone())) {
                Ok(c) => {
                    let f = Arc::new(Mutex::new(c.backend_factory()));
                    Some((Self(c), f))
                }
                Err(e) => {
                    sh.log(format!("clipboard sharing is not available: {e}"));
                    None
                }
            }
        }
        pub fn poll(&mut self, ctx: &Context) {
            self.0.poll();
            ctx.request_repaint_after(Duration::from_millis(if self.0.needs_poll() { 20 } else { 300 }));
        }
    }
}
#[cfg(not(target_os = "macos"))]
mod clip {
    use super::*;
    pub struct Clip;
    impl Clip {
        pub fn new(_: &Arc<Shared>) -> Option<(Self, ClipFactory)> {
            None
        }
        pub fn poll(&mut self, _: &Context) {}
    }
}

pub struct RdpTab {
    name: String,
    /// Taken when the connection starts, at the first drawing.
    params: Option<Params>,
    dynamic: bool,
    fixed: Option<(u16, u16)>,
    slow: bool,
    sh: Option<Arc<Shared>>,
    /// Redraws the window the tab is in.
    wake: Option<Wake>,
    clip: Option<clip::Clip>,
    /// Set if the tab was closed before it ever connected.
    early_close: bool,

    tex: Option<(TextureHandle, [usize; 2])>,
    cursor: Option<CursorTex>,
    hide_cursor: bool,
    keys: Keys,
    unsent: Vec<FastPathInputEvent>,
    was_connected: bool,
    pending_size: Option<((u16, u16, u32), Instant)>,
    wheel: Vec2,
    last_move: Instant,
    was_focused: bool,
    focus_requested: bool,
}

/// An area of the remote screen, taking every `step`th pixel.
fn screen_image(sc: &Screen, (x1, y1, x2, y2): Area, step: usize) -> ColorImage {
    let size = [(x2 - x1).div_ceil(step), (y2 - y1).div_ceil(step)];
    let mut pixels = Vec::with_capacity(size[0] * size[1]);
    let color = |p: &[u8; 4]| Color32::from_rgba_premultiplied(p[0], p[1], p[2], p[3]);
    for y in (y1..y2).step_by(step) {
        let row = &sc.px[y * sc.w + x1..y * sc.w + x2];
        if step == 1 {
            pixels.extend(row.iter().map(color));
        } else {
            pixels.extend(row.iter().step_by(step).map(color));
        }
    }
    ColorImage { size, pixels }
}

/// Remote size for an area of the window; `ppp` is physical pixels per point.
fn remote_size(points: Vec2, ppp: f32, slow: bool) -> (u16, u16, u32) {
    // Four times the pixels on a Retina screen is too much for a slow link.
    let ppp = if slow { 1.0 } else { ppp };
    let px = |v: f32| ((v * ppp).round() as i32).clamp(200, 8192) as u16 & !1;
    const VALID: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
    let want = (ppp * 100.0).round() as i64;
    let scale = VALID.into_iter().min_by_key(|v| (*v as i64 - want).abs()).unwrap_or(100);
    (px(points.x), px(points.y), scale)
}

impl RdpTab {
    pub fn new(s: &Session, c: &ResolvedCreds) -> Result<Self> {
        let (user, domain) = split_user(&c.username, &c.domain);
        // ".\user" means an account of that PC itself: no domain.
        let user = user.strip_prefix(".\\").map(String::from).unwrap_or(user);
        let o = s.rdp.clone();
        let fixed = (!o.dynamic_resolution && o.width >= 200 && o.height >= 200)
            .then(|| (o.width.min(8192) as u16 & !1, o.height.min(8192) as u16));
        Ok(Self {
            name: s.host.clone(),
            dynamic: o.dynamic_resolution,
            fixed,
            slow: matches!(o.network, RdpNetwork::Cellular | RdpNetwork::VerySlow),
            params: Some(Params {
                host: s.host.clone(),
                port: s.port,
                user,
                domain,
                password: Zeroizing::new(c.password.clone()),
                allow_no_nla: o.allow_no_nla,
                opts: o,
                known: crate::store::data_dir().join(KNOWN),
            }),
            sh: None,
            wake: None,
            clip: None,
            early_close: false,
            tex: None,
            cursor: None,
            hide_cursor: false,
            keys: Keys::new(),
            unsent: Vec::new(),
            was_connected: false,
            pending_size: None,
            wheel: Vec2::ZERO,
            last_move: Instant::now(),
            was_focused: false,
            focus_requested: false,
        })
    }

    fn start(&mut self, ctx: &Context, size: (u16, u16, u32)) {
        let Some(p) = self.params.take() else { return };
        let wake = Wake::new(ctx);
        let sh = Arc::new(Shared {
            st: Mutex::new(State {
                status: TabStatus::Connecting,
                log: Vec::new(),
                ask: None,
                input: None,
                size,
                pointer: Pointer::Arrow,
                pointer_changed: false,
                deadline: Instant::now() + CONNECT_LIMIT,
                trusted_once: None,
                refused: false,
                link: 0,
                takes_text: false,
            }),
            screen: Mutex::new(Screen::default()),
            stop: AtomicBool::new(false),
            wake: Box::new({
                let wake = wake.clone();
                move || wake.request_repaint()
            }),
        });
        self.sh = Some(sh.clone());
        self.wake = Some(wake);
        if p.user.is_empty() || p.password.is_empty() {
            sh.set(TabStatus::Closed(Some(
                "A user name and password are needed. Click \"Reconnect\" to enter them.".into(),
            )));
            return;
        }
        sh.log(format!("connecting to {}:{} as \"{}\", {}x{} at {}%", p.host, p.port, p.user, size.0, size.1, size.2));
        let mut factory = None;
        if p.opts.clipboard {
            if let Some((c, f)) = clip::Clip::new(&sh) {
                self.clip = Some(c);
                factory = Some(f);
            }
        }
        let started = std::thread::Builder::new()
            .name("rdp".into())
            .stack_size(8 << 20)
            .spawn({
                let sh = sh.clone();
                move || run_session(p, sh, factory)
            });
        if let Err(e) = started {
            sh.set(TabStatus::Closed(Some(format!("Could not start: {e}"))));
        }
    }

    /// Sends what is waiting; keeps it for later if the queue is full.
    fn flush(&mut self) {
        self.unsent.append(&mut self.keys.out);
        let Some(input) = self.sh.as_ref().and_then(|s| lock(&s.st).input.clone()) else {
            self.unsent.clear();
            return;
        };
        while !self.unsent.is_empty() {
            let n = self.unsent.len().min(15);
            let part = self.unsent[..n].iter().cloned().collect();
            if input.try_send(RdpInputEvent::FastPath(part)).is_err() {
                self.unsent.truncate(2000);
                break;
            }
            self.unsent.drain(..n);
        }
    }

    fn update_texture(&mut self, ctx: &Context, sh: &Shared) -> Option<(usize, usize)> {
        let mut sc = lock(&sh.screen);
        let (w, h) = (sc.w, sc.h);
        if w == 0 || h == 0 {
            return None;
        }
        let opts = TextureOptions::LINEAR;
        // A screen larger than the graphics card's textures is drawn smaller.
        let step = texture_step(w, h, ctx.input(|i| i.max_texture_side));
        // Copied out under the lock, which the connection needs for its next
        // picture; handed to egui after it.
        let whole = step > 1 || !matches!(&self.tex, Some((_, size)) if *size == [w, h]);
        let mut parts: Vec<_> = sc.take_damage();
        if whole && !(parts.is_empty() && self.tex.is_some()) {
            parts = vec![(0, 0, w, h)];
        }
        let images: Vec<_> = parts.into_iter().map(|a| ([a.0, a.1], screen_image(&sc, a, step))).collect();
        drop(sc);
        for (at, img) in images {
            match &mut self.tex {
                Some((tex, _)) if !whole => tex.set_partial(at, img, opts),
                Some((tex, size)) => {
                    tex.set(img, opts);
                    *size = [w, h];
                }
                None => self.tex = Some((ctx.load_texture("rdp-screen", img, opts), [w, h])),
            }
        }
        Some((w, h))
    }

    fn update_cursor(&mut self, ctx: &Context, sh: &Shared) {
        let pointer = {
            let mut st = lock(&sh.st);
            if !std::mem::take(&mut st.pointer_changed) {
                return;
            }
            st.pointer.clone()
        };
        self.cursor = None;
        self.hide_cursor = false;
        match pointer {
            Pointer::Arrow => {}
            Pointer::Hidden => self.hide_cursor = true,
            Pointer::Image(p) => {
                let size = [p.width as usize, p.height as usize];
                if size[0] == 0 || size[1] == 0 || size[0].max(size[1]) > MAX_POINTER || p.bitmap_data.len() != size[0] * size[1] * 4 {
                    self.hide_cursor = size[0] == 0 || size[1] == 0;
                    return;
                }
                let img = ColorImage::from_rgba_unmultiplied(size, &p.bitmap_data);
                self.cursor = Some(CursorTex {
                    tex: ctx.load_texture("rdp-cursor", img, TextureOptions::NEAREST),
                    size: Vec2::new(p.width as f32, p.height as f32),
                    hot: Vec2::new(p.hotspot_x as f32, p.hotspot_y as f32),
                });
            }
        }
    }

    fn follow_size(&mut self, ctx: &Context, sh: &Shared, want: (u16, u16, u32)) {
        if !self.dynamic || want == lock(&sh.st).size {
            self.pending_size = None;
            return;
        }
        match self.pending_size {
            Some((p, since)) if p == want => {
                if since.elapsed() < RESIZE_DEBOUNCE {
                    ctx.request_repaint_after(RESIZE_DEBOUNCE);
                    return;
                }
                let mut st = lock(&sh.st);
                let ev = RdpInputEvent::Resize { width: want.0, height: want.1, scale_factor: want.2, physical_size: None };
                if st.input.as_ref().is_some_and(|i| i.try_send(ev).is_ok()) {
                    st.size = want;
                    self.pending_size = None;
                }
            }
            _ => {
                self.pending_size = Some((want, Instant::now()));
                ctx.request_repaint_after(RESIZE_DEBOUNCE);
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, status: &TabStatus) {
        // Always there, or connecting would change the size of the session.
        theme::tool_row(ui, |ui| {
            if *status != TabStatus::Connected {
                ui.disable();
            }
            ui.menu_button("Send keys", |ui| {
                const DEL: (bool, u8) = (true, 0x53);
                let list: [(&str, &[(bool, u8)]); 9] = [
                    ("Ctrl+Alt+Del", &[CTRL, ALT, DEL]),
                    ("Windows key", &[WIN]),
                    ("Switch window (Alt+Tab)", &[ALT, (false, 0x0f)]),
                    ("Close window (Alt+F4)", &[ALT, (false, 0x3e)]),
                    ("Show desktop (Win+D)", &[WIN, (false, 0x20)]),
                    ("Lock (Win+L)", &[WIN, (false, 0x26)]),
                    ("Task Manager (Ctrl+Shift+Esc)", &[CTRL, SHIFT, (false, 0x01)]),
                    ("Screenshot (Win+Shift+S)", &[WIN, SHIFT, (false, 0x1f)]),
                    ("F11", &[(false, 0x57)]),
                ];
                for (label, keys) in list {
                    if theme::menu_item(ui, label) {
                        self.keys.combo(keys);
                        self.focus_requested = false; // back to the session
                    }
                }
            });
        });
    }

    /// Shows the waiting certificate question. Returns whether there is one.
    fn ask_certificate(&self, ui: &mut egui::Ui, rect: Rect, sh: &Shared) -> bool {
        let st = lock(&sh.st);
        let Some(ask) = &st.ask else { return false };
        let area = Rect::from_center_size(rect.center(), Vec2::new(rect.width().min(560.0), rect.height().min(300.0)));
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::Frame::popup(ui.style()).inner_margin(16.0).show(ui, |ui| {
                if ask.changed {
                    ui.label(RichText::new("This computer's key has changed").color(theme::of(ui.ctx()).bad).font(theme::strong_font(ui.ctx(), 17.0)));
                    ui.add_space(6.0);
                    ui.label(format!(
                        "{} showed another key than the one you trusted. That is normal after a reinstall, and Windows renews its key now \
                         and then. It can also mean that someone answers in its place. If you don't know why, cancel and check on that computer.",
                        ask.endpoint
                    ));
                } else {
                    ui.label(RichText::new("Do you trust this computer?").font(theme::strong_font(ui.ctx(), 17.0)));
                    ui.add_space(6.0);
                    ui.label(format!(
                        "You haven't connected to {} before, so it can't be checked that it is the right one. Your password has not been sent \
                         yet. If you can, compare this fingerprint with the one on that computer.",
                        ask.endpoint
                    ));
                }
                ui.add_space(6.0);
                theme::quiet(ui, "Fingerprint (SHA-256):");
                ui.add(egui::Label::new(RichText::new(&ask.fingerprint).monospace().size(11.0)).wrap());
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if theme::button(ui, theme::Kind::Normal, "Cancel").clicked() {
                        let _ = ask.reply.send(Answer::No);
                    }
                    if theme::button(ui, theme::Kind::Normal, "Connect once").clicked() {
                        let _ = ask.reply.send(Answer::Once);
                    }
                    let always = if ask.changed { "Trust the new key" } else { "Connect and remember" };
                    if theme::button(ui, theme::Kind::Normal, always).clicked() {
                        let _ = ask.reply.send(Answer::Always);
                    }
                });
            });
        });
        true
    }

    fn message(ui: &egui::Ui, rect: Rect, text: &str, sub: Option<&str>) {
        let p = ui.painter_at(rect);
        let r = p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(18.0), theme::REMOTE_TEXT);
        if let Some(sub) = sub {
            let g = p.layout(sub.to_string(), FontId::proportional(14.0), theme::REMOTE_TEXT2, (rect.width() - 40.0).clamp(100.0, 700.0));
            p.galley(Pos2::new(rect.center().x - g.size().x / 2.0, r.bottom() + 8.0), g, theme::REMOTE_TEXT2);
        }
    }

    fn pointer_input(&mut self, ui: &egui::Ui, img: Rect, scale: f32, fb: (usize, usize), hovered: bool) {
        let (events, pos) = ui.input(|i| (i.events.clone(), i.pointer.latest_pos()));
        let at = |p: Pos2| map_pointer(p, img.min, scale, fb.0, fb.1).map(|m| MousePosition { x: m.x, y: m.y });
        for ev in &events {
            match ev {
                Event::PointerButton { pos, button, pressed, .. } => {
                    let b = match button {
                        PointerButton::Primary => MouseButton::Left,
                        PointerButton::Secondary => MouseButton::Right,
                        PointerButton::Middle => MouseButton::Middle,
                        PointerButton::Extra1 => MouseButton::X1,
                        PointerButton::Extra2 => MouseButton::X2,
                    };
                    let ok = if *pressed { hovered && img.contains(*pos) } else { self.keys.db.is_mouse_button_pressed(b) };
                    if let (true, Some(p)) = (ok, at(*pos)) {
                        self.keys.op(Operation::MouseMove(p));
                        self.keys.op(if *pressed { Operation::MouseButtonPressed(b) } else { Operation::MouseButtonReleased(b) });
                    }
                }
                Event::MouseWheel { unit, delta, .. } if hovered => {
                    // 120 units are one notch of a mouse wheel.
                    let per = if *unit == MouseWheelUnit::Point { 120.0 / 50.0 } else { 120.0 };
                    self.wheel += *delta * per;
                    if let Some(p) = pos.and_then(at) {
                        self.keys.op(Operation::MouseMove(p));
                    }
                    let (x, y) = (self.wheel.x.trunc(), self.wheel.y.trunc());
                    self.wheel -= Vec2::new(x, y);
                    if y != 0.0 {
                        self.keys.op(Operation::WheelRotations(WheelRotations { is_vertical: true, rotation_units: y.clamp(-255.0, 255.0) as i16 }));
                    }
                    if x != 0.0 {
                        self.keys.op(Operation::WheelRotations(WheelRotations { is_vertical: false, rotation_units: -x.clamp(-255.0, 255.0) as i16 }));
                    }
                }
                _ => {}
            }
        }
        if hovered || self.keys.db.mouse_buttons_state().any() {
            if let Some(p) = pos.and_then(at) {
                let every = Duration::from_millis(if self.slow { 50 } else { 12 });
                if self.last_move.elapsed() >= every {
                    if p != self.keys.db.mouse_position() {
                        self.last_move = Instant::now();
                        self.keys.op(Operation::MouseMove(p));
                    }
                } else {
                    ui.ctx().request_repaint_after(every);
                }
            }
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let status = self.status();
        if let (Some(c), false) = (&mut self.clip, matches!(status, TabStatus::Closed(_))) {
            c.poll(ctx);
        }
        let connected = status == TabStatus::Connected;
        if connected != self.was_connected {
            self.was_connected = connected;
            self.keys.reset();
            self.unsent.clear();
            if connected {
                // Both sides start with Caps Lock off and Num Lock on; capitals arrive as typed.
                self.unsent.push(ironrdp::input::synchronize_event(false, true, false, false));
            }
        }
    }
}

impl TabSession for RdpTab {
    fn fill_target(&mut self) -> Result<Target, String> {
        let Some(sh) = &self.sh else { return Err(NOT_CONNECTED.into()) };
        let st = lock(&sh.st);
        if st.status != TabStatus::Connected || st.input.is_none() {
            return Err(NOT_CONNECTED.into());
        }
        if !st.takes_text {
            return Err("This PC only takes single keys, and a different keyboard layout there could change the password. Type it by hand.".into());
        }
        Ok(Target { link: st.link, way: Way::Characters, asks: true })
    }

    fn type_login(&mut self, fill: Fill, link: u64) -> Result<(), String> {
        let t = self.fill_target()?;
        if t.link != link {
            return Err(LINK_CHANGED.into());
        }
        fill.check(t.way)?;
        if !self.unsent.is_empty() {
            return Err("The connection is too slow right now, so nothing was typed. Try again.".into());
        }
        self.keys.release_all();
        // Caps Lock off, as at the start of a connection.
        self.keys.out.push(ironrdp::input::synchronize_event(false, true, false, false));
        for p in fill.presses() {
            match p {
                Press::Char(c) => self.keys.unicode(c.encode_utf8(&mut [0; 4])),
                Press::Tab => self.keys.tap((false, 0x0f)),
                Press::Enter => self.keys.tap((false, 0x1c)),
            }
        }
        self.flush();
        self.focus_requested = false; // focus the screen again
        Ok(())
    }

    fn ui(&mut self, ui: &mut egui::Ui, host: &TabHost) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let status = self.status();
        self.toolbar(ui, &status);
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        ui.painter_at(rect).rect_filled(rect, 0.0, theme::REMOTE);

        let mut want = remote_size(rect.size(), host.pixels_per_point, self.slow);
        if let Some((w, h)) = self.fixed {
            (want.0, want.1) = (w, h);
        }
        if self.sh.is_none() && !self.early_close {
            self.start(&ctx, want);
        }
        let Some(sh) = self.sh.clone() else { return };
        if self.ask_certificate(ui, rect, &sh) {
            return;
        }
        let fb = self.update_texture(&ctx, &sh);
        self.update_cursor(&ctx, &sh);
        let (Some(fb), Some((tex, _))) = (fb, &self.tex) else {
            match &status {
                TabStatus::Closed(e) => Self::message(ui, rect, "Not connected", e.as_deref()),
                TabStatus::Reconnecting(why) => Self::message(ui, rect, "Reconnecting…", Some(why)),
                _ => Self::message(ui, rect, &format!("Connecting to {} ...", self.name), None),
            }
            return;
        };
        // Pixel for pixel if it fits, as it does once the remote size followed the tab.
        let ppp = host.pixels_per_point;
        let (mut img, scale) = fit_rect(rect, fb.0, fb.1, ppp, self.slow || self.fixed.is_some());
        img = img.translate((img.min.to_vec2() * ppp).round() / ppp - img.min.to_vec2());
        let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        ui.painter_at(rect).image(tex.id(), img, full, theme::AS_IS);

        if status != TabStatus::Connected {
            ui.painter_at(rect).rect_filled(rect, 0.0, theme::REMOTE_SHADE);
            match &status {
                TabStatus::Closed(e) => Self::message(ui, rect, "Disconnected", e.as_deref()),
                TabStatus::Reconnecting(why) => Self::message(ui, rect, "Reconnecting…", Some(why)),
                _ => {}
            }
            self.was_focused = false;
            return;
        }
        self.follow_size(&ctx, &sh, want);

        if behind_dialog(ui) {
            resp.surrender_focus();
            self.focus_requested = false; // taken when the dialog has gone
        } else if !self.focus_requested || resp.clicked() || resp.drag_started() || resp.is_pointer_button_down_on() {
            resp.request_focus();
            self.focus_requested = true;
        }
        if resp.has_focus() {
            let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        }
        let window_focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        let focused = resp.has_focus() && window_focused;
        if !focused && self.was_focused {
            self.keys.release_all();
        }
        self.was_focused = focused;

        let hovered = resp.hovered() && window_focused;
        self.pointer_input(ui, img, scale, fb, hovered);
        if focused {
            let (events, mods) = ui.input(|i| (i.events.clone(), i.modifiers));
            self.keys.events(&events, mods);
            ui.input_mut(|i| {
                i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)))
            });
        }
        self.flush();

        if hovered {
            if let (Some(c), Some(pos)) = (&self.cursor, ui.input(|i| i.pointer.latest_pos())) {
                ctx.set_cursor_icon(CursorIcon::None);
                ui.painter_at(rect).image(c.tex.id(), Rect::from_min_size(pos - c.hot * scale, c.size * scale), full, theme::AS_IS);
            } else if self.hide_cursor {
                ctx.set_cursor_icon(CursorIcon::None);
            }
        }
    }

    fn hidden(&mut self) {
        let Some(ctx) = self.wake.as_ref().map(|w| w.ctx.clone()) else { return };
        self.poll(&ctx);
        if self.was_focused {
            self.was_focused = false;
            self.keys.release_all();
        }
        self.flush();
    }

    fn moved(&mut self, to: egui::ViewportId) {
        if let Some(w) = &self.wake {
            w.move_to(to);
        }
        self.focus_requested = false; // each window has a keyboard focus of its own
    }

    fn status(&self) -> TabStatus {
        match &self.sh {
            Some(s) => lock(&s.st).status.clone(),
            None if self.early_close => TabStatus::Closed(None),
            None => TabStatus::Connecting,
        }
    }

    fn disconnect(&mut self) {
        self.params = None;
        let Some(sh) = &self.sh else {
            self.early_close = true;
            return;
        };
        sh.stop.store(true, Ordering::Release);
        let input = lock(&sh.st).input.clone();
        if let Some(i) = input {
            i.request_close();
        }
        sh.set(TabStatus::Closed(None));
    }

    fn log(&self) -> Vec<String> {
        self.sh.as_ref().map(|s| lock(&s.st).log.clone()).unwrap_or_default()
    }
}

impl Drop for RdpTab {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
#[path = "rdp_iron_tests.rs"]
mod tests;
