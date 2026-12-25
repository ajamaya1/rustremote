//! Sessions in windows of their own.
//!
//! The session itself moves between the main window and its own, so nothing is
//! disconnected. Its `OpenTab` stays where it is and holds an `InWindow` that
//! passes everything on. Each window is an egui viewport that redraws by
//! itself: a busy or slow session doesn't make the others wait. All windows
//! are drawn on the main thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Pos2, Vec2, ViewportBuilder, ViewportCommand, ViewportId, ViewportInfo};

use super::{address, App, OpenTab, SHORT};
use crate::store::{Protocol, Session};
use crate::tabs::{no_more_turns, take_turn, TabHost, TabSession, TabStatus, BEAT, NOT_CONNECTED};
use crate::theme::{self, Button, Icon, Kind, NAME};
use rustremote::fill::{Fill, Target};

/// A window not drawn for this long is minimised or fully covered.
const UNSEEN: Duration = Duration::from_millis(1500);
/// Frames in which a new window is put where it was before.
const PLACING: u8 = 10;

/// Windows 365 and Windows' own RDP draw into child windows of the main one.
pub(super) fn can_move(s: &Session) -> bool {
    match s.protocol {
        Protocol::CloudPc => false,
        Protocol::Rdp => !cfg!(windows),
        Protocol::Vnc | Protocol::Ssh => true,
    }
}

/// What the user asked for in a session's window; done by the main one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ask {
    End,
    BackToTab,
    Reconnect,
    ReconnectAs,
    /// The box to pick a login opens in the main window.
    Fill,
    MainWindow,
}

/// Where a window is, to put it there again.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Place {
    /// Top left corner in physical pixels: points differ from screen to screen.
    px: Pos2,
    size: Vec2,
    pixels_per_point: f32,
    maximized: bool,
}

struct Own {
    id: ViewportId,
    /// None only for a moment, while the session moves.
    inner: Option<Box<dyn TabSession>>,
    name: String,
    /// Where it goes to, to show beside its state.
    address: String,
    /// The saved session it belongs to.
    session: String,
    /// Fixed when the window is made: a change would move the window.
    builder: ViewportBuilder,
    ask: Option<Ask>,
    place: Option<Place>,
    placing: u8,
    drawn: Instant,
    /// The look its title bar was last told about.
    look: Option<egui::ThemePreference>,
    /// The bar at the top edge in full screen.
    edge: super::full_screen::Edge,
    #[cfg(windows)]
    hwnd: isize,
}

#[derive(Default)]
struct Windows {
    open: Vec<(ViewportId, Weak<RefCell<Own>>)>,
    /// Size and place by session, for as long as the app runs.
    places: HashMap<String, Place>,
    made: u64,
    /// Last input in any of them.
    used: Option<Instant>,
    /// The one that has the keyboard.
    #[cfg(any(target_os = "macos", test))]
    keyboard: Option<ViewportId>,
    icon: Option<Arc<egui::IconData>>,
}

thread_local! {
    static WINDOWS: RefCell<Windows> = RefCell::default();
}

fn find(id: ViewportId) -> Option<Rc<RefCell<Own>>> {
    WINDOWS.with_borrow(|w| w.open.iter().find(|(i, _)| *i == id).and_then(|(_, o)| o.upgrade()))
}

/// Input in a session's window since the last call, and how long ago.
pub(super) fn last_used() -> Option<Duration> {
    WINDOWS.with_borrow_mut(|w| w.used.take()).map(|t| t.elapsed())
}

fn can_fill() -> bool {
    !rustremote::policy::get().no_password_managers
}

/// The session's window that has the keyboard, for the Mac's menu bar.
#[cfg(any(target_os = "macos", test))]
pub(super) fn with_keyboard() -> Option<ViewportId> {
    let id = WINDOWS.with_borrow(|w| w.keyboard)?;
    find(id).map(|_| id)
}

/// Stands in for a session that is in its own window.
struct InWindow(ViewportId, Rc<RefCell<Own>>);

impl InWindow {
    fn with<R>(&self, f: impl FnOnce(&dyn TabSession) -> R) -> Option<R> {
        self.1.borrow().inner.as_deref().map(f)
    }
}

