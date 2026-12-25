//! What Windows 365 tabs have in common on Windows (Microsoft Edge WebView2,
//! cloudpc.rs) and on the Mac (Apple's WebKit, cloudpc_mac.rs): the bar and
//! the state of a tab. The rules themselves are in src/cloud.rs, which the iPad
//! app follows too.

use std::cell::{Cell, RefCell};

use eframe::egui;

pub use rustremote::cloud::*;

use crate::tabs::TabStatus;
use crate::theme::{self, Icon};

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
        Wish::Location => Answer::No(Some(NO_LOCATION)),
        // Many pages ask for it by themselves: no news.
        Wish::Notifications | Wish::Other => Answer::No(None),
        Wish::Clipboard | Wish::Sound => Answer::Usual,
    }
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
    fn what_pages_may_use() {
        for (w, news) in [(Wish::Camera, true), (Wish::Location, true), (Wish::Downloads, true), (Wish::Notifications, false), (Wish::Other, false)] {
            assert!(matches!(answer(w, false), Answer::No(n) if n.is_some() == news), "{w:?}");
            assert_eq!(answer(w, true) == Answer::Usual, matches!(w, Wish::Camera | Wish::Downloads), "{w:?}");
        }
        assert!([Wish::Clipboard, Wish::Sound].into_iter().all(|w| answer(w, true) == Answer::Usual && answer(w, false) == Answer::Usual));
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
