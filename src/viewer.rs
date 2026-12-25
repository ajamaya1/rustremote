//! The VNC viewer window. Networking and reconnects live in `session`; this
//! module draws the screen and maps keyboard/mouse input.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use minifb::{InputCallback, Key, KeyRepeat, MouseButton, MouseMode, ScaleMode, Window, WindowOptions};

pub use crate::connect::{check_peer, connect, connect_within, is_private, link_rtt, parse_target};
use crate::decode::Cursor;
use crate::keys;
use crate::net::Shared;
use crate::rfb;
use crate::session::{Event, Session};

pub struct ViewerOptions {
    /// Map Windows Ctrl to Mac Command and the Windows key to Control.
    pub swap: bool,
    /// Keep both clipboards in step.
    pub clipboard: bool,
    pub view_only: bool,
    pub title: String,
}

struct CharSink(Rc<RefCell<Vec<u32>>>);
impl InputCallback for CharSink {
    fn add_char(&mut self, uni_char: u32) {
        self.0.borrow_mut().push(uni_char);
    }
}

#[cfg(windows)]
fn screen_size() -> (usize, usize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXFULLSCREEN, SM_CYFULLSCREEN};
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXFULLSCREEN), GetSystemMetrics(SM_CYFULLSCREEN)) };
    if w > 0 && h > 0 { (w as usize, h as usize) } else { (1600, 900) }
}
#[cfg(not(windows))]
fn screen_size() -> (usize, usize) {
    (1600, 900)
}

/// Initial window size: the remote screen, shrunk (keeping aspect) to fit ours.
fn initial_window_size(fw: usize, fh: usize) -> (usize, usize) {
    let (sw, sh) = screen_size();
    let (maxw, maxh) = (sw as f64 * 0.95, sh as f64 * 0.95);
    let s = (maxw / fw as f64).min(maxh / fh as f64).min(1.0);
    (((fw as f64 * s) as usize).max(320), ((fh as f64 * s) as usize).max(200))
}

/// Mouse position in remote-screen coordinates.
#[derive(Clone, Copy, PartialEq)]
struct Ptr {
    x: u16,
    y: u16,
    inside: bool,
}

fn map_pointer(window: &Window, fbw: usize, fbh: usize) -> Option<Ptr> {
    let (mx, my) = window.get_unscaled_mouse_pos(MouseMode::Pass)?;
    let (ww, wh) = window.get_size();
    if ww == 0 || wh == 0 || fbw == 0 || fbh == 0 {
        return None;
    }
    // Undo the aspect-ratio letterboxing.
    let s = (ww as f32 / fbw as f32).min(wh as f32 / fbh as f32);
    let ox = (ww as f32 - fbw as f32 * s) / 2.0;
    let oy = (wh as f32 - fbh as f32 * s) / 2.0;
    let fx = (mx - ox) / s;
    let fy = (my - oy) / s;
    Some(Ptr {
        x: fx.clamp(0.0, (fbw - 1) as f32) as u16,
        y: fy.clamp(0.0, (fbh - 1) as f32) as u16,
        inside: fx >= 0.0 && fy >= 0.0 && fx < fbw as f32 && fy < fbh as f32,
    })
}

/// Pixels under the locally drawn cursor, so it can be erased cheaply.
struct Saved {
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    px: Vec<u32>,
}

fn draw_cursor(buf: &mut [u32], fbw: usize, fbh: usize, c: &Cursor, px: i64, py: i64) -> Option<Saved> {
    if c.w == 0 || c.h == 0 {
        return None;
    }
    let left = px - c.hot_x as i64;
    let top = py - c.hot_y as i64;
    let x0 = left.max(0) as usize;
    let y0 = top.max(0) as usize;
    let x1 = (left + c.w as i64).clamp(0, fbw as i64) as usize;
    let y1 = (top + c.h as i64).clamp(0, fbh as i64) as usize;
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let mut saved = Vec::with_capacity(w * h);
    for y in y0..y1 {
        saved.extend_from_slice(&buf[y * fbw + x0..y * fbw + x1]);
        let cy = (y as i64 - top) as usize;
        for x in x0..x1 {
            let i = cy * c.w + (x as i64 - left) as usize;
            if c.mask[i] {
                buf[y * fbw + x] = c.pixels[i];
            }
        }
    }
    Some(Saved { x0, y0, w, h, px: saved })
}

fn restore(buf: &mut [u32], fbw: usize, s: &Saved) {
    for row in 0..s.h {
        let d = (s.y0 + row) * fbw + s.x0;
        buf[d..d + s.w].copy_from_slice(&s.px[row * s.w..(row + 1) * s.w]);
    }
}

struct PointerState {
    last: Option<(u8, u16, u16)>,
    last_time: Instant,
}

