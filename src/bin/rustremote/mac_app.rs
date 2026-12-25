//! How the app answers the Mac's menu bar (`rustremote::mac_menu`), and what
//! closing the window means there: the app and its sessions stay, as in every
//! Mac app, and a click on the Dock icon brings the window back.

use std::cell::Cell;

use eframe::egui::{self, Event, Key, Modifiers, ThemePreference, ViewportCommand, ViewportId};
use objc2::MainThreadMarker;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use rustremote::mac_menu::{self, Command, Edit, State};

use super::{own_windows, Action, App, Selection, TabStatus};

thread_local! {
    /// The next close ends the app: an update starts the new version.
    static CLOSING_QUITS: Cell<bool> = const { Cell::new(false) };
    static WAS_FULL: Cell<bool> = const { Cell::new(false) };
    /// The theme the title bar was last told about.
    static THEME: Cell<Option<ThemePreference>> = const { Cell::new(None) };
}

fn place_file() -> std::path::PathBuf {
    crate::store::data_dir().join("window.txt")
}

/// Menu bar, Dock icon and the window's old place. Once, before the first frame.
pub fn start(cc: &eframe::CreationContext<'_>) {
    let (Some(mtm), Ok(RawWindowHandle::AppKit(h))) = (MainThreadMarker::new(), cc.window_handle().map(|h| h.as_raw())) else { return };
    // SAFETY: the window's own view, on the main thread; it lives as long as `cc`.
    let view = unsafe { h.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
    let ctx = cc.egui_ctx.clone();
    mac_menu::install(mtm, view, move || ctx.request_repaint());
    if let Some(place) = std::fs::read_to_string(place_file()).ok().filter(|p| p.len() < 200) {
        mac_menu::set_window_place(place.trim());
    }
}

pub fn remember_window() {
    if let Some(p) = mac_menu::window_place() {
        let _ = std::fs::write(place_file(), p);
    }
}

pub fn closing_quits() {
    CLOSING_QUITS.set(true);
}

/// Edit menu clicks, as the key presses they stand for. They go where the
/// keyboard goes: into a text box, or to the connected computer.
pub fn edit_menu(ctx: &egui::Context, raw: &mut egui::RawInput) {
    if !mac_menu::edits_waiting() {
        return;
    }
    let here = raw.viewport_id;
    match edits_go_to(here, raw.viewport().focused, own_windows::with_keyboard()) {
        Some(id) if id == here => {}
        Some(id) => return ctx.request_repaint_of(id),
        None => return drop(mac_menu::take_edits()),
    }
    for e in mac_menu::take_edits() {
        let paste = || arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok();
        add_edit(raw, e, paste);
        // The next frame lets go of Cmd again.
        ctx.request_repaint_of(here);
    }
}

/// Which window gets the Edit menu clicks, asked when `here` is drawn. Only
/// ever one with the keyboard: a paste must not end up in another session.
fn edits_go_to(here: ViewportId, focused: Option<bool>, session: Option<ViewportId>) -> Option<ViewportId> {
    if focused == Some(false) { session.filter(|id| *id != here) } else { Some(here) }
}

fn add_edit(raw: &mut egui::RawInput, e: Edit, clipboard: impl Fn() -> Option<String>) {
    let cmd = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    let mut press = |key, modifiers| {
        raw.events.extend([true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }));
        raw.modifiers = modifiers;
    };
    match e {
        Edit::Undo => return press(Key::Z, cmd),
        Edit::Redo => return press(Key::Z, cmd | Modifiers::SHIFT),
        Edit::SelectAll => return press(Key::A, cmd),
        Edit::Cut => raw.events.push(Event::Cut),
        Edit::Copy => raw.events.push(Event::Copy),
        Edit::Paste => match clipboard().map(|t| t.replace("\r\n", "\n")).filter(|t| !t.is_empty()) {
            Some(t) => raw.events.push(Event::Paste(t)),
            None => return,
        },
    }
    raw.modifiers = cmd;
}