impl TabSession for InWindow {
    fn ui(&mut self, ui: &mut egui::Ui, _: &TabHost) {
        ui.add_space(ui.available_height() * 0.4);
        theme::centred(ui, "This session is in its own window.");
    }
    /// Its window draws it, unless that is minimised.
    fn hidden(&mut self) {
        let mut own = self.1.borrow_mut();
        if own.drawn.elapsed() > UNSEEN {
            if let Some(t) = &mut own.inner {
                t.hidden();
            }
        }
    }
    fn window(&self) -> Option<ViewportId> {
        Some(self.0)
    }
    fn status(&self) -> TabStatus {
        self.with(|t| t.status()).unwrap_or(TabStatus::Closed(None))
    }
    fn disconnect(&mut self) {
        if let Some(t) = &mut self.1.borrow_mut().inner {
            t.disconnect();
        }
    }
    fn fill_target(&mut self) -> Result<Target, String> {
        self.1.borrow_mut().inner.as_mut().map_or(Err(NOT_CONNECTED.into()), |t| t.fill_target())
    }
    fn type_login(&mut self, fill: Fill, link: u64) -> Result<(), String> {
        self.1.borrow_mut().inner.as_mut().map_or(Err(NOT_CONNECTED.into()), |t| t.type_login(fill, link))
    }
    fn note(&self) -> Option<&'static str> {
        self.with(|t| t.note()).flatten()
    }
    fn log(&self) -> Vec<String> {
        self.with(|t| t.log()).unwrap_or_default()
    }
}

/// A new connection of a session shows up where the old one was.
pub(super) fn keep(old: Option<&OpenTab>, s: &Session, mut inner: Box<dyn TabSession>) -> Box<dyn TabSession> {
    let Some(own) = old.filter(|_| can_move(s)).and_then(|t| t.inner.window()).and_then(find) else { return inner };
    let id = own.borrow().id;
    inner.moved(id);
    {
        let mut o = own.borrow_mut();
        o.inner = Some(inner);
        o.name.clone_from(&s.name);
        o.address = address(s);
    }
    Box::new(InWindow(id, own))
}

/// The menu of a tab: true if the session should change places.
pub(super) fn menu(ui: &mut egui::Ui, t: &OpenTab) -> bool {
    if t.inner.window().is_some() {
        return theme::menu_item(ui, "Back to a tab");
    }
    let can = can_move(&t.session);
    let picked = ui.add_enabled_ui(can, |ui| theme::menu_item(ui, "Move to its own window")).inner;
    if !can {
        theme::small(ui, if cfg!(windows) { "On Windows, RDP and Windows 365 sessions stay in tabs." } else { "Windows 365 sessions stay in tabs." });
    }
    picked
}

/// This thread's window with this content area (in pixels) and title; 0 if none.
#[cfg(windows)]
fn window_at(at: Pos2, size: Vec2, title: &str) -> isize {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetClientRect, GetWindowTextW};
    // SAFETY: only called below, with a Vec that outlives the call.
    unsafe extern "system" fn add(w: HWND, all: LPARAM) -> BOOL {
        (*(all as *mut Vec<HWND>)).push(w);
        1
    }
    let mut all: Vec<HWND> = Vec::new();
    // SAFETY: see `add`; the rest are queries into plain structs and a buffer
    // whose length is passed along.
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(add), std::ptr::addr_of_mut!(all) as LPARAM);
        all.into_iter()
            .find(|&w| {
                let (mut r, mut p): (RECT, POINT) = std::mem::zeroed();
                let mut text = [0u16; 512];
                let n = GetWindowTextW(w, text.as_mut_ptr(), text.len() as i32).max(0) as usize;
                GetClientRect(w, &mut r) != 0
                    && ClientToScreen(w, &mut p) != 0
                    && (Pos2::new(p.x as f32, p.y as f32) - at).length() < 2.0
                    && (Vec2::new(r.right as f32, r.bottom as f32) - size).length() < 2.0
                    && title.encode_utf16().take(text.len() - 1).eq(text[..n].iter().copied())
            })
            .unwrap_or(0)
    }
}