/// Opens the viewer window and runs until it is closed or the session ends.
pub fn run(session: Session, opts: &ViewerOptions, pointer_interval: Duration) -> Result<()> {
    let shared = session.shared.clone();
    let (mut fbw, mut fbh) = {
        let fb = shared.fb.lock().unwrap();
        (fb.width, fb.height)
    };
    let (ww, wh) = initial_window_size(fbw, fbh);
    let mut window = Window::new(
        &opts.title,
        ww,
        wh,
        WindowOptions { resize: true, scale_mode: ScaleMode::AspectRatioStretch, ..WindowOptions::default() },
    )
    .context("could not open window")?;
    window.set_target_fps(60);

    let chars = Rc::new(RefCell::new(Vec::new()));
    window.set_input_callback(Box::new(CharSink(chars.clone())));

    let mut clipboard = if opts.clipboard { arboard::Clipboard::new().ok() } else { None };
    let mut last_clip = String::new();
    let mut was_active = true;

    let mut buf: Vec<u32> = vec![0; fbw * fbh];
    let mut held: HashMap<Key, u32> = HashMap::new();
    let mut pointer = PointerState { last: None, last_time: Instant::now() };

    let mut local_cursor: Option<Cursor> = None;
    let mut saved: Option<Saved> = None;
    let mut drawn_at: Option<Ptr> = None;
    let mut os_cursor_visible = true;
    let mut reconnecting = false;
    let mut force_redraw = false;

    while window.is_open() {
        // ---- session events ----
        loop {
            match session.events.try_recv() {
                Ok(Event::Bell) => {}
                Ok(Event::Clipboard(text)) => {
                    if let Some(cb) = clipboard.as_mut() {
                        let _ = cb.set_text(text.clone());
                    }
                    last_clip = text;
                }
                Ok(Event::Reconnecting(reason)) => {
                    eprintln!("Connection lost ({reason}); reconnecting...");
                    window.set_title(&format!("{} - reconnecting...", opts.title));
                    held.clear(); // the server forgets pressed keys on disconnect
                    shared.clear_outbox();
                    reconnecting = true;
                    // Dim the last picture so it's obvious the session is paused.
                    if let Some(s) = saved.take() {
                        restore(&mut buf, fbw, &s);
                    }
                    for p in buf.iter_mut() {
                        *p = (*p >> 1) & 0x7F7F7F;
                    }
                    force_redraw = true;
                }
                Ok(Event::Reconnected(desc)) => {
                    eprintln!("Reconnected: {desc}");
                    window.set_title(&opts.title);
                    reconnecting = false;
                    pointer.last = None;
                }
                Ok(Event::Closed(err)) => {
                    return match err {
                        Some(e) => Err(anyhow!("disconnected: {e}")),
                        None => Ok(()),
                    };
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }

        // ---- input ----
        let ptr = map_pointer(&window, fbw, fbh);
        let active = window.is_active();
        if !opts.view_only && !reconnecting {
            if active && !was_active {
                // Window regained focus: push the local clipboard to the Mac.
                if let Some(text) = clipboard.as_mut().and_then(|c| c.get_text().ok()) {
                    if text != last_clip {
                        shared.queue(&rfb::cut_text(&text));
                        last_clip = text;
                    }
                }
            }
            if !active && !held.is_empty() {
                // Lost focus: release everything so no key gets stuck down.
                for (_, ks) in held.drain() {
                    shared.queue(&rfb::key_event(false, ks));
                }
            }
            if active {
                handle_keys(&window, &shared, &mut held, &chars, opts.swap);
                if let Some(p) = ptr {
                    handle_mouse(&window, &shared, p, &mut pointer, pointer_interval);
                }
            } else {
                chars.borrow_mut().clear();
            }
            shared.flush();
        } else {
            chars.borrow_mut().clear();
        }
        was_active = active;

        // ---- local cursor ----
        if shared.cursor_changed.swap(false, Ordering::AcqRel) {
            local_cursor = shared.cursor.lock().unwrap().clone();
            force_redraw = true;
        }
        let show_local = local_cursor.is_some() && ptr.is_some_and(|p| p.inside);
        if show_local == os_cursor_visible {
            // Hide the Windows arrow while we draw the Mac's cursor ourselves.
            window.set_cursor_visibility(!show_local);
            os_cursor_visible = !show_local;
        }
        let cursor_pos = if show_local { ptr } else { None };

        // ---- draw: copy only what changed ----
        let damage = if reconnecting { Vec::new() } else { shared.take_damage() };
        if !damage.is_empty() || cursor_pos != drawn_at || force_redraw {
            if let Some(s) = saved.take() {
                restore(&mut buf, fbw, &s);
            }
            if !damage.is_empty() {
                let fb = shared.fb.lock().unwrap();
                if fb.width != fbw || fb.height != fbh {
                    fbw = fb.width;
                    fbh = fb.height;
                    buf = fb.pixels.clone();
                } else {
                    for d in damage {
                        let x2 = (d.x + d.w).min(fbw);
                        let y2 = (d.y + d.h).min(fbh);
                        if d.x < x2 {
                            for y in d.y..y2 {
                                let r = y * fbw;
                                buf[r + d.x..r + x2].copy_from_slice(&fb.pixels[r + d.x..r + x2]);
                            }
                        }
                    }
                }
            }
            if let (Some(c), Some(p)) = (&local_cursor, cursor_pos) {
                saved = draw_cursor(&mut buf, fbw, fbh, c, p.x as i64, p.y as i64);
            }
            drawn_at = cursor_pos;
            force_redraw = false;
            window.update_with_buffer(&buf, fbw, fbh).context("drawing window")?;
        } else {
            window.update();
        }
    }
    Ok(())
}

fn handle_keys(
    window: &Window,
    shared: &Shared,
    held: &mut HashMap<Key, u32>,
    chars: &Rc<RefCell<Vec<u32>>>,
    swap: bool,
) {
    for k in window.get_keys_released() {
        if let Some(ks) = held.remove(&k) {
            shared.queue(&rfb::key_event(false, ks));
        }
    }

    let combo = [Key::LeftCtrl, Key::RightCtrl, Key::LeftAlt, Key::RightAlt, Key::LeftSuper, Key::RightSuper]
        .iter()
        .any(|&k| window.is_key_down(k));

    for k in window.get_keys_pressed(KeyRepeat::Yes) {
        if keys::is_modifier(k) {
            if held.contains_key(&k) {
                continue; // auto-repeat of a modifier
            }
            if let Some(ks) = keys::modifier_keysym(k, swap) {
                held.insert(k, ks);
                shared.queue(&rfb::key_event(true, ks));
            }
        } else if let Some(ks) = keys::special_keysym(k) {
            held.insert(k, ks);
            shared.queue(&rfb::key_event(true, ks));
        } else if combo {
            // Shortcut like Cmd+C: send the plain key while the modifier is held.
            if let Some(ks) = keys::printable_keysym(k) {
                held.insert(k, ks);
                shared.queue(&rfb::key_event(true, ks));
            }
        }
    }

    // Typed text (respects Shift and the Windows keyboard layout).
    let typed: Vec<u32> = chars.borrow_mut().drain(..).collect();
    if !combo {
        for c in typed {
            if let Some(ks) = keys::char_keysym(c) {
                shared.queue(&rfb::key_event(true, ks));
                shared.queue(&rfb::key_event(false, ks));
            }
        }
    }
}

fn handle_mouse(window: &Window, shared: &Shared, p: Ptr, st: &mut PointerState, interval: Duration) {
    let mut mask = 0u8;
    if window.get_mouse_down(MouseButton::Left) {
        mask |= 1;
    }
    if window.get_mouse_down(MouseButton::Middle) {
        mask |= 2;
    }
    if window.get_mouse_down(MouseButton::Right) {
        mask |= 4;
    }

    // Ignore movement outside the picture unless dragging.
    if !p.inside && mask == 0 && st.last.is_none_or(|(m, _, _)| m == 0) {
        return;
    }

    // Button changes go out immediately; plain moves are rate-limited.
    let buttons_changed = st.last.is_none_or(|(m, _, _)| m != mask);
    let moved = st.last.is_none_or(|(_, x, y)| (x, y) != (p.x, p.y));
    if buttons_changed || (moved && st.last_time.elapsed() >= interval) {
        shared.queue(&rfb::pointer_event(mask, p.x, p.y));
        st.last = Some((mask, p.x, p.y));
        st.last_time = Instant::now();
    }

    if let Some((sx, sy)) = window.get_scroll_wheel() {
        let clicks = |v: f32| -> usize {
            let a = v.abs();
            if a >= 60.0 { (a / 120.0).round().max(1.0) as usize } else { 1 }
        };
        let wheel = |bit: u8, n: usize| {
            for _ in 0..n {
                shared.queue(&rfb::pointer_event(mask | bit, p.x, p.y));
                shared.queue(&rfb::pointer_event(mask, p.x, p.y));
            }
        };
        if sy != 0.0 {
            wheel(if sy > 0.0 { 8 } else { 16 }, clicks(sy));
        }
        if sx != 0.0 {
            wheel(if sx > 0.0 { 64 } else { 32 }, clicks(sx));
        }
        st.last = Some((mask, p.x, p.y));
    }
}
