//! What the app does with logins from the vault and from password managers:
//! typing one into a session ("Fill"), and connecting with one.
//!
//! Fill's rules: only what a person picked, only into the session the box was
//! opened for, only while it is still that connection and this window has the
//! keyboard. If anything else changes, nothing is typed.

use std::time::{Duration, Instant};

use eframe::egui::{self, Id, Key, Modifiers};
use rustremote::fill::{Fill, Target, Way};
use rustremote::pw::{Item, Link, Login, Secret, Want};
use zeroize::Zeroize;

use super::{address, App, LoginPrompt, OpenTab};
use crate::audit;
use crate::launch::ResolvedCreds;
use crate::pw_ui::{self, Browse, Chooser, Fetch, Managers, Own, Picked, Setup};
use crate::secrets;
use crate::store::{Credential, Protocol, Session, Settings};
use crate::tabs::TabStatus;
use crate::theme::{self, Button, Icon, Kind};

/// A fetched login waits this long for the person to say "now".
const HOLD: Duration = Duration::from_secs(60);
/// A one-time code is of no use later than this.
const HOLD_CODE: Duration = Duration::from_secs(12);

const CLOUD: &str = "Windows 365 is a web page from Microsoft. The app can't type into the PC behind it, so type the login there by hand.";
const AWAY: &str = "Nothing was typed: another window came to the front.";

#[derive(Default)]
pub(super) struct Logins {
    pub managers: Managers,
    setup: Setup,
    fill: Option<FillBox>,
    getting: Option<Getting>,
    picker: Option<Picker>,
    /// While "Connect all" runs: the last login fetched, so sessions that share
    /// it don't make the password manager ask again and again.
    kept: Option<(Link, Login)>,
}

/// The box for typing a login into a session.
struct FillBox {
    /// The session it was opened for, and which connection of it.
    session: String,
    target: Result<Target, String>,
    chooser: Chooser,
    own: Vec<Own>,
    want: Want,
    enter: bool,
    stage: Stage,
    message: Option<String>,
    /// What had the keyboard before.
    before: Option<Id>,
}

enum Stage {
    Choosing,
    /// Getting it; `user` if the app has that already. `away`: another window
    /// was in front in the meantime (to approve it, say).
    Fetching { fetch: Fetch, user: Secret, from: &'static str, away: bool },
    /// Typed as soon as no key is held.
    Ready { fill: Fill, from: &'static str },
    /// The person has to say "now" once more.
    Hold { fill: Fill, from: &'static str, since: Instant },
}

/// Getting a linked login for a connection.
struct Getting {
    session: Session,
    username: String,
    domain: String,
    fetch: Fetch,
}

/// Picking the password manager's login for a saved credential.
struct Picker {
    credential: String,
    chooser: Chooser,
}

fn what(w: Want) -> &'static str {
    match w {
        Want::User => "user name",
        Want::Password => "password",
        Want::Both => "user name and password",
        Want::Code => "one-time code",
    }
}

/// Makes the text for the session, whole and in the right way, or says why not.
fn fill_from(l: Login, want: Want, enter: bool, way: Way) -> Result<Fill, String> {
    let f = match want {
        Want::User => Fill::one(l.user, enter),
        Want::Password => Fill::one(l.password, enter),
        Want::Code => Fill::one(l.code, enter),
        Want::Both => Fill::both(l.user, l.password, enter),
    };
    f.check(way).map(|()| f)
}

fn creds(username: String, domain: String, mut l: Login) -> ResolvedCreds {
    let username = if username.is_empty() { std::mem::take(&mut *l.user) } else { username };
    ResolvedCreds { username, domain, password: std::mem::take(&mut *l.password) }
}

/// The buttons at the end of a box that has just become smaller: without this
/// they would sit in the middle of the space that is left.
fn last_line<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui(egui::vec2(ui.available_width(), 34.0), add).inner
}

fn last_button(ui: &mut egui::Ui, text: &str) -> bool {
    last_line(ui, |ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| theme::button(ui, Kind::Normal, text).clicked()).inner)
}

/// The shortcut that opens the box, in any window of the app.
pub(super) fn shortcut(ctx: &egui::Context) -> bool {
    ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::L))
}

