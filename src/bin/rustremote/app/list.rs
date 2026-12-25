//! The session list: its rows and menus, renaming in place, dragging, choosing
//! several, the keyboard, and what can be taken back afterwards.

use std::collections::{BTreeSet, HashMap};

use eframe::egui::{self, Id, Key, Modifiers};
use zeroize::Zeroizing;

use super::{address, found_by, mod_key, Action, App, Selection};
use crate::store::{self, Credential, Folder, Protocol, Session, Store};
use crate::tabs::TabStatus;
use crate::theme::{self, Entry, Kind, Light};
use crate::{audit, secrets};

/// Starting more sessions at once than this asks first.
const MANY: usize = 10;

/// What the list remembers between two frames.
#[derive(Default)]
pub(super) struct List {
    /// Several sessions chosen together, by id. Empty or at least two.
    pub marked: BTreeSet<String>,
    /// Where Shift+click starts.
    anchor: Option<String>,
    rename: Option<Rename>,
    drag: Option<Vec<String>>,
    /// The session that was on screen before the first click of a double-click.
    was_front: Option<String>,
    /// The keyboard was used last, not the mouse: show where it is.
    keys: bool,
    /// This row gets the keyboard next.
    focus_next: Option<Id>,
    pub undo: Option<Undo>,
    pub ask: Option<Ask>,
    /// The shared credential picked with "Connect with", by session.
    pub with: HashMap<String, String>,
    /// A login typed once for the sessions that wait and share it:
    /// (user name, domain, password) by keychain key.
    pub typed: HashMap<String, (String, String, Zeroizing<String>)>,
    /// A new session as it was before anything was typed.
    pub blank: Option<String>,
    /// Put the cursor in the Host field.
    pub focus_host: bool,
    /// Connect was clicked without a host.
    pub host_missing: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Row {
    Session(String),
    Folder(String),
}

pub(super) struct Rename {
    pub(super) row: Row,
    pub(super) old: String,
    pub(super) text: String,
    pub(super) ready: bool,
    /// Ended with a key: the keyboard goes back to the row.
    pub(super) by_key: bool,
}

/// What the button beside a message brings back.
pub(super) enum Undo {
    /// Sessions that were ended, with the login picked for them.
    Connect(Vec<(Session, Option<String>)>),
    /// Deleted sessions, with their passwords and SSH keys.
    Restore(Vec<(Session, Saved)>),
    /// Where sessions were, and the folders as they were.
    Places(Vec<Place>, Vec<Folder>),
    /// A new session that was given up.
    New(Box<Session>, Zeroizing<String>),
}

impl Undo {
    pub fn label(&self) -> &'static str {
        match self {
            Undo::Connect(_) => "Reconnect",
            _ => "Undo",
        }
    }
}

pub(super) struct Place {
    id: String,
    group: String,
    folder_login: bool,
    credential_id: Option<String>,
}

/// Questions that are only asked when something could be lost.
pub(super) enum Ask {
    /// Programs in this terminal stop when it ends.
    End(String),
    /// Some of these are connected.
    Delete(Vec<String>),
    Connect(Vec<String>),
    /// Forget the key of this session's computer, and then connect?
    Forget(String, bool),
}

/// What a double-click on a session does.
#[derive(Debug, PartialEq)]
enum Double {
    Start,
    GoTo,
    End,
    Nothing,
}

/// `was_front`: it was on screen before the first click. A double-click never
/// ends a session you weren't looking at.
fn double(status: Option<&TabStatus>, was_front: bool, ends: bool) -> Double {
    match status {
        None | Some(TabStatus::Closed(_)) => Double::Start,
        Some(_) if !was_front => Double::GoTo,
        Some(_) if ends => Double::End,
        Some(_) => Double::Nothing,
    }
}

struct Click {
    id: String,
    modifiers: Modifiers,
    twice: bool,
}

/// What came up while the list was drawn.
struct Drawn<'a> {
    actions: &'a mut Vec<Action>,
    rows: Vec<(Id, Row)>,
    /// Where each folder is on screen, for dropping.
    zones: Vec<(String, egui::Rect)>,
    folders: Vec<String>,
    rename: Option<Rename>,
    click: Option<Click>,
    drag: Option<String>,
    menus: bool,
}

fn row_id(row: &Row) -> Id {
    match row {
        Row::Session(id) => Id::new(("session", id)),
        Row::Folder(name) => Id::new(("folder", name)),
    }
}

/// "Office PC", or "3 sessions".
fn named(store: &Store, ids: &[String]) -> String {
    match ids {
        [one] => format!("\"{}\"", store.session(one).map_or("", |s| &s.name)),
        _ => format!("{} sessions", ids.len()),
    }
}

/// Copies what belongs to the place of a session, not to its settings.
fn put(to: &mut Session, from: &Session) {
    to.name.clone_from(&from.name);
    to.group.clone_from(&from.group);
    to.folder_login = from.folder_login;
    to.credential_id.clone_from(&from.credential_id);
    to.favorite = from.favorite;
}

/// What the vault keeps for a session: its password and its SSH key.
type Saved = [Option<Zeroizing<String>>; 2];

fn secrets_of(id: &str) -> [String; 2] {
    [secrets::session_key(id), secrets::session_ssh_key(id)]
}

fn saved(id: &str) -> Saved {
    secrets_of(id).map(|k| secrets::get(&k).map(Zeroizing::new))
}

fn keep(id: &str, saved: Saved) -> anyhow::Result<()> {
    secrets_of(id).iter().zip(saved).try_for_each(|(k, s)| s.map_or(Ok(()), |s| secrets::set(k, &s)))
}

fn new_name(taken: &[String], want: &str) -> String {
    let free = |n: &String| !taken.iter().any(|t| t.eq_ignore_ascii_case(n));
    (1..).map(|n| if n == 1 { want.to_string() } else { format!("{want} {n}") }).find(free).unwrap_or_default()
}

impl App {
    fn status_of(&self, id: &str) -> Option<TabStatus> {
        self.tab_of(id).map(|i| self.tabs[i].inner.status())
    }

    /// Connected, or busy connecting.
    pub(super) fn is_live(&self, id: &str) -> bool {
        self.status_of(id).is_some_and(|s| !matches!(s, TabStatus::Closed(_)))
    }

    /// The sessions a menu or key works on: all marked ones if it is one of them.
    fn targets(&self, id: &str) -> Vec<String> {
        if self.list.marked.len() > 1 && self.list.marked.contains(id) {
            self.sorted(self.list.marked.iter())
        } else {
            vec![id.to_string()]
        }
    }

