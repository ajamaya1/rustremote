//! Full screen on Windows: the session has the whole screen, and a bar with
//! the tabs and the way back shows when the mouse rests at the top edge.
//! (On a Mac the bar stays: the edge belongs to macOS' own menu bar.)

use std::time::{Duration, Instant};

use eframe::egui::{self, Pos2};

use super::{App, TabStatus};
use crate::tabs::Full;

/// How long the mouse rests at the edge before the bar comes: not each time
/// something at the top of the remote screen is clicked.
const REST: Duration = Duration::from_millis(250);
/// How long it stays after the mouse left it.
const STAY: Duration = Duration::from_millis(600);
/// How long it shows at first, so that people know it's there.
const FIRST: Duration = Duration::from_secs(4);
/// How often to look where the mouse is: Remote Desktop and Edge don't tell.
const LOOK: Duration = Duration::from_millis(100);

/// The bar at the top edge.
#[derive(Default)]
pub(super) struct Edge {
    shown: bool,
    /// Full screen has begun and the bar was shown for the first time.
    began: bool,
    /// Since when the mouse is at the edge.
    resting: Option<Instant>,
    /// It goes after this.
    until: Option<Instant>,
}

impl Edge {
    /// `mouse`: how far it is from the top, in points; None if it is over
    /// something else. `height`: how far the bar reaches. `hold`: it has to stay.
    fn update(&mut self, now: Instant, mouse: Option<f32>, pressed: bool, height: f32, hold: bool) -> bool {
        if !std::mem::replace(&mut self.began, true) {
            (self.shown, self.until) = (true, Some(now + FIRST));
        }
        if self.shown {
            let over = mouse.is_some_and(|y| y <= height);
            if hold || over {
                self.until = Some(self.until.unwrap_or(now).max(now + STAY));
            }
            self.shown = self.until.is_some_and(|t| now < t);
            self.resting = None;
        } else if hold {
            (self.shown, self.until) = (true, Some(now + STAY));
        } else if mouse.is_some_and(|y| y < 2.0) && !pressed {
            let since = *self.resting.get_or_insert(now);
            if now >= since + REST {
                (self.shown, self.until) = (true, Some(now + STAY));
            }
        } else {
            self.resting = None;
        }
        self.shown
    }

    #[cfg(all(test, windows))]
    pub(super) fn shown(&self) -> bool {
        self.shown
    }

    /// Full screen has ended.
    pub(super) fn end(&mut self) {
        *self = Self::default();
    }

    /// In full screen, with every picture. `height`: how far the bar reaches.
    pub(super) fn full(&mut self, ctx: &egui::Context, window: isize, height: f32, hold: bool) -> Full {
        let (mouse, pressed) = mouse(ctx, window);
        // The mouse is on a menu or a window of the app.
        let above = ctx.input(|i| i.pointer.latest_pos()).and_then(|p| ctx.layer_id_at(p)).is_some_and(|l| l.order != egui::Order::Background);
        let bar = self.update(Instant::now(), mouse, pressed, height, hold || above || ctx.memory(|m| m.any_popup_open()));
        ctx.request_repaint_after(LOOK);
        Full { size: ctx.screen_rect().size(), bar }
    }
}

#[cfg(test)]
thread_local! {
    /// Stands in for the mouse of the person at this computer.
    pub(super) static MOUSE: std::cell::Cell<Option<Option<f32>>> = const { std::cell::Cell::new(None) };
}

/// How far the mouse is from the window's top, and whether a button is down.
fn mouse(ctx: &egui::Context, window: isize) -> (Option<f32>, bool) {
    #[cfg(test)]
    if let Some(y) = MOUSE.get() {
        return (y, false);
    }
    #[cfg(windows)]
    if window != 0 {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, GetCursorPos, WindowFromPoint, GA_ROOT};
        // SAFETY: plain questions about the mouse and our own window.
        unsafe {
            let mut p = POINT { x: 0, y: 0 };
            let here = GetCursorPos(&mut p) != 0 && GetAncestor(WindowFromPoint(p), GA_ROOT) == window && ScreenToClient(window, &mut p) != 0;
            let pressed = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].iter().any(|b| GetAsyncKeyState(*b as i32) < 0);
            return (here.then(|| p.y as f32 / ctx.pixels_per_point()), pressed);
        }
    }
    let _ = window;
    ctx.input(|i| (i.pointer.latest_pos().map(|p: Pos2| p.y), i.pointer.any_down()))
}

