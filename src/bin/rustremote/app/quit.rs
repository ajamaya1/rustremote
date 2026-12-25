//! Quitting ends every open session, so the app asks first. On a Mac closing
//! the window doesn't quit, and the menu bar asks (`rustremote::mac_menu`).

use std::cell::Cell;

#[cfg(not(target_os = "macos"))]
use eframe::egui;

use super::App;
use crate::tabs::TabStatus;

thread_local! {
    static SURE: Cell<bool> = const { Cell::new(false) };
}

/// The next close ends the app without a question: the user said so already,
/// or an update they started brings the new version.
pub(super) fn for_sure() {
    SURE.set(true);
}

/// Nor when Windows shuts down or signs out.
pub(super) fn is_sure() -> bool {
    #[cfg(windows)]
    if crate::wintitle::shutting_down() {
        return true;
    }
    SURE.get()
}

impl App {
    /// Sessions that quitting would end, in tabs and in windows of their own.
    pub(super) fn open_sessions(&self) -> usize {
        self.tabs.iter().filter(|t| !matches!(t.inner.status(), TabStatus::Closed(_))).count()
    }

    /// Every frame, also when locked: was the main window closed?
    #[cfg(not(target_os = "macos"))]
    pub(super) fn quit_asked(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !is_sure() && self.open_sessions() > 0 {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.asks_to_quit = true;
            self.raise_main(); // it may be minimised
        }
    }

    /// The question, over everything else.
    #[cfg(not(target_os = "macos"))]
    pub(super) fn quit_question(&mut self, ctx: &egui::Context) {
        use crate::theme;
        if !std::mem::take(&mut self.asks_to_quit) {
            return;
        }
        let (quit, cancel) = match rustremote::quit_question(self.open_sessions()) {
            None => (true, false), // they ended by themselves
            Some((title, text)) => theme::dialog(ctx, &title, 340.0, |ui| {
                theme::wrap(ui);
                ui.label(text);
                ui.add_space(12.0);
                let (yes, no) = theme::answer_buttons(ui, "Quit", true);
                // Typing must not go on into the session behind it.
                if !yes.has_focus() && !no.has_focus() {
                    yes.request_focus();
                }
                (yes.clicked(), no.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)))
            }),
        };
        if quit {
            for_sure();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.asks_to_quit = !cancel;
        }
    }
}

#[cfg(all(test, not(target_os = "macos")))]
#[path = "quit_tests.rs"]
mod tests;
