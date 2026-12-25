//! Shared interface for sessions that live in a tab inside the main window.
//! RDP (embedded Microsoft Remote Desktop ActiveX control), VNC (in-app
//! renderer) and SSH (built-in terminal) all implement `TabSession`.

#[derive(Clone, Debug, PartialEq)]
pub enum TabStatus {
    Connecting,
    Connected,
    /// Link dropped; trying again. The string says why / which attempt.
    Reconnecting(String),
    /// Finished. `Some(reason)` if it ended with an error.
    Closed(Option<String>),
}

/// What the container hands each tab every frame.
pub struct TabHost {
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    /// The main eframe window's Win32 HWND, or its NSView on a Mac (for native
    /// child windows), 0 if unknown.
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
    fn status(&self) -> TabStatus;
    /// Ends the connection. The tab may still be shown afterwards with Closed status.
    fn disconnect(&mut self);
    /// A word about the connection to show beside its state, e.g. "Live video".
    fn note(&self) -> Option<&'static str> {
        None
    }
    /// Recent log lines for the log window.
    fn log(&self) -> Vec<String> {
        Vec::new()
    }
}