    fn sorted<'a>(&self, ids: impl Iterator<Item = &'a String>) -> Vec<String> {
        let mut ids: Vec<&Session> = ids.filter_map(|id| self.store.session(id)).collect();
        ids.sort_by_key(|s| s.name.to_lowercase());
        ids.into_iter().map(|s| s.id.clone()).collect()
    }

    // ---------- drawing ----------

    pub(super) fn session_list(&mut self, ui: &mut egui::Ui, q: &str, actions: &mut Vec<Action>) {
        let mut d = Drawn { actions, rows: vec![], zones: vec![], folders: self.store.folder_names(), rename: self.list.rename.take(), click: None, drag: None, menus: false };
        self.saved_list(ui, q, &mut d);
        d.menus |= self.tailscale_list(ui, d.actions);
        let (chosen, menu) = self.nearby.list(ui, q);
        d.menus |= menu;
        d.actions.extend(chosen.map(|c| match c {
            crate::nearby::Chosen::Connect(s) => Action::Connect(s),
            crate::nearby::Chosen::Save(s) => Action::EditNew(s),
        }));
        self.credential_list(ui, &mut d);
        self.after_list(ui, d);
    }

    fn saved_list(&self, ui: &mut egui::Ui, q: &str, d: &mut Drawn) {
        let mut found: Vec<&Session> = self.store.sessions.iter().filter(|s| q.is_empty() || found_by(s, q)).collect();
        found.sort_by_key(|s| s.name.to_lowercase());
        if !q.is_empty() {
            self.typed_address(ui, d);
        }
        if self.store.sessions.is_empty() && d.folders.is_empty() {
            theme::note(ui, |ui| {
                theme::small(ui, "No saved sessions yet. Click \"New session\" to add one, or type an address above to connect without saving.");
            });
        } else if found.is_empty() && !q.is_empty() {
            theme::note(ui, |ui| {
                theme::small(ui, "No saved session found.");
            });
        }
        if q.is_empty() && found.iter().any(|s| s.favorite) {
            let (_, open) = theme::folder_row(ui, "favorites", "Favorites", None, true);
            for s in found.iter().filter(|s| s.favorite && open) {
                self.session_row(ui, s, "favorite", d);
            }
        }
        // Those without a folder come last, so that nothing moves away under
        // the pointer when that place shows up for dropping.
        let groups: Vec<String> = d.folders.iter().cloned().chain([String::new()]).collect();
        for g in &groups {
            let list: Vec<&&Session> = found.iter().filter(|s| s.group == *g).collect();
            if list.is_empty() && (!q.is_empty() || (g.is_empty() && self.list.drag.is_none())) {
                continue;
            }
            self.folder(ui, g, &list, !q.is_empty(), d);
        }
    }

    fn folder(&self, ui: &mut egui::Ui, name: &str, list: &[&&Session], searching: bool, d: &mut Drawn) {
        let row = Row::Folder(name.into());
        let id = row_id(&row);
        let open = searching || !self.store.folder(name).is_some_and(|f| f.closed);
        let top = ui.cursor().min;
        if d.rename.as_ref().is_some_and(|r| r.row == row) {
            rename_row(ui, d);
        } else {
            let title = match name {
                "" if d.folders.is_empty() => "Sessions",
                "" => "No folder",
                n => n,
            };
            let running = list.iter().filter(|s| self.is_live(&s.id)).count();
            let note = if running > 0 { format!("{running} open") } else { String::new() };
            let head = theme::folder_head(ui, id, title, open, &note, !self.list.keys);
            if head.clicked() && !searching {
                head.request_focus();
                d.actions.push(Action::Fold(name.into(), open));
            }
            if head.gained_focus() && self.list.keys {
                head.scroll_to_me(None);
            }
            d.rows.push((id, row));
            let head = match self.store.folder_credential(name) {
                Some(c) => head.on_hover_text(format!("Login for this folder: {}", c.name)),
                None => head,
            };
            d.menus |= theme::menu(&head, |ui| self.folder_menu(ui, name, list, d.actions));
        }
        if open {
            if list.is_empty() {
                theme::note(ui, |ui| {
                    theme::small(ui, if name.is_empty() { "Drop here to take it out of its folder." } else { "Empty. Drag sessions here." });
                });
            }
            for s in list {
                self.session_row(ui, s, "session", d);
            }
        }
        d.zones.push((name.into(), egui::Rect::from_min_max(top, egui::pos2(ui.max_rect().right(), ui.cursor().top()))));
    }

    fn folder_menu(&self, ui: &mut egui::Ui, name: &str, list: &[&&Session], actions: &mut Vec<Action>) {
        let (live, idle): (Vec<_>, Vec<_>) = list.iter().map(|s| s.id.clone()).partition(|id| self.is_live(id));
        if !idle.is_empty() && theme::menu_item(ui, "Connect all") {
            actions.push(Action::ConnectMany(idle));
        }
        if !live.is_empty() && theme::menu_item(ui, "Disconnect all") {
            actions.push(Action::Disconnect(live));
        }
        if !list.is_empty() {
            theme::menu_line(ui);
        }
        if theme::menu_item(ui, "New session here") {
            actions.push(Action::NewSession(Some(name.into())));
        }
        if theme::menu_item(ui, "New folder") {
            actions.push(Action::NewFolder(vec![]));
        }
        if name.is_empty() {
            return;
        }
        if theme::menu_item_key(ui, "Rename", "F2") {
            actions.push(Action::Rename(Row::Folder(name.into())));
        }
        theme::sub_menu(ui, "Login for this folder", |ui| {
            let now = self.store.folder_credential(name).map(|c| c.id.as_str());
            if theme::item(ui, now.is_none(), "None: each session has its own").clicked() {
                actions.push(Action::FolderLogin(name.into(), None));
                ui.close_menu();
            }
            for c in &self.store.credentials {
                if theme::item(ui, now == Some(&c.id), &c.name).clicked() {
                    actions.push(Action::FolderLogin(name.into(), Some(c.id.clone())));
                    ui.close_menu();
                }
            }
            theme::menu_line(ui);
            if now.is_some() && list.iter().any(|s| !s.folder_login && s.protocol != Protocol::CloudPc) && theme::menu_item(ui, "Use it for all sessions here") {
                actions.push(Action::FolderLoginAll(name.into()));
            }
            if theme::menu_item(ui, "New login") {
                actions.push(Action::NewCredential);
            }
        });
        theme::menu_line(ui);
        if theme::menu_item_key(ui, "Delete folder", "Del") {
            actions.push(Action::DeleteFolder(name.into()));
        }
    }

    /// One session. `place` tells apart the same session in two places.
    fn session_row(&self, ui: &mut egui::Ui, s: &Session, place: &str, d: &mut Drawn) {
        let row = Row::Session(s.id.clone());
        if place == "session" && d.rename.as_ref().is_some_and(|r| r.row == row) {
            rename_row(ui, d);
            return;
        }
        let tab = self.tab_of(&s.id);
        let status = tab.map(|i| self.tabs[i].inner.status());
        let shown = tab.is_some() && self.active_tab == tab;
        let state = status.as_ref().map(Self::status_text);
        let marked = self.list.marked.contains(&s.id);
        let selected = self.active_tab.is_none() && self.selection == Selection::Session(s.id.clone());
        let (note, bad) = match &status {
            Some(TabStatus::Connecting) => ("Connecting…", false),
            Some(TabStatus::Reconnecting(_)) => ("Reconnecting…", false),
            Some(TabStatus::Closed(Some(_))) => ("Failed", true),
            _ => ("", false),
        };
        let e = Entry {
            name: &s.name,
            light: Some(status.as_ref().map_or(Light::Off, Self::light)),
            kind: s.protocol.label(),
            state: state.as_deref().unwrap_or("Not connected"),
            chosen: marked || (self.list.marked.is_empty() && (shown || selected)),
            note,
            bad,
            drags: place != "home",
            calm: !self.list.keys,
            ..Entry::default()
        };
        let own = tab.is_some_and(|i| self.tabs[i].inner.window().is_some());
        let twice = match double(status.as_ref(), shown && !own, self.store.settings.double_click_ends) {
            Double::Start => "\nDouble-click to connect",
            Double::GoTo => "\nClick to go to it",
            Double::End => "\nDouble-click to disconnect",
            Double::Nothing => "",
        };
        let id = Id::new((place, &s.id));
        let r = theme::entry(ui, id, &e).on_hover_text(format!("{}\n{}{twice}", address(s), e.state));
        if r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            // Never ends a session: that takes the mouse or the menu.
            d.actions.push(match self.targets(&s.id) {
                many if many.len() > 1 => Action::ConnectMany(many.into_iter().filter(|id| !self.is_live(id)).collect()),
                _ if self.is_live(&s.id) => Action::Show(s.id.clone()),
                _ => Action::Connect(s.clone()),
            });
        } else if r.clicked() {
            if tab.is_none() {
                r.request_focus();
            }
            d.click = Some(Click { id: s.id.clone(), modifiers: ui.input(|i| i.modifiers), twice: r.double_clicked() });
        }
        if r.middle_clicked() && tab.is_some() {
            d.actions.push(Action::Disconnect(vec![s.id.clone()]));
        }
        if r.drag_started() {
            d.drag = Some(s.id.clone());
        }
        if r.gained_focus() && self.list.keys {
            r.scroll_to_me(None);
        }
        d.rows.push((id, row));
        d.menus |= theme::menu(&r, |ui| match self.targets(&s.id) {
            many if many.len() > 1 => self.many_menu(ui, &many, d.actions),
            _ => self.session_menu(ui, s, true, d.actions),
        });
    }

    /// The same everywhere a session can be right-clicked. `row`: in a list,
    /// where the keys shown beside the items work.
    pub(super) fn session_menu(&self, ui: &mut egui::Ui, s: &Session, row: bool, actions: &mut Vec<Action>) {
        let tab = self.tab_of(&s.id);
        let live = self.is_live(&s.id);
        let item = |ui: &mut egui::Ui, label: &str, key: &str| if row && !key.is_empty() { theme::menu_item_key(ui, label, key) } else { theme::menu_item(ui, label) };
        if live && tab != self.active_tab && item(ui, "Go to", "Enter") {
            actions.push(Action::Show(s.id.clone()));
        }
        if live && item(ui, "Disconnect", "") {
            actions.push(Action::Disconnect(vec![s.id.clone()]));
        }
        if tab.is_some() {
            if item(ui, "Reconnect", if live { "" } else { "Enter" }) {
                actions.push(Action::Reconnect(s.id.clone()));
            }
        } else if item(ui, "Connect", "Enter") {
            actions.push(Action::Connect(s.clone()));
        }
        if s.protocol != Protocol::CloudPc {
            let mut pick = None;
            self.login_menu(ui, if tab.is_some() { "Reconnect" } else { "Connect" }, &mut pick);
            actions.extend(pick.map(|c| match c {
                Some(c) => Action::ConnectWith(s.clone(), c),
                None => Action::ConnectAs(s.clone()),
            }));
        }
        theme::menu_line(ui);
        if self.store.session(&s.id).is_none() {
            if item(ui, "Save as session…", "") {
                actions.push(Action::EditNew(s.clone()));
            }
            return;
        }
        let ids = || vec![s.id.clone()];
        if item(ui, "Edit", &format!("{}+E", mod_key())) {
            actions.push(Action::Edit(s.id.clone()));
        }
        if item(ui, "Rename", "F2") {
            actions.push(Action::Rename(Row::Session(s.id.clone())));
        }
        if item(ui, "Duplicate", "") {
            actions.push(Action::Duplicate(s.id.clone()));
        }
        self.move_menu(ui, &ids(), actions);
        if item(ui, if s.favorite { "Remove from favorites" } else { "Add to favorites" }, "") {
            actions.push(Action::Favorite(ids(), !s.favorite));
        }
        if crate::known::can_forget(s, &self.store.settings) && item(ui, "Forget this computer's key…", "") {
            actions.push(Action::ForgetKey(s.id.clone()));
        }
        theme::menu_line(ui);
        if item(ui, "New session in this folder", "") {
            actions.push(Action::NewSession(Some(s.group.clone())));
        }
        if item(ui, "Delete", "Del") {
            actions.push(Action::Delete(ids()));
        }
    }

    /// "Connect with ▸": another saved login, or one typed now (`None`).
    fn login_menu(&self, ui: &mut egui::Ui, verb: &str, pick: &mut Option<Option<String>>) {
        if self.store.credentials.is_empty() {
            if theme::menu_item(ui, &format!("{verb} as…")) {
                *pick = Some(None);
            }
            return;
        }
        theme::sub_menu(ui, &format!("{verb} with"), |ui| {
            for c in &self.store.credentials {
                if theme::menu_item(ui, &c.name) {
                    *pick = Some(Some(c.id.clone()));
                }
            }
            theme::menu_line(ui);
            if theme::menu_item(ui, "Another login…") {
                *pick = Some(None);
            }
        });
    }

    fn move_menu(&self, ui: &mut egui::Ui, ids: &[String], actions: &mut Vec<Action>) {
        let inside = |g: &str| ids.iter().all(|id| self.store.session(id).is_some_and(|s| s.group == g));
        theme::sub_menu(ui, "Move to folder", |ui| {
            for f in self.store.folder_names() {
                if !inside(&f) && theme::menu_item(ui, &f) {
                    actions.push(Action::Move(ids.to_vec(), f));
                }
            }
            if !inside("") && theme::menu_item(ui, "No folder") {
                actions.push(Action::Move(ids.to_vec(), String::new()));
            }
            theme::menu_line(ui);
            if theme::menu_item(ui, "New folder") {
                actions.push(Action::NewFolder(ids.to_vec()));
            }
        });
    }

    fn many_menu(&self, ui: &mut egui::Ui, ids: &[String], actions: &mut Vec<Action>) {
        let (live, idle): (Vec<_>, Vec<_>) = ids.iter().cloned().partition(|id| self.is_live(id));
        if !idle.is_empty() && theme::menu_item(ui, &format!("Connect {}", idle.len())) {
            actions.push(Action::ConnectMany(idle));
        }
        if !live.is_empty() && theme::menu_item(ui, &format!("Disconnect {}", live.len())) {
            actions.push(Action::Disconnect(live));
        }
        theme::menu_line(ui);
        self.move_menu(ui, ids, actions);
        let all = ids.iter().all(|id| self.store.session(id).is_some_and(|s| s.favorite));
        if theme::menu_item(ui, if all { "Remove from favorites" } else { "Add to favorites" }) {
            actions.push(Action::Favorite(ids.to_vec(), !all));
        }
        theme::menu_line(ui);
        if theme::menu_item_key(ui, &format!("Delete {}", ids.len()), "Del") {
            actions.push(Action::Delete(ids.to_vec()));
        }
    }

    /// An address in the search box can be connected to without saving it.
    fn typed_address(&self, ui: &mut egui::Ui, d: &mut Drawn) {
        let Some(typed) = Typed::parse(&self.search) else { return };
        let s = typed.session(self.quick_proto);
        let name = format!("Connect to {}", typed.host);
        let e = Entry { name: &name, light: Some(Light::Off), kind: s.protocol.label(), chosen: typed.sure, ..Entry::default() };
        let r = theme::entry(ui, Id::new("typed address"), &e).on_hover_text(format!("{}\nNot saved. Right-click for another way to connect.", address(&s)));
        if r.clicked() {
            d.actions.push(Action::Connect(s.clone()));
        }
        d.menus |= theme::menu(&r, |ui| {
            for p in [Protocol::Rdp, Protocol::Vnc, Protocol::Ssh] {
                if theme::menu_item(ui, &format!("Connect with {}", p.label())) {
                    d.actions.push(Action::Connect(Typed { protocol: Some(p), ..typed.clone() }.session(p)));
                }
            }
            theme::menu_line(ui);
            if theme::menu_item(ui, "Save as session…") {
                d.actions.push(Action::EditNew(s));
            }
        });
    }

    fn credential_list(&self, ui: &mut egui::Ui, d: &mut Drawn) {
        let on = |c: &Credential| self.active_tab.is_none() && self.selection == Selection::Credential(c.id.clone());
        let any = self.store.credentials.iter().any(on);
        let (head, unfolded) = theme::folder_row(ui, "credentials", "Logins", any.then_some(true), false);
        d.menus |= theme::menu(&head, |ui| {
            if theme::menu_item(ui, "New login") {
                d.actions.push(Action::NewCredential);
            }
        });
        if !unfolded {
            return;
        }
        if self.store.credentials.is_empty() {
            theme::note(ui, |ui| {
                theme::small(ui, "Shared logins you can reuse across many sessions.");
                if theme::button(ui, Kind::Normal, "New login").clicked() {
                    d.actions.push(Action::NewCredential);
                }
            });
        }
        for c in &self.store.credentials {
            let e = Entry { name: &c.name, state: &c.username, chosen: on(c), ..Entry::default() };
            let mut r = theme::entry(ui, Id::new(("cred", &c.id)), &e);
            if !c.username.is_empty() {
                r = r.on_hover_text(&c.username);
            }
            if r.clicked() {
                d.actions.push(Action::Select(Selection::Credential(c.id.clone())));
            }
            d.menus |= theme::menu(&r, |ui| {
                if theme::menu_item(ui, "Edit") {
                    d.actions.push(Action::Select(Selection::Credential(c.id.clone())));
                }
                if theme::menu_item(ui, "New session with this login") {
                    d.actions.push(Action::EditNew(Session { name: String::new(), credential_id: Some(c.id.clone()), ..Session::default() }));
                }
                theme::menu_line(ui);
                if theme::menu_item(ui, "Delete…") {
                    d.actions.push(Action::AskDeleteCredential(c.id.clone()));
                }
            });
        }
    }

    // ---------- the overview ----------

    /// Rows of the same kind as in the list, on the page beside it.
    pub(super) fn home_rows(&mut self, ui: &mut egui::Ui, sessions: &[Session], actions: &mut Vec<Action>) {
        let mut d = Drawn { actions, rows: vec![], zones: vec![], folders: vec![], rename: None, click: None, drag: None, menus: false };
        for s in sessions {
            self.session_row(ui, s, "home", &mut d);
        }
        let click = d.click.take();
        self.menu_open |= d.menus;
        if let Some(c) = click {
            // One click only marks it here: the page would go away otherwise.
            if c.twice {
                self.clicked(c, &[], actions);
            } else if self.is_live(&c.id) {
                actions.push(Action::Show(c.id));
            }
        }
    }

    // ---------- the mouse and the keyboard ----------

    fn after_list(&mut self, ui: &mut egui::Ui, mut d: Drawn) {
        let ctx = ui.ctx().clone();
        self.menu_open |= d.menus;
        self.list.rename = d.rename.take();
        self.list.marked.retain(|id| self.store.sessions.iter().any(|s| s.id == *id));
        if ctx.input(|i| i.pointer.any_pressed()) {
            self.list.keys = false;
        }
        if let Some(c) = d.click.take() {
            self.clicked(c, &d.rows, d.actions);
        }
        if let Some(id) = d.drag.take() {
            self.list.drag = Some(self.targets(&id));
        }
        self.dragging(ui, &d.zones, d.actions);
        if !d.menus && !self.asking() {
            self.list_keys(&ctx, &d.rows, d.actions);
        }
        if let Some(id) = self.list.focus_next.take() {
            ctx.memory_mut(|m| m.request_focus(id));
        }
    }

    fn clicked(&mut self, c: Click, rows: &[(Id, Row)], actions: &mut Vec<Action>) {
        let tab = self.tab_of(&c.id);
        if c.modifiers.command {
            if self.list.marked.is_empty() {
                if let Selection::Session(first) = &self.selection {
                    self.list.marked.insert(first.clone());
                }
            }
            if !self.list.marked.remove(&c.id) {
                self.list.marked.insert(c.id.clone());
            }
            self.list.anchor = Some(c.id);
            return self.marks_changed(actions);
        }
        if c.modifiers.shift {
            let from = self.list.anchor.clone().or_else(|| match &self.selection {
                Selection::Session(id) => Some(id.clone()),
                _ => None,
            });
            return self.mark_to(from, &c.id, rows, actions);
        }
        if c.twice {
            let front = self.list.was_front.as_deref() == Some(&c.id);
            match double(self.status_of(&c.id).as_ref(), front, self.store.settings.double_click_ends) {
                Double::Start => actions.extend(self.store.session(&c.id).map(|s| Action::Connect(s.clone()))),
                Double::GoTo => actions.push(Action::Show(c.id)),
                Double::End => actions.push(Action::End(c.id)),
                Double::Nothing => {}
            }
            return;
        }
        self.list.marked.clear();
        self.list.anchor = Some(c.id.clone());
        self.list.was_front = (tab.is_some() && self.active_tab == tab).then(|| c.id.clone());
        actions.push(if tab.is_some() { Action::Show(c.id) } else { Action::Select(Selection::Session(c.id)) });
    }

    /// Marks everything between two rows.
    fn mark_to(&mut self, from: Option<String>, to: &str, rows: &[(Id, Row)], actions: &mut Vec<Action>) {
        let ids: Vec<&String> = rows.iter().filter_map(|(_, r)| if let Row::Session(id) = r { Some(id) } else { None }).collect();
        let at = |id: &str| ids.iter().rposition(|x| *x == id);
        let from = from.unwrap_or_else(|| to.to_string());
        if let (Some(a), Some(b)) = (at(&from), at(to)) {
            self.list.marked = ids[a.min(b)..=a.max(b)].iter().map(|id| (*id).clone()).collect();
            self.list.anchor = Some(from);
            self.marks_changed(actions);
        }
    }

    /// One marked session is just the chosen one.
    fn marks_changed(&mut self, actions: &mut Vec<Action>) {
        if self.list.marked.len() > 1 {
            actions.push(Action::Select(Selection::None));
        } else if let Some(id) = self.list.marked.pop_first() {
            actions.push(Action::Select(Selection::Session(id)));
        }
    }

    fn dragging(&mut self, ui: &mut egui::Ui, zones: &[(String, egui::Rect)], actions: &mut Vec<Action>) {
        let Some(ids) = self.list.drag.clone() else { return };
        let ctx = ui.ctx().clone();
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.list.drag = None;
            return;
        }
        let area = ui.clip_rect();
        let at = ctx.pointer_latest_pos().filter(|p| area.contains(*p));
        let over = at.and_then(|p| zones.iter().find(|(_, r)| r.y_range().contains(p.y)));
        let over = over.filter(|(g, _)| ids.iter().any(|id| self.store.session(id).is_some_and(|s| s.group != *g)));
        if !ctx.input(|i| i.pointer.any_down()) {
            self.list.drag = None;
            actions.extend(over.map(|(g, _)| Action::Move(ids, g.clone())));
            return;
        }
        if let Some((_, r)) = over {
            theme::drop_mark(ui, *r);
        }
        if let Some(p) = at {
            theme::drag_label(&ctx, p, named(&self.store, &ids).trim_matches('"'));
            let edge = 28.0;
            let step = if p.y < area.top() + edge { 8.0 } else if p.y > area.bottom() - edge { -8.0 } else { 0.0 };
            if step != 0.0 {
                ui.scroll_with_delta(egui::vec2(0.0, step));
                ctx.request_repaint();
            }
        }
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    }

    fn list_keys(&mut self, ctx: &egui::Context, rows: &[(Id, Row)], actions: &mut Vec<Action>) {
        let focused = ctx.memory(|m| m.focused());
        let Some(at) = rows.iter().position(|(id, _)| Some(*id) == focused) else { return };
        let (id, row) = &rows[at];
        // The arrows are for the list, not for egui's own idea of the next thing.
        ctx.memory_mut(|m| m.set_focus_lock_filter(*id, egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() }));
        let key = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        let extend = key(Modifiers::SHIFT, Key::ArrowUp).then_some(-1).or(key(Modifiers::SHIFT, Key::ArrowDown).then_some(1));
        let step = extend.or(key(Modifiers::NONE, Key::ArrowUp).then_some(-1)).or(key(Modifiers::NONE, Key::ArrowDown).then_some(1));
        let to = match step {
            Some(n) => at.checked_add_signed(n),
            None if key(Modifiers::NONE, Key::Home) => Some(0),
            None if key(Modifiers::NONE, Key::End) => Some(rows.len() - 1),
            None => None,
        };
        if let Some((next, r)) = to.and_then(|n| rows.get(n)) {
            self.list.keys = true;
            self.list.focus_next = Some(*next);
            match (r, row) {
                (Row::Session(b), _) if extend.is_some() => {
                    let from = self.list.anchor.clone().or_else(|| if let Row::Session(a) = row { Some(a.clone()) } else { None });
                    self.mark_to(from, b, rows, actions);
                }
                (Row::Session(b), _) if self.list.marked.is_empty() => self.list.anchor = Some(b.clone()),
                _ => {}
            }
            return;
        }
        match row {
            Row::Folder(name) => {
                let open = !self.store.folder(name).is_some_and(|f| f.closed);
                if key(Modifiers::NONE, Key::ArrowLeft) && open || key(Modifiers::NONE, Key::ArrowRight) && !open {
                    self.list.keys = true;
                    actions.push(Action::Fold(name.clone(), open));
                } else if !name.is_empty() && key(Modifiers::NONE, Key::F2) {
                    actions.push(Action::Rename(row.clone()));
                } else if !name.is_empty() && key(Modifiers::NONE, Key::Delete) {
                    actions.push(Action::DeleteFolder(name.clone()));
                }
            }
            Row::Session(sid) => {
                let delete = key(Modifiers::NONE, Key::Delete) || cfg!(target_os = "macos") && key(Modifiers::COMMAND, Key::Backspace);
                if key(Modifiers::NONE, Key::ArrowLeft) {
                    let head = rows[..at].iter().rev().find(|(_, r)| matches!(r, Row::Folder(_)));
                    self.list.keys = true;
                    self.list.focus_next = head.map(|(id, _)| *id);
                } else if key(Modifiers::NONE, Key::F2) {
                    actions.push(Action::Rename(row.clone()));
                } else if key(Modifiers::COMMAND, Key::E) {
                    actions.push(Action::Edit(sid.clone()));
                } else if delete {
                    actions.push(Action::Delete(self.targets(sid)));
                } else if key(Modifiers::COMMAND, Key::A) {
                    self.list.marked = rows.iter().filter_map(|(_, r)| if let Row::Session(id) = r { Some(id.clone()) } else { None }).collect();
                    self.marks_changed(actions);
                } else if !self.list.marked.is_empty() && key(Modifiers::NONE, Key::Escape) {
                    self.list.marked.clear();
                }
            }
        }
    }

    /// The arrow down from the search box goes into the list.
    pub(super) fn enter_list(&mut self) {
        let q = self.search.trim().to_lowercase();
        let mut found: Vec<&Session> = self.store.sessions.iter().filter(|s| found_by(s, &q)).collect();
        found.sort_by_key(|s| (s.group.is_empty(), s.group.to_lowercase(), s.name.to_lowercase()));
        let open = |s: &&&Session| !q.is_empty() || !self.store.folder(&s.group).is_some_and(|f| f.closed);
        if let Some(s) = found.iter().find(open) {
            self.list.focus_next = Some(row_id(&Row::Session(s.id.clone())));
            self.list.keys = true;
        }
    }

    // ---------- doing it ----------

    /// Says what happened, with a button that takes it back.
    pub(super) fn offer(&mut self, msg: impl Into<String>, undo: Undo) {
        self.info(msg);
        self.list.undo = Some(undo);
    }

    /// Ends a session that was double-clicked while it was on screen. Asks
    /// first only where that stops running programs.
    pub(super) fn end(&mut self, id: String) {
        let Some(t) = self.tab_of(&id).map(|i| &self.tabs[i]) else { return };
        let stops = t.session.protocol == Protocol::Ssh && t.session.ssh.tmux_session.trim().is_empty() && matches!(t.inner.status(), TabStatus::Connected);
        if stops {
            self.list.ask = Some(Ask::End(id));
        } else {
            self.disconnect_all(&[id]);
        }
    }

    pub(super) fn disconnect_all(&mut self, ids: &[String]) {
        let mut ended = Vec::new();
        for id in ids {
            if let Some(i) = self.tab_of(id) {
                let login = self.list.with.get(id).cloned();
                let live = self.is_live(id);
                if live {
                    ended.push((self.tabs[i].session.clone(), login));
                }
                self.close_tab(i);
            }
        }
        let msg = match ended.as_slice() {
            [] => return,
            [(s, _)] => format!("Disconnected \"{}\".", s.name),
            many => format!("Disconnected {} sessions.", many.len()),
        };
        self.offer(msg, Undo::Connect(ended));
    }

    pub(super) fn connect_many(&mut self, ids: Vec<String>, sure: bool) {
        let ids = self.sorted(ids.iter());
        if ids.len() > MANY && !sure {
            self.list.ask = Some(Ask::Connect(ids));
            return;
        }
        let list: Vec<Session> = ids.iter().filter(|id| !self.is_live(id)).filter_map(|id| self.store.session(id).cloned()).collect();
        self.list.marked.clear();
        self.queue.extend(list);
    }

    fn places(&self) -> Undo {
        let list = self.store.sessions.iter().map(|s| Place { id: s.id.clone(), group: s.group.clone(), folder_login: s.folder_login, credential_id: s.credential_id.clone() });
        Undo::Places(list.collect(), self.store.folders.clone())
    }

    /// The editor and open tabs have copies of a session.
    fn update_copies(&mut self) {
        let copies = self.edit_session.iter_mut().chain(self.tabs.iter_mut().map(|t| &mut t.session));
        for c in copies {
            if let Some(s) = self.store.sessions.iter().find(|s| s.id == c.id) {
                put(c, s);
            }
        }
    }

    pub(super) fn move_sessions(&mut self, ids: &[String], group: &str) {
        let before = self.places();
        let mut login = None;
        for id in ids {
            let Some(old) = self.store.session(id).cloned() else { continue };
            let signs_in = |st: &Store, s: &Session| st.login_of(s).map(|c| c.name.clone());
            let was = signs_in(&self.store, &old);
            if !old.group.is_empty() {
                self.store.folder_mut(&old.group); // it stays, even empty
            }
            let Some(s) = self.store.sessions.iter_mut().find(|s| s.id == *id) else { continue };
            s.group = group.to_string();
            let s = s.clone();
            let now = signs_in(&self.store, &s);
            if was != now {
                login = Some(now);
            }
        }
        if !group.is_empty() {
            self.store.folder_mut(group).closed = false;
        }
        self.update_copies();
        if self.save_store() {
            let what = named(&self.store, ids);
            let to = if group.is_empty() { format!("Moved {what} out of its folder.") } else { format!("Moved {what} to \"{group}\".") };
            let login = match login {
                Some(Some(name)) => format!(" The login is now \"{name}\"."),
                Some(None) => " The old folder's login no longer applies.".into(),
                None => String::new(),
            };
            self.offer(format!("{to}{login}"), before);
        }
    }

    /// A new folder, ready to be named, with these sessions in it.
    pub(super) fn new_folder(&mut self, ids: &[String]) {
        let name = new_name(&self.store.folder_names(), "New folder");
        self.store.folder_mut(&name);
        if ids.is_empty() {
            self.save_store();
        } else {
            self.move_sessions(ids, &name);
        }
        self.start_rename(Row::Folder(name));
    }

    pub(super) fn start_rename(&mut self, row: Row) {
        self.show_tree = true;
        let text = match &row {
            Row::Folder(name) => name.clone(),
            Row::Session(id) => {
                let Some(s) = self.store.session(id).cloned() else { return };
                if !found_by(&s, &self.search.trim().to_lowercase()) {
                    self.search.clear();
                }
                self.store.folder_mut(&s.group).closed = false;
                self.edit_session.as_ref().filter(|e| e.id == *id).map_or(s.name, |e| e.name.clone())
            }
        };
        self.list.rename = Some(Rename { row, old: text.clone(), text, ready: false, by_key: false });
    }

    pub(super) fn renamed(&mut self, r: Rename) {
        let name = r.text.trim().to_string();
        self.list.focus_next = r.by_key.then(|| row_id(&r.row));
        match r.row {
            _ if name == r.old => {}
            Row::Session(id) => {
                let Some(s) = self.store.sessions.iter_mut().find(|s| s.id == id) else { return };
                s.name = name;
                if let Some(e) = self.edit_session.as_mut().filter(|e| e.id == id) {
                    e.name.clone_from(&s.name);
                }
                for t in self.tabs.iter_mut().filter(|t| t.session.id == id) {
                    t.session.name.clone_from(&s.name);
                }
                self.save_store();
            }
            Row::Folder(old) => {
                let before = self.places();
                self.list.focus_next = r.by_key.then(|| row_id(&Row::Folder(name.clone())));
                let merged = self.store.folder_names().contains(&name);
                let ids: Vec<String> = self.store.sessions.iter().filter(|s| s.group == old).map(|s| s.id.clone()).collect();
                if merged {
                    self.keep_login(&old, &name);
                    self.store.folders.retain(|f| f.name != old);
                } else {
                    self.store.folder_mut(&old).name.clone_from(&name);
                }
                for s in self.store.sessions.iter_mut().filter(|s| ids.contains(&s.id)) {
                    s.group.clone_from(&name);
                }
                self.update_copies();
                if self.save_store() {
                    self.offer(if merged { format!("Put everything from \"{old}\" into \"{name}\".") } else { format!("Renamed to \"{name}\".") }, before);
                }
            }
        }
    }

    /// Sessions that use a folder's login get it as their own when the folder
    /// goes away: a password never goes to other computers than before.
    fn keep_login(&mut self, folder: &str, to: &str) {
        let login = self.store.folder(folder).and_then(|f| f.credential_id.clone());
        if self.store.folder(to).is_some_and(|f| f.credential_id == login) {
            return;
        }
        for s in self.store.sessions.iter_mut().filter(|s| s.group == folder && s.folder_login) {
            s.folder_login = false;
            if login.is_some() {
                s.credential_id.clone_from(&login);
            }
        }
    }

    /// The sessions stay, without a folder.
    pub(super) fn delete_folder(&mut self, name: &str) {
        let before = self.places();
        self.keep_login(name, "");
        let mut n = 0;
        for s in self.store.sessions.iter_mut().filter(|s| s.group == name) {
            s.group.clear();
            n += 1;
        }
        self.store.folders.retain(|f| f.name != name);
        self.update_copies();
        if self.save_store() {
            let kept = match n {
                0 => String::new(),
                1 => " Its session is still here, without a folder.".into(),
                n => format!(" Its {n} sessions are still here, without a folder."),
            };
            self.offer(format!("Deleted the folder \"{name}\".{kept}"), before);
        }
    }

    pub(super) fn fold(&mut self, name: &str, closed: bool) {
        self.store.folder_mut(name).closed = closed;
        self.save_store();
    }

    pub(super) fn favorite(&mut self, ids: &[String], on: bool) {
        for s in self.store.sessions.iter_mut().filter(|s| ids.contains(&s.id)) {
            s.favorite = on;
        }
        self.update_copies();
        self.save_store();
    }

    /// Without `all`, only sessions that have no login of their own take it.
    pub(super) fn folder_login(&mut self, name: &str, credential: Option<String>, all: bool) {
        let before = self.places();
        if !all {
            self.store.folder_mut(name).credential_id.clone_from(&credential);
        }
        let login = self.store.folder_credential(name).map(|c| c.name.clone());
        let bare: Vec<String> = self.store.sessions.iter().filter(|s| s.group == name && s.credential_id.is_none() && s.username.is_empty()).map(|s| s.id.clone()).collect();
        let bare: Vec<String> = bare.into_iter().filter(|id| !self.has_password(&secrets::session_key(id))).collect();
        let mut n = 0;
        for s in self.store.sessions.iter_mut().filter(|s| s.group == name && s.protocol != Protocol::CloudPc) {
            s.folder_login = login.is_some() && (all || s.folder_login || bare.contains(&s.id));
            n += usize::from(s.folder_login);
        }
        self.update_copies();
        if self.save_store() {
            let msg = match login {
                Some(login) if n == 1 => format!("1 session in \"{name}\" signs in with \"{login}\"."),
                Some(login) => format!("{n} sessions in \"{name}\" sign in with \"{login}\". New ones there do too."),
                None => format!("\"{name}\" has no login of its own any more."),
            };
            self.offer(msg, before);
        }
    }

    /// Copies the password too, and lets you type the new name at once.
    pub(super) fn duplicate(&mut self, id: &str) {
        self.autosave(); // copy what is in the editor
        let Some(orig) = self.store.session(id).cloned() else { return };
        let names: Vec<String> = self.store.sessions.iter().map(|s| s.name.clone()).collect();
        let copy = Session { id: store::new_id(), name: new_name(&names, &format!("{} (copy)", orig.name)), favorite: false, ..orig };
        self.store.sessions.push(copy.clone());
        if !self.save_store() {
            return;
        }
        if let Err(e) = keep(&copy.id, saved(id)) {
            self.error(format!("The copy has no saved password: {e:#}"));
        }
        self.active_tab = None;
        self.select(Selection::Session(copy.id.clone()));
        self.start_rename(Row::Session(copy.id));
    }

    /// Deletes at once, as it can be undone; asks if something is connected.
    pub(super) fn delete_sessions(&mut self, ids: Vec<String>, sure: bool) {
        if !sure && ids.iter().any(|id| self.is_live(id)) {
            self.list.ask = Some(Ask::Delete(ids));
            return;
        }
        let mut gone = Vec::new();
        let mut failed = false;
        for id in &ids {
            let Some(s) = self.store.session(id).cloned() else { continue };
            let secret = saved(id);
            if let Some(i) = self.tab_of(id) {
                self.close_tab(i);
            }
            if self.prompt.as_ref().is_some_and(|p| p.session.id == *id) {
                self.prompt = None; // or it would still connect
            }
            // Without the session there would be no way left to remove it.
            if !self.forget_password(&secrets::session_key(id)) || !self.forget_password(&secrets::session_ssh_key(id)) {
                failed = true;
                break;
            }
            #[cfg(any(windows, target_os = "macos"))]
            crate::cloudpc::forget_deleted(id);
            audit::log("session.deleted", &format!("session={id}"));
            if !s.group.is_empty() {
                self.store.folder_mut(&s.group); // it stays, even empty
            }
            self.store.sessions.retain(|x| x.id != *id);
            if self.edit_session.as_ref().is_some_and(|e| e.id == *id) {
                self.edit_session = None; // nothing left to save
            }
            gone.push((s, secret));
        }
        self.list.marked.clear();
        if gone.is_empty() {
            return;
        }
        let saved = self.save_store();
        if self.edit_session.is_none() && matches!(self.selection, Selection::Session(_)) {
            self.select(Selection::None);
        }
        if saved && !failed {
            let what = if let [(s, _)] = gone.as_slice() { format!("\"{}\"", s.name) } else { format!("{} sessions", gone.len()) };
            self.offer(format!("Deleted {what}."), Undo::Restore(gone));
        }
    }

    pub(super) fn undo(&mut self) {
        let Some(undo) = self.list.undo.take() else { return };
        self.status = Default::default();
        match undo {
            Undo::Connect(mut list) if list.len() == 1 => {
                let (s, login) = list.remove(0);
                match login {
                    Some(c) => self.connect_as(s, c),
                    None => self.connect(s),
                }
            }
            Undo::Connect(list) => self.connect_many(list.into_iter().map(|(s, _)| s.id).collect(), true),
            Undo::Restore(list) => {
                let mut lost = None;
                let one = list.first().filter(|_| list.len() == 1).map(|(s, _)| s.id.clone());
                for (mut s, secret) in list {
                    if self.store.session(&s.id).is_some() {
                        continue; // brought back on another device
                    }
                    audit::log("session.restored", &format!("session={}", s.id));
                    if s.protocol == Protocol::CloudPc {
                        s.id = store::new_id(); // its old sign-in is being removed
                    }
                    for key in secrets_of(&s.id) {
                        self.pw_cache.remove(&key);
                    }
                    if let Err(e) = keep(&s.id, secret) {
                        lost = Some(e);
                    }
                    self.store.sessions.push(s);
                }
                if self.save_store() {
                    match lost {
                        Some(e) => self.error(format!("Restored, but not the saved password: {e:#}")),
                        None => self.info("Restored."),
                    }
                }
                if let Some(id) = one.filter(|id| self.active_tab.is_none() && self.store.session(id).is_some()) {
                    self.select(Selection::Session(id));
                }
            }
            Undo::Places(places, folders) => {
                self.store.folders = folders;
                for p in places {
                    if let Some(s) = self.store.sessions.iter_mut().find(|s| s.id == p.id) {
                        (s.group, s.folder_login, s.credential_id) = (p.group, p.folder_login, p.credential_id);
                    }
                }
                self.update_copies();
                if self.save_store() {
                    self.info("Put back.");
                }
            }
            Undo::New(s, password) => {
                self.apply(Action::EditNew(*s));
                self.pw_buffer.push_str(&password);
            }
        }
    }

    /// Forgets the key a session's computer is known by.
    fn forget_key(&mut self, id: &str, connect: bool) {
        let open = self.tab_of(id);
        let Some(s) = self.store.session(id).or_else(|| open.map(|i| &self.tabs[i].session)).cloned() else { return };
        match crate::known::forget(&s) {
            Err(e) => self.error(format!("The key of \"{}\" is still remembered: {e:#}", s.name)),
            Ok(_) if connect => {
                if let Some(i) = open {
                    self.reconnect_tab(i, false);
                }
            }
            Ok(true) => self.info(format!("Forgot the key of \"{}\". You are asked the next time you connect.", s.name)),
            Ok(false) => self.info(format!("No key of \"{}\" is remembered. You are asked the next time you connect.", s.name)),
        }
    }

    pub(super) fn ask_window(&mut self, ctx: &egui::Context) {
        let Some(ask) = &self.list.ask else { return };
        let running = |ids: &[String]| ids.iter().filter(|id| self.is_live(id)).count();
        let (title, text, yes) = match ask {
            Ask::End(id) => (format!("Disconnect {}?", named(&self.store, std::slice::from_ref(id))), "Programs that still run in this terminal stop. A tmux session in its options keeps them running.".to_string(), "Disconnect"),
            Ask::Delete(ids) if ids.len() == 1 => (format!("Delete {}?", named(&self.store, ids)), "It is connected now, and will be disconnected.".into(), "Delete"),
            Ask::Delete(ids) => (format!("Delete {}?", named(&self.store, ids)), format!("{} of them are connected now, and will be disconnected.", running(ids)), "Delete"),
            Ask::Forget(id, changed) => {
                let name = named(&self.store, std::slice::from_ref(id));
                let next = "you are asked whether you trust this computer. Compare the fingerprint if you can.";
                if *changed {
                    let text = format!("{name} showed another key than last time. That is normal after a reinstall. It can also mean that someone answers in its place, who could then get your password. Go on only if you know why it changed: {next}");
                    ("This computer's key has changed".to_string(), text, "Forget the old key and connect")
                } else {
                    (format!("Forget the key of {name}?"), format!("The next time you connect, {next} Your password stays saved."), "Forget")
                }
            }
            Ask::Connect(ids) => (format!("Connect {} sessions?", ids.len()), "They open one after the other.".into(), "Connect"),
        };
        let (ok, cancel) = theme::dialog(ctx, &title, 360.0, |ui| {
            theme::wrap(ui);
            theme::quiet(ui, text);
            ui.add_space(10.0);
            let (ok, cancel) = theme::answers(ui, yes, true);
            // Not by Enter alone where it could give a password away.
            (ok || (!matches!(ask, Ask::Forget(..)) && ui.input(|i| i.key_pressed(Key::Enter))), cancel)
        });
        if !ok && !cancel {
            return;
        }
        let ask = self.list.ask.take();
        if cancel {
            return;
        }
        match ask {
            Some(Ask::End(id)) => self.disconnect_all(&[id]),
            Some(Ask::Delete(ids)) => self.delete_sessions(ids, true),
            Some(Ask::Connect(ids)) => self.connect_many(ids, true),
            Some(Ask::Forget(id, connect)) => self.forget_key(&id, connect),
            None => {}
        }
    }
}