/// Is any part of a window's title bar on a screen?
#[cfg(windows)]
fn on_a_screen(p: &Place) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL};
    let (x, y, w) = (p.px.x as i32, p.px.y as i32, (p.size.x * p.pixels_per_point) as i32);
    let bar = RECT { left: x + 40, top: y + 10, right: x + (w - 40).max(41), bottom: y + 30 };
    // SAFETY: reads a plain struct.
    unsafe { MonitorFromRect(&bar, MONITOR_DEFAULTTONULL) != 0 }
}
#[cfg(not(windows))]
fn on_a_screen(_: &Place) -> bool {
    true // macOS brings windows back onto a screen by itself
}

impl Drop for Own {
    fn drop(&mut self) {
        no_more_turns(self.id);
        #[cfg(windows)]
        crate::winkeys::forget(self.hwnd);
    }
}

impl Own {
    fn title(&self, locked: bool) -> String {
        if locked { format!("Locked - {NAME}") } else { format!("{} - {NAME}", self.name) }
    }

    /// At most 250 redraws a second, like the main window.
    fn pace(&mut self) {
        #[cfg(windows)]
        std::thread::sleep(Duration::from_millis(4).saturating_sub(self.drawn.elapsed()));
        self.drawn = Instant::now();
    }

    /// Remembers where the window is, or puts a new one where it was before.
    fn follow(&mut self, ctx: &egui::Context, i: &ViewportInfo) {
        let ppp = ctx.pixels_per_point();
        let (Some(outer), Some(inner)) = (i.outer_rect, i.inner_rect) else { return };
        if i.fullscreen == Some(true) || i.minimized == Some(true) {
            return;
        }
        let px = (outer.min.to_vec2() * ppp).to_pos2();
        let maximized = cfg!(windows) && i.maximized == Some(true);
        if let Some(want) = self.place.filter(|p| self.placing > 0 && !p.maximized && cfg!(windows)) {
            // The first try goes by the scale of the main screen, not of the
            // one the window belongs on.
            self.placing -= 1;
            if (want.px - px).length() > 2.0 {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition((want.px.to_vec2() / ppp).to_pos2()));
                ctx.request_repaint();
                return;
            }
            if (want.size - inner.size()).length() > 2.0 {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(want.size));
                ctx.request_repaint();
                return;
            }
        }
        self.placing = 0;
        let place = match self.place {
            // Keep the size it has when it isn't maximised.
            Some(p) if maximized => Place { maximized, ..p },
            _ => Place { px, size: inner.size(), pixels_per_point: ppp, maximized },
        };
        if self.place != Some(place) {
            self.place = Some(place);
            WINDOWS.with_borrow_mut(|w| w.places.insert(self.session.clone(), place));
        }
    }

    /// Its Win32 handle, for the pointer shape. egui doesn't tell.
    #[cfg(windows)]
    fn handle(&mut self, ctx: &egui::Context, i: &ViewportInfo) -> isize {
        let ppp = ctx.pixels_per_point();
        if let (0, Some(inner), Some(title)) = (self.hwnd, i.inner_rect, &i.title) {
            self.hwnd = window_at((inner.min.to_vec2() * ppp).to_pos2(), inner.size() * ppp, title);
            crate::winkeys::watch(self.hwnd, ctx);
        }
        self.hwnd
    }
    #[cfg(not(windows))]
    fn handle(&mut self, _: &egui::Context, _: &ViewportInfo) -> isize {
        0
    }

    /// The line above the session, like the one in the main window.
    fn bar(&mut self, ui: &mut egui::Ui, status: &TabStatus, note: Option<&str>, full: bool) {
        let text = App::status_text(status);
        let ended = matches!(status, TabStatus::Closed(_));
        ui.set_height(32.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if ui.add(Button::new(Kind::Quiet, "Back to a tab").icon(Icon::Back)).on_hover_text("Show this session in the main window again").clicked() {
                self.ask = Some(Ask::BackToTab);
            }
            // A session that ended needs the room for other buttons.
            let name = if full { "Exit full screen" } else { "Full screen" };
            if (full || !ended) && ui.add(Button::new(Kind::Quiet, name).icon(if full { Icon::Window } else { Icon::Full })).clicked() {
                ui.ctx().send_viewport_cmd(ViewportCommand::Fullscreen(!full));
            }
            if *status == TabStatus::Connected && can_fill() && super::logins::fill_button(ui) {
                self.ask = Some(Ask::Fill);
            }
            if ended {
                if theme::button(ui, Kind::Quiet, "Reconnect as…").on_hover_text("Type the user name and password again").clicked() {
                    self.ask = Some(Ask::ReconnectAs);
                }
                if ui.add(Button::new(Kind::Quiet, "Reconnect").icon(Icon::Sync)).clicked() {
                    self.ask = Some(Ask::Reconnect);
                }
            }
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                theme::dot_label(ui, App::light(status));
                // A long reason has its own line below.
                let words = if text.chars().count() > SHORT { text.split(':').next().unwrap_or_default() } else { &text };
                let long = |s: &str| ui.fonts(|f| f.layout_no_wrap(s.into(), egui::FontId::proportional(14.0), theme::AS_IS).size().x) + 8.0;
                let fits = long(words) + long(&self.address) + note.map_or(0.0, |n| long(n) + 16.0) <= ui.available_width();
                theme::announce(&ui.add(egui::Label::new(words).truncate()).on_hover_text(&text));
                if fits {
                    theme::quiet(ui, &self.address);
                    if let Some(n) = note {
                        theme::chip(ui, n);
                    }
                }
            });
        });
    }

    fn locked(&mut self, ui: &mut egui::Ui) {
        ui.add_space(((ui.available_height() - 190.0) * 0.42).max(16.0));
        theme::column(ui, theme::GATE, 24.0, |ui| {
            theme::big_logo(ui);
            theme::centred_title(ui, &format!("{NAME} is locked"));
            ui.add_space(16.0);
            if ui.add(theme::wide_button(ui, "Unlock in the main window")).clicked() {
                self.ask = Some(Ask::MainWindow);
            }
        });
    }
}

