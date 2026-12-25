//! What Windows 365 tabs have in common on Windows (Microsoft Edge WebView2,
//! cloudpc.rs) and on the Mac (Apple's WebKit, cloudpc_mac.rs): which pages
//! may open, what the bar shows, and what is kept or wiped.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use eframe::egui;
use rustremote::policy::Policies;

use crate::store::Session;
use crate::tabs::TabStatus;
use crate::theme::{self, Icon};

/// Microsoft's page with your Cloud PCs.
pub const HOME: &str = "https://windows.cloud.microsoft/";

/// Only encrypted pages may open in the tab.
pub fn allowed(url: &str) -> bool {
    url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) || url == "about:blank"
}

/// "https://login.microsoftonline.com/x?y" -> "login.microsoftonline.com".
pub fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.rsplit('@').next().unwrap_or("")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum NewWindow {
    Block,
    /// A Cloud PC wants its own browser tab: use this one.
    ThisTab,
    /// Small sign-in windows open as such: they talk to the page that opened them.
    Popup,
}

/// A page asks for a new window. `sized`: it also said how big.
pub fn new_window(url: &str, sized: bool) -> NewWindow {
    match (allowed(url), sized) {
        (false, _) => NewWindow::Block,
        (true, false) => NewWindow::ThisTab,
        (true, true) => NewWindow::Popup,
    }
}

// What the bar says when a page wanted something it can't have.
pub const NO_DOWNLOADS: &str = "A download was blocked: files can't be saved from this tab.";
pub const NO_UPLOADS: &str = "Files can't be sent from this tab.";
pub const NO_CAMERA: &str = "The microphone and camera can't be used in this tab.";
pub const NOT_ENCRYPTED: &str = "Blocked a page that isn't encrypted (https).";
pub const NOT_ENCRYPTED_WINDOW: &str = "Blocked a window that isn't encrypted (https).";

/// Something a page asks permission for. On a Mac, WebKit only asks about the
/// microphone and camera; the rest it refuses by itself.
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Wish {
    Camera,
    Location,
    Notifications,
    /// Saving one file after another.
    Downloads,
    /// The page then asks before it reads what was copied here.
    Clipboard,
    /// Playing sound by itself: a Cloud PC does.
    Sound,
    Other,
}

#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Answer {
    /// As in any browser.
    Usual,
    /// Blocked, and the bar says so if there is something to say.
    No(Option<&'static str>),
}

/// `tab`: the Cloud PC itself, not a small sign-in window. It may do what it
/// may in a browser: calls, and files in and out. Edge asks the user first.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn answer(w: Wish, tab: bool) -> Answer {
    match w {
        Wish::Camera | Wish::Downloads if tab => Answer::Usual,
        Wish::Camera => Answer::No(Some(NO_CAMERA)),
        Wish::Downloads => Answer::No(Some(NO_DOWNLOADS)),
        Wish::Location => Answer::No(Some("Your location can't be used in this tab.")),
        // Many pages ask for it by themselves: no news.
        Wish::Notifications | Wish::Other => Answer::No(None),
        Wish::Clipboard | Wish::Sound => Answer::Usual,
    }
}

/// Is nothing kept (a private window)? Yes, unless the user chose otherwise
/// and no company rule forbids it.
pub fn private(s: &Session, p: &Policies) -> bool {
    !s.cloud.stay_signed_in || p.no_saved_passwords
}

fn web_dir() -> PathBuf {
    let local = if cfg!(windows) { std::env::var_os("LOCALAPPDATA") } else { None };
    let base = match (std::env::var_os("RUSTREMOTE_DATA_DIR"), local) {
        (None, Some(d)) => PathBuf::from(d).join("RustRemote"),
        _ => crate::store::data_dir(),
    };
    base.join("web")
}

/// The folder of one session's kept sign-in. On Windows, Edge's files are in
/// it (cookies and cache). On a Mac it only says that there is one: WebKit
/// keeps the files in a place of its own.
pub fn profile_dir(id: &str) -> PathBuf {
    web_dir().join(crate::winrdp::file_id(id))
}

/// Is there a kept sign-in for this session?
pub fn has_profile(id: &str) -> bool {
    Path::is_dir(&profile_dir(id))
}

/// A sign-in that must go but is still in use gets a note beside its folder,
/// so that it's removed later, also after a restart. `file_id` has no dots.
fn note(id: &str) -> PathBuf {
    web_dir().join(format!("{}.wipe", crate::winrdp::file_id(id)))
}

pub fn wipe_later(id: &str) {
    let _ = std::fs::write(note(id), b"");
}

pub fn wiped(id: &str) {
    let _ = std::fs::remove_file(note(id));
}

/// Is an earlier sign-in of this session still to be removed?
pub fn is_wiping(id: &str) -> bool {
    note(id).exists()
}

/// The sessions (as `file_id`s) whose sign-in is still to be removed.
pub fn to_wipe() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(web_dir()) else { return Vec::new() };
    dir.flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".wipe").map(String::from)).collect()
}

/// A tab's state, on the window's thread only.
pub struct Page {
    pub ctx: egui::Context,
    pub status: RefCell<TabStatus>,
    pub log: RefCell<Vec<String>>,
    pub url: RefCell<String>,
    pub closed: Cell<bool>,
    /// Whether the tab is on screen, for a view that is still being made.
    pub visible: Cell<bool>,
    /// Something the page couldn't do, shown in the bar until the next page.
    pub notice: RefCell<Option<String>>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Click {
    Back,
    Reload,
    Home,
}

impl Page {
    pub fn new(ctx: &egui::Context) -> Self {
        Self {
            ctx: ctx.clone(),
            status: RefCell::new(TabStatus::Connecting),
            log: RefCell::new(Vec::new()),
            url: RefCell::new(HOME.into()),
            closed: Cell::new(false),
            visible: Cell::new(true),
            notice: RefCell::new(None),
        }
    }