impl App {
    /// Every frame, also while locked or closed.
    pub(super) fn mac_frame(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !CLOSING_QUITS.get() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            remember_window();
            self.focus_mode = false; // the panels are there when it comes back
            if !mac_menu::hide_window() {
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            }
        }
        // Left with the green button or Mission Control: bring the panels back.
        let full = ctx.input(|i| i.viewport().fullscreen) == Some(true);
        if WAS_FULL.replace(full) && !full {
            self.focus_mode = false;
        }
        let mut told = THEME.get();
        crate::theme::title_bar(ctx, &mut told);
        THEME.set(told);
        for c in mac_menu::take_commands() {
            self.mac_command(ctx, c, full);
        }
        self.mac_menu_state(ctx);
    }

    /// A question is on screen that has to be answered first.
    fn mac_busy(&self) -> bool {
        self.prompt.is_some() || self.folder_dialog.is_some() || self.transfer.is_open()
    }

    pub(super) fn mac_menu_state(&self, ctx: &egui::Context) {
        let unlocked = self.gate.is_unlocked();
        let own = own_windows::with_keyboard();
        mac_menu::update(State {
            unlocked,
            session_in_front: unlocked && (own.is_some() || self.active_tab.is_some()),
            session_window: own.is_some(),
            busy: self.mac_busy(),
            can_export: !rustremote::policy::get().no_export,
            session_list: self.show_tree && !self.focus_mode,
            full_screen: ctx.input_for(own.unwrap_or(ViewportId::ROOT), |i| i.viewport().fullscreen) == Some(true),
            open_sessions: self.tabs.iter().filter(|t| !matches!(t.inner.status(), TabStatus::Closed(_))).count(),
        });
    }

    fn mac_command(&mut self, ctx: &egui::Context, c: Command, full: bool) {
        if let (Command::FullScreen, Some(id)) = (c, own_windows::with_keyboard()) {
            let full = ctx.input_for(id, |i| i.viewport().fullscreen) == Some(true);
            return ctx.send_viewport_cmd_to(id, ViewportCommand::Fullscreen(!full));
        }
        match c {
            Command::Help => return ctx.open_url(egui::OpenUrl::new_tab(format!("https://github.com/{}/wiki", crate::update::REPO))),
            Command::FullScreen if full && !self.focus_mode => return ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false)),
            Command::FullScreen if self.focus_mode || self.active_tab.is_some() && self.gate.is_unlocked() => return self.set_focus_mode(!self.focus_mode),
            Command::FullScreen => return ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true)),
            _ => {}
        }
        // The rest needs the open vault, and no question waiting for an answer.
        if !self.gate.is_unlocked() {
            return;
        }
        match c {
            Command::Lock => {
                self.autosave();
                crate::audit::log("vault.locked", "reason=menu");
                crate::vault_ui::save_and_lock(&mut crate::vault::guard());
                return ctx.request_repaint();
            }
            Command::SessionList => {
                self.show_tree = !self.show_tree || self.focus_mode;
                if self.focus_mode {
                    self.set_focus_mode(false);
                }
                return;
            }
            _ if self.mac_busy() => return,
            _ => {}
        }
        // These all happen on the Home screen.
        if self.focus_mode {
            self.set_focus_mode(false);
        }
        if c == Command::CheckUpdates {
            return self.updater.check(ctx);
        }
        self.autosave();
        self.active_tab = None;
        match c {
            Command::NewSession => self.apply(Action::NewSession(None)),
            Command::NewCredential => self.apply(Action::NewCredential),
            Command::Settings => self.apply(Action::Select(Selection::Settings)),
            Command::Import => self.transfer.ask_import(),
            Command::Export => self.transfer.ask_export(),
            Command::Find => {
                self.show_tree = true;
                ctx.memory_mut(|m| m.request_focus(egui::Id::new("session-search")));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(e: Edit, clip: Option<&str>) -> (Vec<Event>, Modifiers) {
        let mut raw = egui::RawInput::default();
        add_edit(&mut raw, e, || clip.map(String::from));
        (raw.events, raw.modifiers)
    }

    /// The same events the keyboard gives, so sessions and text boxes can't tell.
    #[test]
    fn edit_menu_is_like_the_keyboard() {
        let (ev, m) = events(Edit::Copy, None);
        assert!(matches!(ev[..], [Event::Copy]) && m.mac_cmd && m.command && !m.ctrl);
        let (ev, _) = events(Edit::Paste, Some("a\r\nb"));
        assert_eq!(ev, [Event::Paste("a\nb".into())]);
        let (ev, m) = events(Edit::Paste, None);
        assert!(ev.is_empty() && m.is_none(), "nothing to paste");
        let (ev, m) = events(Edit::Redo, None);
        assert!(ev.len() == 2 && m.shift && m.command);
        assert!(matches!(ev[0], Event::Key { key: Key::Z, pressed: true, modifiers, .. } if modifiers == m));
    }

    #[test]
    fn a_paste_only_goes_where_the_keyboard_is() {
        let (main, a, b) = (ViewportId::ROOT, ViewportId::from_hash_of("a"), ViewportId::from_hash_of("b"));
        assert_eq!(edits_go_to(main, Some(true), None), Some(main));
        assert_eq!(edits_go_to(main, Some(false), Some(a)), Some(a), "the session's window is asked next");
        assert_eq!(edits_go_to(b, Some(false), Some(a)), Some(a));
        assert_eq!(edits_go_to(a, Some(true), Some(a)), Some(a));
        // It has just lost the keyboard: to nobody, rather than to the wrong one.
        assert_eq!(edits_go_to(a, Some(false), Some(a)), None);
        assert_eq!(edits_go_to(main, Some(false), None), None);
    }

    /// Runs the edit menu against a real text box.
    #[test]
    fn edit_menu_works_in_text_boxes() {
        let ctx = egui::Context::default();
        let mut text = String::from("abc");
        let mut frame = |e: Option<Edit>| {
            let mut raw = egui::RawInput::default();
            if let Some(e) = e {
                add_edit(&mut raw, e, || Some("xyz".into()));
            }
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut text)).request_focus();
                });
            });
            let copied = out.platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            });
            (text.clone(), copied)
        };
        frame(None);
        frame(None);
        frame(Some(Edit::SelectAll));
        assert_eq!(frame(Some(Edit::Copy)), ("abc".into(), Some("abc".into())));
        assert_eq!(frame(Some(Edit::Cut)), (String::new(), Some("abc".into())));
        assert_eq!(frame(Some(Edit::Paste)).0, "xyz");
    }
}