impl Logins {
    pub fn new() -> Self {
        Self { managers: Managers::new(), ..Default::default() }
    }

    /// Something of it is drawn over the sessions.
    pub fn is_open(&self) -> bool {
        self.fill.is_some() || self.getting.is_some() || self.picker.is_some()
    }

    /// The vault was locked: everything goes, also what was about to be typed.
    pub fn wipe(&mut self) {
        let mut managers = std::mem::take(&mut self.managers);
        managers.lock();
        *self = Self { managers, ..Default::default() };
    }

    /// This session starts over: a box that was open for it is for the old one.
    pub fn restarted(&mut self, session: &str) {
        self.fill.take_if(|b| b.session == session);
    }

    /// While a box is open, the session behind it is drawn without any input:
    /// what is typed in the box must never end up in the session.
    pub fn hold_keys(&self, ctx: &egui::Context) -> Option<(Vec<egui::Event>, Option<Id>)> {
        self.is_open().then(|| (ctx.input_mut(|i| std::mem::take(&mut i.events)), ctx.memory(|m| m.focused())))
    }

    pub fn give_keys(ctx: &egui::Context, held: Option<(Vec<egui::Event>, Option<Id>)>) {
        let Some((events, focus)) = held else { return };
        ctx.input_mut(|i| i.events = events);
        ctx.memory_mut(|m| match (focus, m.focused()) {
            (Some(was), now) if now != Some(was) => m.request_focus(was),
            (None, Some(now)) => m.surrender_focus(now),
            _ => {}
        });
    }
}

impl App {
    // ---------------------------------------------------------------- Fill

    /// The app's own logins, the session's own first. No secrets.
    fn own_logins(&self, session: &str) -> Vec<Own> {
        let item = |title: &str, user: &str| Item { link: Link { title: title.into(), ..Default::default() }, user: user.into(), place: String::new() };
        let saved = |key: String| secrets::has(&key).then_some(key);
        let uses = self.store.sessions.iter().find(|s| s.id == session).and_then(|s| s.credential_id.as_deref());
        let mut all: Vec<(bool, Own)> = Vec::new();
        for c in &self.store.credentials {
            let link = c.link.clone();
            let key = saved(secrets::credential_key(&c.id)).filter(|_| link.is_none());
            all.push((uses == Some(&c.id), Own { item: item(&c.name, &c.username), key, link }));
        }
        for s in self.store.sessions.iter().filter(|s| s.credential_id.is_none() && s.protocol != Protocol::CloudPc) {
            all.push((s.id == session, Own { item: item(&s.name, &s.username), key: saved(secrets::session_key(&s.id)), link: None }));
        }
        all.retain(|(_, o)| o.key.is_some() || o.link.is_some() || !o.item.user.is_empty());
        all.sort_by_key(|(first, o)| (!first, o.item.link.title.to_lowercase()));
        all.into_iter().map(|(_, o)| o).collect()
    }

    /// The session, if it is the one in front or in a window of its own.
    fn fill_tab(&mut self, session: &str) -> Option<&mut OpenTab> {
        let i = self.tab_of(session)?;
        let front = self.active_tab == Some(i);
        self.tabs.get_mut(i).filter(|t| front || t.inner.window().is_some())
    }

    /// Opens the box for this tab, or closes it again.
    pub(super) fn toggle_fill(&mut self, i: usize) {
        if self.logins.fill.is_some() {
            return self.close_fill();
        }
        if self.logins.managers.off || self.covered(&self.ctx) || !crate::vault::is_unlocked() {
            return;
        }
        let Some(t) = self.tabs.get_mut(i) else { return };
        let session = t.session.id.clone();
        let target = if t.session.protocol == Protocol::CloudPc { Err(CLOUD.into()) } else { t.inner.fill_target() };
        self.logins.managers.configure(&self.store.settings.managers);
        self.logins.fill = Some(FillBox {
            own: self.own_logins(&session),
            session,
            target,
            chooser: Chooser::default(),
            want: Want::Password,
            enter: false,
            stage: Stage::Choosing,
            message: None,
            before: self.ctx.memory(|m| m.focused()),
        });
        self.ctx.request_repaint();
    }