    pub fn log(&self, line: impl Into<String>) {
        let mut l = self.log.borrow_mut();
        l.push(line.into());
        let excess = l.len().saturating_sub(200);
        l.drain(..excess);
        self.ctx.request_repaint();
    }

    /// Tells the user why something didn't happen.
    pub fn say(&self, text: impl Into<String>) {
        let text = text.into();
        self.log(text.clone());
        *self.notice.borrow_mut() = Some(text);
    }

    pub fn fail(&self, why: String) {
        self.log(why.clone());
        if !matches!(*self.status.borrow(), TabStatus::Closed(_)) {
            *self.status.borrow_mut() = TabStatus::Closed(Some(why));
        }
    }

    /// The tab now shows this page.
    pub fn moved_to(&self, url: String) {
        let changed = host_of(&url) != host_of(&self.url.borrow());
        if changed {
            self.log(format!("now at {}", host_of(&url)));
        }
        *self.url.borrow_mut() = url;
        self.ctx.request_repaint();
    }

    pub fn loaded(&self) {
        if *self.status.borrow() == TabStatus::Connecting {
            *self.status.borrow_mut() = TabStatus::Connected;
        }
        self.ctx.request_repaint();
    }

    /// The bar above the page. `ready`: there is a page to act on.
    pub fn toolbar(&self, ui: &mut egui::Ui, ready: bool, private: bool) -> Option<Click> {
        let mut click = None;
        theme::tool_row(ui, |ui| {
            ui.add_enabled_ui(ready, |ui| {
                if theme::icon_button(ui, Icon::Back, "Back", false).clicked() {
                    click = Some(Click::Back);
                }
                if theme::icon_button(ui, Icon::Sync, "Load the page again", false).clicked() {
                    click = Some(Click::Reload);
                }
                if theme::tool(ui, false, "My Cloud PCs").clicked() {
                    click = Some(Click::Home);
                }
            });
            theme::tool_gap(ui);
            // Shown so that nobody types a password into the wrong site.
            theme::icon(ui, Icon::Lock);
            ui.label(host_of(&self.url.borrow())).on_hover_text("The site you are on");
            if let Some(n) = &*self.notice.borrow() {
                theme::tool_gap(ui);
                ui.label(n);
            } else if private {
                theme::tool_gap(ui);
                theme::small(ui, "Private: you sign in each time");
            }
        });
        click
    }
}

/// Shown where the page will be.
pub fn waiting(ui: &egui::Ui, rect: egui::Rect, text: &str) {
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(16.0), ui.visuals().text_color());
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_and_the_real_host_is_shown() {
        assert!(allowed(HOME) && allowed("HTTPS://x/") && allowed("about:blank"));
        for bad in ["http://windows.cloud.microsoft/", "file:///C:/x", "javascript:1", "ms-settings:", "", "https:/"] {
            assert!(!allowed(bad), "{bad}");
        }
        assert_eq!(host_of("https://login.microsoftonline.com/a?b=https://x.y/"), "login.microsoftonline.com");
        assert_eq!(host_of("https://login.microsoftonline.com@evil.example/a"), "evil.example");
        assert_eq!(host_of("https://h.example?x=/y"), "h.example");
    }

    #[test]
    fn new_windows() {
        for sized in [false, true] {
            assert_eq!(new_window("http://x.example/", sized), NewWindow::Block);
            assert_eq!(new_window("ms-windows-store:x", sized), NewWindow::Block);
        }
        assert_eq!(new_window(HOME, false), NewWindow::ThisTab);
        assert_eq!(new_window("https://login.microsoftonline.com/", true), NewWindow::Popup);
    }

    #[test]
    fn what_pages_may_use() {
        for (w, news) in [(Wish::Camera, true), (Wish::Location, true), (Wish::Downloads, true), (Wish::Notifications, false), (Wish::Other, false)] {
            assert!(matches!(answer(w, false), Answer::No(n) if n.is_some() == news), "{w:?}");
            assert_eq!(answer(w, true) == Answer::Usual, matches!(w, Wish::Camera | Wish::Downloads), "{w:?}");
        }
        assert!([Wish::Clipboard, Wish::Sound].into_iter().all(|w| answer(w, true) == Answer::Usual && answer(w, false) == Answer::Usual));
    }

    #[test]
    fn private_unless_chosen_and_allowed() {
        let mut s = Session::default();
        let (free, strict) = (Policies::default(), Policies { no_saved_passwords: true, ..Default::default() });
        assert!(private(&s, &free));
        s.cloud.stay_signed_in = true;
        assert!(!private(&s, &free) && private(&s, &strict));
    }

    #[test]
    fn an_imported_id_cannot_point_elsewhere() {
        let web = web_dir();
        for bad in ["", "..", "..\\..", "C:\\Users", "\\\\host\\share", "a/../../b"] {
            for p in [profile_dir(bad), note(bad)] {
                assert_eq!(p.parent(), Some(web.as_path()), "{bad}");
                assert!(p.file_name().is_some(), "{bad}");
            }
        }
    }

    #[test]
    fn the_bar_keeps_to_the_real_site() {
        let p = Page::new(&egui::Context::default());
        p.moved_to("https://login.microsoftonline.com/a".into());
        p.moved_to("https://login.microsoftonline.com/b".into());
        assert_eq!(*p.log.borrow(), ["now at login.microsoftonline.com"]);
        p.loaded();
        assert_eq!(*p.status.borrow(), TabStatus::Connected);
        p.fail("x".into());
        p.loaded();
        assert_eq!(*p.status.borrow(), TabStatus::Closed(Some("x".into())));
    }
}