/// Notes which window has the keyboard, and tells the menu bar soon.
#[cfg(any(target_os = "macos", test))]
fn keyboard_at(ctx: &egui::Context, id: ViewportId, here: bool) {
    let changed = WINDOWS.with_borrow_mut(|w| {
        let now = if here { Some(id) } else { w.keyboard.filter(|k| *k != id) };
        std::mem::replace(&mut w.keyboard, now) != now
    });
    if changed {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
}

/// Draws one session's window.
pub(super) fn draw(ctx: &egui::Context, id: ViewportId) {
    let Some(own) = find(id) else { return }; // it is about to close
    let Ok(mut own) = own.try_borrow_mut() else { return };
    let own = &mut *own;
    own.pace();
    let (used, info) = ctx.input(|i| (!i.events.is_empty() || i.pointer.any_down(), i.viewport().clone()));
    if used {
        WINDOWS.with_borrow_mut(|w| w.used = Some(Instant::now()));
    }
    #[cfg(any(target_os = "macos", test))]
    keyboard_at(ctx, id, info.focused == Some(true));
    take_turn(id, info.minimized == Some(true));
    own.follow(ctx, &info);
    theme::title_bar(ctx, &mut own.look);
    let t = theme::of(ctx);
    let Some(mut inner) = own.inner.take() else { return };
    let (window, unlocked) = (own.handle(ctx, &info), crate::vault::is_unlocked());
    #[cfg(windows)]
    {
        crate::wincover::set(window, !unlocked, t.locked);
        if info.fullscreen == Some(false) {
            super::full_screen::refit(window);
        }
    }
    if unlocked {
        if can_fill() && super::logins::shortcut(ctx) {
            own.ask = Some(Ask::Fill);
        }
        let full = if info.fullscreen != Some(true) {
            own.edge.end();
            None
        } else if theme::mac_skin() {
            None // the bar stays
        } else {
            let running = matches!(inner.status(), TabStatus::Connected | TabStatus::Reconnecting(_));
            Some(own.edge.full(ctx, window, 78.0, !running))
        };
        let host = TabHost { parent_hwnd: window, pixels_per_point: ctx.pixels_per_point(), full };
        egui::CentralPanel::default().frame(egui::Frame::new().fill(t.page)).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if !host.tools() {
                return inner.ui(ui, &host);
            }
            let (status, note) = (inner.status(), inner.note());
            let edge = egui::Margin { left: 16, right: 8, top: 4, bottom: 4 };
            egui::Frame::new().inner_margin(edge).show(ui, |ui| own.bar(ui, &status, note, info.fullscreen == Some(true)));
            let text = App::status_text(&status);
            if text.chars().count() > SHORT {
                egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 16, top: 0, bottom: 8 }).show(ui, |ui| {
                    theme::wrap(ui);
                    theme::quiet(ui, text);
                });
            }
            let r = ui.available_rect_before_wrap();
            ui.painter().line_segment([r.left_top(), r.right_top()], egui::Stroke::new(1.0_f32, t.line));
            inner.ui(ui, &host);
        });
    } else {
        // No picture, and no key or click reaches the computer.
        inner.hidden();
        egui::CentralPanel::default().frame(egui::Frame::new().fill(t.locked)).show(ctx, |ui| own.locked(ui));
    }
    own.inner = Some(inner);
    if info.close_requested() {
        own.ask = Some(Ask::End);
    }
    if own.ask.is_some() {
        ctx.request_repaint_of(ViewportId::ROOT);
    }
    // Locking must show soon, also when nothing else happens.
    ctx.request_repaint_after(BEAT);
}