    /// Before the session in front gets the keys.
    pub(super) fn fill_shortcut(&mut self, ctx: &egui::Context) {
        if let Some(i) = self.active_tab.filter(|_| shortcut(ctx)) {
            self.toggle_fill(i);
        }
    }

    /// The button beside a session's state.
    pub(super) fn fill_button(&self, ui: &mut egui::Ui, status: &TabStatus) -> bool {
        // Windows' own Remote Desktop takes every key, this shortcut too.
        let rdp = self.active_tab.and_then(|i| self.tabs.get(i)).is_some_and(|t| t.session.protocol == Protocol::Rdp);
        *status == TabStatus::Connected && !self.logins.managers.off && fill_button(ui, !(cfg!(windows) && rdp))
    }

    fn close_fill(&mut self) {
        let Some(b) = self.logins.fill.take() else { return };
        self.ctx.memory_mut(|m| match (b.before, m.focused()) {
            (Some(id), _) => m.request_focus(id),
            (None, Some(id)) => m.surrender_focus(id),
            _ => {}
        });
        // A session in its own window comes back to the front.
        if let Some(i) = self.tab_of(&b.session).filter(|&i| self.tabs[i].inner.window().is_some()) {
            self.front(i);
        }
        self.ctx.request_repaint();
    }

    /// The dialogs of this file, after everything else was drawn.
    pub(super) fn login_windows(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>) {
        self.fill_window(ctx);
        self.getting_window(ctx);
        self.picker_window(ctx);
        if let (Some(b), Some(frame)) = (self.logins.setup.browse.take(), frame) {
            self.browse(b, frame);
        }
    }

