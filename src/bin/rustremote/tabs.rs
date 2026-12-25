//! Shared interface for sessions that live in a tab inside the main window.
//! RDP (embedded Microsoft Remote Desktop ActiveX control), VNC (in-app
//! renderer) and SSH (built-in terminal) all implement `TabSession`.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use eframe::egui::{Context, Rect, Sense, Ui, Vec2, ViewportId};

use rustremote::fill::{Fill, Target};

/// Why nothing is typed into a session that isn't up.
pub const NOT_CONNECTED: &str = "This session isn't connected.";
/// The session isn't the one the login was picked for.
pub const LINK_CHANGED: &str = "The connection dropped in the meantime, so nothing was typed. Try again.";

#[derive(Clone, Debug, PartialEq)]
pub enum TabStatus {
    Connecting,
    Connected,
    /// Link dropped; trying again. The string says why / which attempt.
    Reconnecting(String),
    /// Finished. `Some(reason)` if it ended with an error.
    Closed(Option<String>),
}

/// Is a dialog open over this? What is typed then is for the dialog, even if a
/// click beside its fields left the keyboard to nobody. A session that takes
/// it would send half a password to the wrong computer.
pub fn behind_dialog(ui: &Ui) -> bool {
    ui.memory(|m| !m.is_above_modal_layer(ui.layer_id()))
}

/// Redraws the window a session is shown in, from any thread. Only that one:
/// a busy session doesn't make the other windows redraw.
#[derive(Clone)]
pub struct Wake {
    pub ctx: Context,
    window: Arc<Mutex<ViewportId>>,
}

impl Wake {
    /// For a session shown in the window being drawn now (else the main one).
    pub fn new(ctx: &Context) -> Self {
        Self { ctx: ctx.clone(), window: Arc::new(Mutex::new(ctx.viewport_id())) }
    }
    pub fn request_repaint(&self) {
        self.request_repaint_after(Duration::ZERO);
    }
    pub fn request_repaint_after(&self, delay: Duration) {
        let id = *self.window.lock().unwrap_or_else(|e| e.into_inner());
        let wait = turns().iter_mut().find(|t| t.window == id).map_or(Duration::ZERO, |t| {
            let now = Instant::now();
            t.asked.get_or_insert(now);
            t.rest.saturating_duration_since(now)
        });
        let wait = wait.max(delay);
        // egui shortens a delay by one frame, and draws twice if it is zero.
        let frame = Duration::from_secs_f32(self.ctx.input(|i| i.predicted_dt).clamp(0.0, 0.1));
        self.ctx.request_repaint_after_for(if wait.is_zero() { Duration::from_nanos(1) } else { wait + frame }, id);
    }
    pub fn move_to(&self, window: ViewportId) {
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = window;
        self.ctx.request_repaint_of(window);
    }
}

/// How often every window is drawn at least while a session has its own, to
/// notice that the vault locked.
pub const BEAT: Duration = Duration::from_millis(500);

/// Windows redraws one window at a time and may always pick the same one while
/// it has something new. So one that keeps others waiting pauses for a moment.
struct Turn {
    window: ViewportId,
    drawn: Instant,
    /// The first redraw a session asked for since then.
    asked: Option<Instant>,
    /// Its session doesn't redraw it before this.
    rest: Instant,
}

static TURNS: Mutex<Vec<Turn>> = Mutex::new(Vec::new());

fn turns() -> MutexGuard<'static, Vec<Turn>> {
    TURNS.lock().unwrap_or_else(|e| e.into_inner())
}

/// This window is being drawn now. A minimised one doesn't need to be quick.
pub fn take_turn(window: ViewportId, minimised: bool) {
    let now = Instant::now();
    let mut all = turns();
    let waiting = cfg!(windows)
        && all.iter().any(|t| {
            t.window != window
                && (now > t.drawn + BEAT * 3 / 2 || t.asked.is_some_and(|a| now > a.max(t.rest) + Duration::from_millis(40)))
        });
    if !all.iter().any(|t| t.window == window) {
        all.push(Turn { window, drawn: now, asked: None, rest: now });
    }
    let Some(t) = all.iter_mut().find(|t| t.window == window) else { return };
    let pause = if minimised {
        BEAT
    } else if waiting {
        // Longer than this window takes, or there would be no pause at all.
        ((now - t.drawn) * 2).clamp(Duration::from_millis(20), Duration::from_millis(250))
    } else {
        Duration::ZERO
    };
    (t.drawn, t.asked, t.rest) = (now, None, now + pause);
}