impl App {
    /// Every frame, also when locked: keeps the sessions' windows open and
    /// does what was asked for in them.
    pub(super) fn own_windows(&mut self, ctx: &egui::Context) {
        if WINDOWS.with_borrow(|w| w.open.is_empty()) {
            no_more_turns(ViewportId::ROOT);
            return;
        }
        take_turn(ViewportId::ROOT, ctx.input(|i| i.viewport().minimized == Some(true)));
        for id in self.tabs.iter().filter_map(|t| t.inner.window()).collect::<Vec<_>>() {
            let ask = find(id).and_then(|o| o.borrow_mut().ask.take());
            let Some(i) = self.tabs.iter().position(|t| t.inner.window() == Some(id)) else { continue };
            match ask {
                None => {}
                Some(Ask::End) => self.close_tab(i),
                Some(Ask::MainWindow) => self.raise_main(),
                // The rest needs what is in the vault.
                Some(_) if !self.gate.is_unlocked() => {}
                Some(Ask::BackToTab) => self.back_to_tab(i),
                Some(Ask::Fill) => {
                    self.raise_main();
                    self.toggle_fill(i);
                }
                Some(a) => {
                    if a == Ask::ReconnectAs {
                        self.reconnect_tab(i, true);
                    } else {
                        self.again(i);
                    }
                    if self.prompt.is_some() {
                        self.raise_main(); // that is where it asks
                    }
                }
            }
        }
        let locked = !crate::vault::is_unlocked();
        for id in self.tabs.iter().filter_map(|t| t.inner.window()) {
            let Some(own) = find(id) else { continue };
            let builder = own.borrow().builder.clone().with_title(own.borrow().title(locked));
            ctx.show_viewport_deferred(id, builder, move |ctx, _| draw(ctx, id));
        }
        WINDOWS.with_borrow_mut(|w| w.open.retain(|(_, o)| o.strong_count() > 0));
        self.leave_windows();
        // Also when minimised: it is this one that locks the vault when nobody
        // is there.
        ctx.request_repaint_after(BEAT);
    }

    /// The main window never shows a tab that is in a window of its own.
    fn leave_windows(&mut self) {
        let Some(a) = self.active_tab else { return };
        if self.tabs.get(a).is_none_or(|t| t.inner.window().is_none()) {
            return;
        }
        let near = (0..self.tabs.len()).filter(|&i| self.tabs[i].inner.window().is_none()).min_by_key(|i| i.abs_diff(a));
        self.active_tab = near;
        if near.is_none() && self.focus_mode {
            self.set_focus_mode(false);
        }
    }

    /// Brings a session to the front, wherever it is.
    pub(super) fn front(&mut self, i: usize) {
        match self.tabs.get(i).and_then(|t| t.inner.window()) {
            Some(id) => self.raise(id),
            None => self.active_tab = Some(i),
        }
    }

