//! Shared interface for sessions that live in a tab inside the main window.
//! RDP (embedded Microsoft Remote Desktop ActiveX control), VNC (in-app
//! renderer) and SSH (built-in terminal) all implement `TabSession`.

use std::sync::{Arc, Mutex};

use eframe::egui::{Context, ViewportId};

#[derive(Clone, Debug, PartialEq)]
pub enum TabStatus {
    Connecting,
    Connected,
    /// Link dropped; trying again. The string says why / which attempt.
    Reconnecting(String),
    /// Finished. `Some(reason)` if it ended with an error.
    Closed(Option<String>),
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
        let id = *self.window.lock().unwrap_or_else(|e| e.into_inner());
        self.ctx.request_repaint_of(id);
    }
    pub fn move_to(&self, window: ViewportId) {
        *self.window.lock().unwrap_or_else(|e| e.into_inner()) = window;
        self.ctx.request_repaint_of(window);
    }
}

/// What the container hands each tab every frame.
pub struct TabHost {
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    /// Win32 HWND of the window the tab is drawn in, or the main window's NSView
    /// on a Mac (for native child windows), 0 if unknown.
    pub parent_hwnd: isize,
    /// Physical pixels per egui point (for positioning native child windows).
    pub pixels_per_point: f32,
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
    /// Recent log lines for the log window.
    fn log(&self) -> Vec<String> {
        Vec::new()
    }
}