/// A maximized window that comes back from full screen keeps the size of the
/// whole screen, taskbar included (winit 0.30): gives it its own again. Call it
/// with every picture that isn't full screen.
#[cfg(windows)]
pub(super) fn refit(window: isize) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsZoomed, SetWindowPos, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SWP_NOACTIVATE, SWP_NOZORDER};
    // SAFETY: questions into plain structs, and moving our own window.
    unsafe {
        if window == 0 || IsZoomed(window) == 0 {
            return;
        }
        let (mut r, mut i): (_, MONITORINFO) = (std::mem::zeroed(), std::mem::zeroed());
        i.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetWindowRect(window, &mut r) == 0 || GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut i) == 0 {
            return;
        }
        let (all, work) = (i.rcMonitor, i.rcWork);
        if (r.left, r.top, r.right, r.bottom) == (all.left, all.top, all.right, all.bottom) {
            // Windows puts the frame of a maximized window just outside.
            let dpi = GetDpiForWindow(window);
            let f = GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
            SetWindowPos(window, 0, work.left - f, work.top - f, work.right - work.left + 2 * f, work.bottom - work.top + 2 * f, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

impl App {
    /// Full screen for the session in front; None if it isn't, or if the bar
    /// always stays.
    pub(super) fn full(&mut self, ctx: &egui::Context) -> Option<Full> {
        if !self.focus_mode {
            self.edge.end();
            return None;
        }
        if crate::theme::mac_skin() {
            return None;
        }
        // Nothing to show below it, or something to read or answer.
        let running = self.active_tab.and_then(|i| self.tabs.get(i)).is_some_and(|t| matches!(t.inner.status(), TabStatus::Connected | TabStatus::Reconnecting(_)));
        let hold = !running || self.asking() || (self.status.1 && !self.status.0.is_empty());
        Some(self.edge.full(ctx, self.parent_hwnd, BAR, hold))
    }

    /// The app's own keys, pressed anywhere in its windows.
    #[cfg(windows)]
    pub(super) fn app_keys(&mut self, ctx: &egui::Context) {
        use crate::winkeys::{take, AppKey};
        for k in take(self.parent_hwnd) {
            let ready = self.active_tab.is_some() && self.gate.is_unlocked() && !self.asking();
            match k {
                AppKey::FullScreen if self.focus_mode || ready => self.set_focus_mode(!self.focus_mode),
                AppKey::Full(on) if on != self.focus_mode && (!on || ready) => self.set_focus_mode(on),
                AppKey::Home if ready => self.go_home(ctx),
                AppKey::Fill => {
                    if let Some(i) = self.active_tab {
                        self.toggle_fill(i);
                    }
                }
                _ => {}
            }
        }
        self.own_window_keys(ctx);
    }
}

/// How far the bar and the session's own buttons reach, with some room.
const BAR: f32 = 84.0;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_comes_and_goes() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut e = Edge::default();
        let mut see = |ms, mouse, pressed, hold| e.update(at(ms), mouse, pressed, BAR, hold);
        let middle = Some(500.0);
        assert!(see(0, middle, false, false) && see(3900, middle, false, false), "at first, to be noticed");
        assert!(!see(4100, middle, false, false), "then the session has it all");
        // Passing by, or dragging something up there.
        assert!(!see(4200, Some(0.0), false, false) && !see(4300, middle, false, false));
        assert!(!see(4400, Some(0.0), false, false) && !see(4600, Some(0.0), true, false) && !see(4700, Some(0.0), false, false));
        assert!(see(4960, Some(0.0), false, false), "resting there");
        assert!(see(9000, Some(60.0), false, false), "as long as the mouse is on it");
        assert!(see(9500, middle, false, false) && !see(9700, middle, false, false));
        // A question, or a connection that ended.
        assert!(see(9800, middle, false, true) && see(20000, None, false, true) && !see(20700, None, false, false));
        e.end();
        assert!(e.update(at(30000), middle, false, BAR, false), "the next time as well");
    }
}