/// A name being typed in the list. Enter or a click elsewhere keeps it, Escape
/// doesn't.
fn rename_row(ui: &mut egui::Ui, d: &mut Drawn) {
    let Some(mut n) = d.rename.take() else { return };
    let id = Id::new("rename in the list");
    let r = theme::rename_box(ui, id, &mut n.text);
    if !std::mem::replace(&mut n.ready, true) {
        r.request_focus();
        r.scroll_to_me(None);
        if let Some(mut s) = egui::TextEdit::load_state(ui.ctx(), id) {
            let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n.text.chars().count()));
            s.cursor.set_char_range(Some(all));
            s.store(ui.ctx(), id);
        }
    }
    if !r.lost_focus() {
        d.rename = Some(n);
        return;
    }
    let (enter, escape) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
    if escape || n.text.trim().is_empty() {
        n.text.clone_from(&n.old);
    }
    n.by_key = enter || escape;
    d.actions.push(Action::Renamed(n));
}

/// An address as people type or paste it: "me@host:2222", "ssh host",
/// "rdp://host", "[fe80::1]:22".
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Typed {
    pub protocol: Option<Protocol>,
    pub user: String,
    pub host: String,
    pub port: Option<u16>,
    /// It can't be the name of something else: it has a dot, a port...
    pub sure: bool,
}