    fn fill_window(&mut self, ctx: &egui::Context) {
        let Some(mut b) = self.logins.fill.take() else { return };
        // Another tab is in front, or the session was closed: the box goes.
        let Some(t) = self.fill_tab(&b.session) else { return };
        let (name, place) = (t.session.name.clone(), if t.session.protocol == Protocol::CloudPc { "Windows 365".into() } else { address(&t.session) });
        if let Ok(then) = &mut b.target {
            match t.inner.fill_target() {
                Ok(now) if now.link == then.link => then.asks = now.asks,
                // It was fine when the box opened: what was fetched is dropped.
                r => {
                    b.target = Err(r.err().unwrap_or_else(|| crate::tabs::LINK_CHANGED.into()));
                    b.stage = Stage::Choosing;
                    b.message = None;
                }
            }
        }
        let here = ctx.input(|i| i.viewport().focused.unwrap_or(true) && !i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false))));
        self.fill_step(&mut b, ctx, here);
        let close = theme::dialog(ctx, "Fill login", 500.0, |ui| {
            pw_ui::target_line(ui, &name, &place);
            ui.add_space(4.0);
            theme::wrap(ui);
            let (mut go, mut close) = (None, false);
            match b.target.clone() {
                Err(e) => {
                    ui.label(e);
                    ui.add_space(8.0);
                    close = last_button(ui, "Close");
                    return close || ui.input(|i| i.key_pressed(Key::Escape));
                }
                Ok(t) => match &mut b.stage {
                    Stage::Choosing => {
                        let both = t.way != Way::Terminal;
                        let why = if both { "" } else { "A terminal asks for them one at a time" };
                        let all = [(Want::Password, "Password", "", true), (Want::User, "User name", "", true), (Want::Both, "Both", if both { "User name, Tab, password" } else { why }, both), (Want::Code, "One-time code", "", true)];
                        theme::choice(ui, "What to type", &mut b.want, &all, ui.available_width());
                        ui.add_space(2.0);
                        // Only those that have it.
                        let want = b.want;
                        let has = |o: &&Own| match want {
                            Want::User => o.link.is_some() || !o.item.user.is_empty(),
                            Want::Password => o.link.is_some() || o.key.is_some(),
                            Want::Both => o.link.is_some() || (o.key.is_some() && !o.item.user.is_empty()),
                            Want::Code => o.link.is_some(),
                        };
                        let own: Vec<Own> = b.own.iter().filter(has).cloned().collect();
                        let (picked, chosen) = b.chooser.show(ui, &own, &mut self.logins.managers);
                        theme::check(ui, &mut b.enter, "Press Enter afterwards");
                        if !t.asks && b.want != Want::User {
                            theme::warn(ui, "This terminal doesn't seem to be asking for a login. What is typed may stay visible.");
                        }
                        if let Some(m) = &b.message {
                            theme::result(ui, m, true);
                        }
                        ui.add_space(8.0);
                        let yes = format!("Type the {}", what(b.want));
                        let (yes, no) = last_line(ui, |ui| theme::answers(ui, &yes, picked.is_some()));
                        close = no;
                        go = picked.filter(|_| (yes || chosen) && here).map(|p| (p, t.way));
                    }
                    Stage::Fetching { fetch, .. } => {
                        fetch.show(&mut self.logins.managers, ui);
                        ui.add_space(8.0);
                        close = last_button(ui, "Cancel");
                        close |= ui.input(|i| i.key_pressed(Key::Escape));
                    }
                    Stage::Ready { .. } => theme::working(ui, "Typing…"),
                    Stage::Hold { .. } => {
                        ui.label(format!("The {} is ready. Press Enter to type it into {name}.", what(b.want)));
                        // Not while Enter is still held from before.
                        let enter = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Enter, pressed: true, repeat: false, .. })));
                        ui.add_space(8.0);
                        let (yes, no) = last_line(ui, |ui| theme::answers(ui, "Type it now", true));
                        close = no;
                        if (yes || enter) && here && !close {
                            if let Stage::Hold { fill, from, .. } = std::mem::replace(&mut b.stage, Stage::Choosing) {
                                b.stage = Stage::Ready { fill, from };
                            }
                        }
                    }
                },
            }
            if let Some((p, way)) = go {
                fill_pick(&mut b, p, way);
            }
            close
        });
        if !matches!(b.stage, Stage::Choosing) {
            ctx.request_repaint_after(Duration::from_millis(50)); // keys held, or another window in front
        }
        self.logins.fill = Some(b);
        if close {
            return self.close_fill();
        }
        self.fill_type(ctx, here);
    }

    /// Carries on with what doesn't need drawing.
    fn fill_step(&mut self, b: &mut FillBox, ctx: &egui::Context, here: bool) {
        let Ok(t) = b.target else { return };
        b.stage = match std::mem::replace(&mut b.stage, Stage::Choosing) {
            Stage::Fetching { mut fetch, user, from, away } => {
                let away = away || !here;
                match fetch.step(&mut self.logins.managers, ctx) {
                    None => Stage::Fetching { fetch, user, from, away },
                    Some(mut l) => {
                        if !user.is_empty() {
                            l.user = user;
                        }
                        match fill_from(l, b.want, b.enter, t.way) {
                            Ok(fill) if away => Stage::Hold { fill, from, since: Instant::now() },
                            Ok(fill) => Stage::Ready { fill, from },
                            Err(e) => {
                                b.message = Some(e);
                                Stage::Choosing
                            }
                        }
                    }
                }
            }
            Stage::Hold { since, .. } if since.elapsed() > if b.want == Want::Code { HOLD_CODE } else { HOLD } => {
                b.message = Some("Nothing was typed: it took too long. Pick the login again.".into());
                Stage::Choosing
            }
            Stage::Ready { .. } if !here => {
                b.message = Some(AWAY.into());
                Stage::Choosing
            }
            s => s,
        };
    }

    /// Types what is ready, once nothing is held down: the Enter that picked
    /// it must not reach the other computer.
    fn fill_type(&mut self, ctx: &egui::Context, here: bool) {
        let held = ctx.input(|i| !i.keys_down.is_empty() || i.modifiers.any() || i.pointer.any_down());
        let ready = here && !held && !self.asks_to_quit && crate::vault::is_unlocked();
        let Some(b) = self.logins.fill.as_mut().filter(|b| ready && matches!(b.stage, Stage::Ready { .. })) else { return };
        let Ok(Target { link, .. }) = b.target else { return };
        let Stage::Ready { fill, from } = std::mem::replace(&mut b.stage, Stage::Choosing) else { return };
        let (session, want) = (b.session.clone(), b.want);
        let Some(t) = self.fill_tab(&session) else { return };
        // The session checks again that it is up and the same connection.
        match t.inner.type_login(fill, link) {
            Ok(()) => {
                audit::log("login.typed", &format!("session={session} what={} from={from}", what(want).replace(' ', "_")));
                self.close_fill();
            }
            Err(e) => {
                if let Some(b) = &mut self.logins.fill {
                    b.message = Some(e);
                }
            }
        }
    }

    // ---------------------------------------------------------------- connecting

    /// The session's login is in a password manager: gets it, then connects.
    pub(super) fn connect_linked(&mut self, session: Session, username: String, domain: String, link: Link) {
        if self.logins.getting.is_some() {
            return self.queue.push_back(session); // one question at a time
        }
        self.logins.managers.configure(&self.store.settings.managers);
        if let Some((_, l)) = self.logins.kept.as_ref().filter(|(k, _)| *k == link) {
            let creds = creds(username, domain, l.clone());
            return self.launch(&session, creds);
        }
        let want = if username.is_empty() { Want::Both } else { Want::Password };
        self.logins.getting = Some(Getting { session, username, domain, fetch: Fetch::new(link, want) });
        self.ctx.request_repaint();
    }

    fn getting_window(&mut self, ctx: &egui::Context) {
        let Some(mut g) = self.logins.getting.take() else {
            if self.queue.is_empty() {
                self.logins.kept = None;
            }
            return;
        };
        if let Some(l) = g.fetch.step(&mut self.logins.managers, ctx) {
            if !self.queue.is_empty() {
                self.logins.kept = Some((g.fetch.link.clone(), l.clone()));
            }
            audit::log("login.fetched", &format!("session={} from={}", g.session.id, g.fetch.link.kind().map_or("unknown", |k| k.name())));
            let creds = creds(g.username, g.domain, l);
            self.launch(&g.session, creds);
            return ctx.request_repaint();
        }
        let (type_it, cancel) = theme::dialog(ctx, &format!("Log in to {}", g.session.name), 380.0, |ui| {
            theme::wrap(ui);
            theme::quiet(ui, format!("With the login \"{}\"", g.fetch.link.title));
            ui.add_space(4.0);
            g.fetch.show(&mut self.logins.managers, ui);
            ui.add_space(8.0);
            last_line(ui, |ui| theme::answers(ui, "Type it instead", true))
        });
        if !cancel && !type_it {
            self.logins.getting = Some(g);
            return;
        }
        // "No" once is enough for all that would ask the same manager.
        let linked = |s: &Session| {
            let c = s.credential_id.as_deref().and_then(|id| self.store.credential(id));
            c.and_then(|c| c.link.as_ref()).is_some_and(|l| l.manager == g.fetch.link.manager)
        };
        let (skip, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.queue).into_iter().partition(linked);
        self.queue = rest.into();
        if !skip.is_empty() {
            self.info(format!("Not connected: {} more with a login from there.", skip.len()));
        }
        if type_it {
            // Nothing to remember it under: it belongs to the password manager.
            self.prompt = Some(LoginPrompt { session: g.session, username: g.username, domain: g.domain, password: String::new(), remember: false, remember_key: None, focus_requested: false, show: false });
        }
    }

    // ---------------------------------------------------------------- credentials and settings

    /// Below a credential: where its password comes from.
    pub(super) fn credential_link(&mut self, ui: &mut egui::Ui, c: &mut Credential) {
        self.logins.managers.configure(&self.store.settings.managers);
        if let Some(l) = &c.link {
            ui.add_space(12.0);
            let from = l.kind().map_or("a password manager", |k| k.name());
            let about = format!("The password comes from {from} each time and isn't kept here.");
            let unlink = theme::row(ui, &format!("Linked to \"{}\"", l.title), &about, 100.0, |ui| theme::button(ui, Kind::Normal, "Unlink").clicked());
            if unlink {
                c.link = None;
            }
        } else if self.logins.managers.any() {
            ui.add_space(12.0);
            if ui.add(Button::new(Kind::Quiet, "Use a login from my password manager…").icon(Icon::Key)).clicked() {
                self.logins.picker = Some(Picker { credential: c.id.clone(), chooser: Chooser::default() });
            }
        }
    }

    fn picker_window(&mut self, ctx: &egui::Context) {
        let Some(mut p) = self.logins.picker.take() else { return };
        if self.edit_cred.as_ref().is_none_or(|c| c.id != p.credential) {
            return; // the editor shows something else now
        }
        let (take, cancel) = theme::dialog(ctx, "Pick a login", 500.0, |ui| {
            theme::wrap(ui);
            theme::quiet(ui, "Its password is fetched each time you connect and never saved here.");
            ui.add_space(4.0);
            let (picked, chosen) = p.chooser.show(ui, &[], &mut self.logins.managers);
            ui.add_space(8.0);
            let (yes, cancel) = last_line(ui, |ui| theme::answers(ui, "Use this one", picked.is_some()));
            (picked.filter(|_| yes || chosen), cancel)
        });
        match (take, &mut self.edit_cred) {
            (Some(Picked::Managed(link)), Some(c)) => {
                self.pw_buffer.zeroize();
                if c.name == Credential::default().name {
                    c.name.clone_from(&link.title);
                }
                c.link = Some(link);
            }
            _ if !cancel => self.logins.picker = Some(p),
            _ => {}
        }
    }

    /// A linked credential's password isn't kept here, not even an older one.
    pub(super) fn drop_linked_password(&mut self, c: &Credential) {
        if c.link.is_some() {
            self.pw_buffer.zeroize();
            let key = secrets::credential_key(&c.id);
            if self.has_password(&key) {
                self.forget_password(&key);
            }
        }
    }

    pub(super) fn managers_settings(&mut self, ui: &mut egui::Ui) {
        self.logins.setup.show(ui, &mut self.edit_settings.managers, self.logins.managers.off);
    }

    /// Another KeePass file: the kept password was for the old one.
    pub(super) fn managers_changed(&mut self, old: &Settings) {
        if old.managers.keepass != self.store.settings.managers.keepass && secrets::has(pw_ui::KEEPASS_KEY) {
            self.forget_password(pw_ui::KEEPASS_KEY);
        }
    }

    fn browse(&mut self, b: Browse, frame: &eframe::Frame) {
        let d = rfd::FileDialog::new().set_parent(frame);
        let d = if b == Browse::File { d.set_title("Choose your KeePass file").add_filter("KeePass file", &["kdbx"]) } else { d.set_title("Choose the key file") };
        if let Some(p) = d.pick_file() {
            let p = p.to_string_lossy().into_owned();
            let m = &mut self.edit_settings.managers;
            *(if b == Browse::File { &mut m.keepass } else { &mut m.key_file }) = p;
        }
    }
}