    /// The app's own keys, pressed in a session's window.
    #[cfg(windows)]
    pub(super) fn own_window_keys(&mut self, ctx: &egui::Context) {
        use crate::winkeys::{take, AppKey};
        for id in self.tabs.iter().filter_map(|t| t.inner.window()).collect::<Vec<_>>() {
            let Some(window) = find(id).map(|o| o.borrow().hwnd) else { continue };
            for k in take(window) {
                let full = ctx.input_for(id, |i| i.viewport().fullscreen) == Some(true);
                match k {
                    AppKey::FullScreen if full || self.gate.is_unlocked() => ctx.send_viewport_cmd_to(id, ViewportCommand::Fullscreen(!full)),
                    AppKey::Home => self.raise_main(),
                    AppKey::Fill if self.gate.is_unlocked() => {
                        self.raise_main();
                        if let Some(i) = self.tabs.iter().position(|t| t.inner.window() == Some(id)) {
                            self.toggle_fill(i);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn raise(&self, id: ViewportId) {
        self.ctx.send_viewport_cmd_to(id, ViewportCommand::Minimized(false));
        self.ctx.send_viewport_cmd_to(id, ViewportCommand::Focus);
    }

    pub(super) fn raise_main(&self) {
        // Closed, not minimised: egui can't bring it back.
        #[cfg(target_os = "macos")]
        rustremote::mac_menu::show_window();
        self.raise(ViewportId::ROOT);
    }

    /// "Move to its own window" or "Back to a tab".
    pub(super) fn change_place(&mut self, i: usize) {
        match self.tabs.get(i).map(|t| t.inner.window()) {
            Some(Some(_)) => self.back_to_tab(i),
            Some(None) => self.move_out(i),
            None => {}
        }
    }

    fn move_out(&mut self, i: usize) {
        let Some(t) = self.tabs.get_mut(i).filter(|t| can_move(&t.session)) else { return };
        t.inner.hidden(); // lets go of keys and mouse buttons
        let own = WINDOWS.with_borrow_mut(|w| {
            w.made += 1;
            let id = ViewportId::from_hash_of(("session-window", w.made));
            let place = w.places.get(&t.session.id).copied().filter(on_a_screen);
            let mut builder = ViewportBuilder::default().with_min_inner_size([420.0, 260.0]).with_inner_size(place.map_or(Vec2::new(1024.0, 700.0), |p| p.size));
            if let Some(p) = place {
                builder = builder.with_position((p.px.to_vec2() / p.pixels_per_point).to_pos2());
                if p.maximized {
                    builder = builder.with_maximized(true);
                }
            }
            if cfg!(windows) {
                let icon = w.icon.get_or_insert_with(|| Arc::new(eframe::icon_data::from_png_bytes(include_bytes!("../../../../assets/icon-256.png")).unwrap_or_default()));
                builder = builder.with_icon(icon.clone());
            }
            let own = Rc::new(RefCell::new(Own {
                id,
                inner: None,
                name: t.session.name.clone(),
                address: address(&t.session),
                session: t.session.id.clone(),
                builder,
                ask: None,
                place,
                placing: PLACING,
                drawn: Instant::now(),
                look: None,
                edge: Default::default(),
                #[cfg(windows)]
                hwnd: 0,
            }));
            w.open.push((id, Rc::downgrade(&own)));
            own
        });
        let id = own.borrow().id;
        let mut inner = std::mem::replace(&mut t.inner, Box::new(InWindow(id, own.clone())));
        inner.moved(id);
        own.borrow_mut().inner = Some(inner);
        self.leave_windows();
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }

    fn back_to_tab(&mut self, i: usize) {
        let Some(own) = self.tabs.get(i).and_then(|t| t.inner.window()).and_then(find) else { return };
        let Some(mut inner) = own.borrow_mut().inner.take() else { return };
        inner.hidden();
        inner.moved(ViewportId::ROOT);
        self.tabs[i].inner = inner;
        self.autosave();
        self.active_tab = Some(i);
        self.raise_main();
        self.ctx.request_repaint_of(ViewportId::ROOT);
    }
}

#[cfg(test)]
#[path = "own_windows_tests.rs"]
mod tests;