/// This window is gone, or is the only one left.
pub fn no_more_turns(window: ViewportId) {
    turns().retain(|t| t.window != window);
}

/// What the container hands each tab every frame.
pub struct TabHost {
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    /// Win32 HWND of the window the tab is drawn in, or the main window's NSView
    /// on a Mac (for native child windows), 0 if unknown.
    pub parent_hwnd: isize,
    /// Physical pixels per egui point (for positioning native child windows).
    pub pixels_per_point: f32,
    /// Set in full screen where the bar at the top comes and goes.
    pub full: Option<Full>,
}

/// The session fills the screen. While the bar is there the session only moves
/// down, past the bottom edge: another size would change the remote screen.
#[derive(Clone, Copy, Debug)]
pub struct Full {
    /// The whole screen, in points.
    pub size: Vec2,
    /// The bar is there now, and the session's own buttons belong below it.
    pub bar: bool,
}

impl TabHost {
    /// Show the session's own buttons above it?
    pub fn tools(&self) -> bool {
        self.full.is_none_or(|f| f.bar)
    }

    /// Takes the place of the session itself: what is left, or a whole screen.
    pub fn area(&self, ui: &mut Ui) -> Rect {
        let left = ui.available_rect_before_wrap();
        ui.allocate_rect(left, Sense::hover());
        self.full.map_or(left, |f| Rect::from_min_size(left.min, f.size))
    }
}

pub trait TabSession {
    /// Draw the tab's content into `ui` (the whole area below the tab bar) and
    /// handle its input. Called only for the active tab, every frame.
    fn ui(&mut self, ui: &mut eframe::egui::Ui, host: &TabHost);
    /// Called every frame for tabs that are NOT visible (e.g. hide a native
    /// child window). Must be cheap.
    fn hidden(&mut self) {}
    /// From now on it is drawn in this window. `hidden` was called just before.
    fn moved(&mut self, _to: ViewportId) {}
    /// Its own window, if it isn't shown as a tab.
    fn window(&self) -> Option<ViewportId> {
        None
    }
    fn status(&self) -> TabStatus;
    /// Ends the connection. The tab may still be shown afterwards with Closed status.
    fn disconnect(&mut self);
    /// Whether a login can be typed into this session right now, and how. The
    /// error says why not, in the user's words.
    fn fill_target(&mut self) -> Result<Target, String> {
        Err("This kind of session can't be filled in from here.".into())
    }
    /// Types a login into this session: all of it, or nothing and an error.
    /// Refuses unless `fill_target` still gives this `link`.
    fn type_login(&mut self, _: Fill, _link: u64) -> Result<(), String> {
        self.fill_target().map(|_| ())
    }
    /// A word about the connection to show beside its state, e.g. "Live video".
    fn note(&self) -> Option<&'static str> {
        None
    }
    /// Recent log lines for the log window.
    fn log(&self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_take_turns() {
        let id = |n: &str| ViewportId::from_hash_of(("turns", n));
        let rest = |w| turns().iter().find(|t| t.window == w).map(|t| t.rest.saturating_duration_since(Instant::now()));
        let (busy, other) = (id("busy"), id("other"));
        take_turn(busy, true);
        assert!(rest(busy).unwrap() > BEAT / 2, "minimised: now and then is enough");
        take_turn(busy, false);
        take_turn(other, false);
        assert_eq!(rest(busy), Some(Duration::ZERO));

        // The other one has something to show, but this one is drawn again.
        let wake = Wake { ctx: Context::default(), window: Arc::new(Mutex::new(other)) };
        wake.request_repaint();
        std::thread::sleep(Duration::from_millis(60));
        take_turn(busy, false);
        assert_eq!(rest(busy).unwrap() > Duration::ZERO, cfg!(windows));
        take_turn(other, false);
        take_turn(busy, false);
        assert_eq!(rest(busy), Some(Duration::ZERO));
        no_more_turns(busy);
        no_more_turns(other);
        assert_eq!(rest(busy), None);
    }
}