impl Typed {
    /// `None`: that can't be an address.
    pub fn parse(text: &str) -> Option<Typed> {
        let mut rest = text.trim();
        let mut protocol = None;
        for (word, p) in [("ssh", Protocol::Ssh), ("rdp", Protocol::Rdp), ("vnc", Protocol::Vnc)] {
            let after = rest.get(..word.len()).filter(|w| w.eq_ignore_ascii_case(word)).map(|_| &rest[word.len()..]);
            if let Some(r) = after.and_then(|r| r.strip_prefix("://").or_else(|| r.strip_prefix(' '))) {
                (protocol, rest) = (Some(p), r.trim().trim_end_matches('/'));
                break;
            }
        }
        let (user, place) = rest.rsplit_once('@').unwrap_or(("", rest));
        // A password in a link is left out: it doesn't belong there.
        let user = user.split(':').next().unwrap_or_default();
        let (host, port) = super::host_port(place, 0);
        let odd = |c: char| c.is_whitespace() || c.is_control() || "\"'`;|&<>$(){}/\\@,?".contains(c);
        if host.is_empty() || host.starts_with('-') || host.contains(odd) || user.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return None;
        }
        let sure = protocol.is_some() || port != 0 || !user.is_empty() || host.contains(['.', ':']);
        Some(Typed { protocol, user: user.into(), host, port: (port != 0).then_some(port), sure })
    }

    /// The way to connect that fits best; `usual` if nothing tells.
    pub fn protocol(&self, usual: Protocol) -> Protocol {
        self.protocol.unwrap_or(match self.port {
            Some(22 | 2222) => Protocol::Ssh,
            Some(3389) => Protocol::Rdp,
            Some(5900..=5909) => Protocol::Vnc,
            _ if !self.user.is_empty() && !self.user.contains('\\') => Protocol::Ssh,
            _ => usual,
        })
    }

    pub fn session(&self, usual: Protocol) -> Session {
        let protocol = self.protocol(usual);
        Session { name: self.host.clone(), host: self.host.clone(), port: self.port.unwrap_or(protocol.default_port()), username: self.user.clone(), protocol, ..Session::default() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_double_click_only_ends_what_was_on_screen() {
        let on = TabStatus::Connected;
        assert_eq!(double(None, false, true), Double::Start);
        assert_eq!(double(Some(&TabStatus::Closed(None)), true, true), Double::Start);
        assert_eq!(double(Some(&on), false, true), Double::GoTo);
        assert_eq!(double(Some(&on), true, true), Double::End);
        assert_eq!(double(Some(&on), true, false), Double::Nothing);
        assert_eq!(double(Some(&TabStatus::Reconnecting("x".into())), true, true), Double::End);
    }

    #[test]
    fn addresses_are_understood_as_people_type_them() {
        let t = |s: &str| Typed::parse(s).map(|t| (t.protocol(Protocol::Rdp), t.user.clone(), t.host.clone(), t.port, t.sure));
        let is = |p, user: &str, host: &str, port, sure| Some((p, user.to_string(), host.to_string(), port, sure));
        assert_eq!(t(" nas "), is(Protocol::Rdp, "", "nas", None, false));
        assert_eq!(t("nas.local"), is(Protocol::Rdp, "", "nas.local", None, true));
        assert_eq!(t("me@nas:2222"), is(Protocol::Ssh, "me", "nas", Some(2222), true));
        assert_eq!(t("ssh me@nas"), is(Protocol::Ssh, "me", "nas", None, true));
        assert_eq!(t("RDP://nas:3390/"), is(Protocol::Rdp, "", "nas", Some(3390), true));
        assert_eq!(t("vnc://me:secret@nas"), is(Protocol::Vnc, "me", "nas", None, true));
        assert_eq!(t("nas:5901"), is(Protocol::Vnc, "", "nas", Some(5901), true));
        assert_eq!(t("[fe80::1]:22"), is(Protocol::Ssh, "", "fe80::1", Some(22), true));
        assert_eq!(t("corp\\me@pc"), is(Protocol::Rdp, "corp\\me", "pc", None, true));
        for no in ["", "Office PC", "-oProxyCommand=x", "a;b", "http://x.example"] {
            assert_eq!(t(no), None, "{no}");
        }
    }

    #[test]
    fn a_new_name_is_free() {
        let taken = ["New folder".to_string(), "new folder 2".into()];
        assert_eq!(new_name(&taken, "New folder"), "New folder 3");
        assert_eq!(new_name(&taken, "Office"), "Office");
    }
}