/// "Fill login", as a button. `shortcut`: whether the keys for it work here.
pub(super) fn fill_button(ui: &mut egui::Ui, shortcut: bool) -> bool {
    let about = match (shortcut, cfg!(target_os = "macos")) {
        (false, _) => "Pick a login and type it into this session",
        (true, true) => "Pick a login and type it into this session (Cmd+Shift+L)",
        (true, false) => "Pick a login and type it into this session (Ctrl+Shift+L)",
    };
    ui.add(Button::new(Kind::Quiet, "Fill login").icon(Icon::Key)).on_hover_text(about).clicked()
}

fn fill_pick(b: &mut FillBox, p: Picked, way: Way) {
    b.message = None;
    let want = b.want;
    let (link, user) = match p {
        Picked::Managed(link) => (link, Secret::default()),
        Picked::Own(o) => {
            let user = Secret::new(o.item.user.clone());
            match o.link {
                // Only what the app doesn't have itself is asked for.
                Some(link) if want != Want::User || user.is_empty() => (link, user),
                _ => {
                    if want == Want::Code {
                        b.message = Some("Logins saved here have no one-time code. Pick one from your password manager.".into());
                        return;
                    }
                    let password = o.key.filter(|_| want != Want::User).and_then(|k| secrets::get(&k)).unwrap_or_default().into();
                    match fill_from(Login { user, password, ..Default::default() }, want, b.enter, way) {
                        Ok(fill) => b.stage = Stage::Ready { fill, from: "vault" },
                        Err(e) => b.message = Some(e),
                    }
                    return;
                }
            }
        }
    };
    let ask = if want == Want::Both && !user.is_empty() { Want::Password } else { want };
    let from = link.kind().map_or("unknown", |k| k.name());
    b.stage = Stage::Fetching { fetch: Fetch::new(link, ask), user, from, away: false };
}

#[cfg(test)]
#[path = "logins_tests.rs"]
pub(super) mod tests;
