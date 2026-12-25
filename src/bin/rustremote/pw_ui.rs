//! Password managers on screen: the list to pick a login from, how it goes
//! while one is being fetched, and their settings. What happens with a login
//! once it is there is decided in `app/logins.rs`.

use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align2, FontId, Id, Key, Modifiers, Sense};
use rustremote::pw::{self, Config, Item, Job, Kind, Link, Login, Manager, Problem, Secret, Want};

use crate::secrets;
use crate::theme::{self, Button, Kind as Look};

/// The KeePass file's own password, if the user wants it kept in the vault.
pub const KEEPASS_KEY: &str = "keepass:file";
/// The names of logins are asked for again after this long.
const FRESH: Duration = Duration::from_secs(600);
/// More than this is no help in a list, and no real vault has it.
const MOST: usize = 20_000;
/// Lines of the list that show at once.
const LINES: f32 = 7.0;

pub const OFF: &str = "Your organization has turned password managers off.";

/// Tests never reach the real 1Password of whoever runs them.
fn manager(c: &Config, kind: Kind) -> Option<Manager> {
    c.manager(kind).filter(|_| !(cfg!(test) && kind == Kind::OnePassword))
}

/// What one password manager has told so far.
#[derive(Default)]
enum List {
    #[default]
    NotAsked,
    Busy(Job<Vec<Item>>),
    Ready(Vec<Item>, Instant),
    Failed(Problem),
    /// Needs its password; why, if one was tried.
    Locked(Option<&'static str>),
}

struct Source {
    kind: Kind,
    /// The settings it was made for.
    config: Config,
    manager: Manager,
    list: List,
    password: Secret,
    shown: bool,
    remember: bool,
    /// The kept password is being tried.
    kept: bool,
}

impl Source {
    fn start(&mut self, ctx: &egui::Context, password: Option<Secret>) {
        let ctx = ctx.clone();
        self.list = List::Busy(self.manager.start(pw::PATIENCE, move || ctx.request_repaint(), move |p, stop| {
            if let Some(password) = password {
                p.unlock(&password, stop)?;
            }
            p.list(stop)
        }));
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let List::Busy(job) = &self.list else { return };
        let Some(r) = job.poll() else { return ctx.request_repaint_after(Duration::from_millis(200)) };
        let kept = std::mem::take(&mut self.kept);
        self.list = match r {
            Ok(mut items) => {
                items.truncate(MOST);
                if std::mem::take(&mut self.remember) && !self.password.is_empty() {
                    let _ = secrets::set(KEEPASS_KEY, &self.password);
                }
                self.password = Secret::default();
                List::Ready(items, Instant::now())
            }
            Err(Problem::Locked) => match secrets::get(KEEPASS_KEY).filter(|_| self.kind == Kind::KeePass) {
                Some(p) => {
                    self.kept = true;
                    return self.start(ctx, Some(p.into()));
                }
                None => List::Locked(None),
            },
            Err(Problem::WrongPassword) if kept => List::Locked(Some("The kept password doesn't open this file any more.")),
            Err(Problem::WrongPassword) => List::Locked(Some("That password or key file isn't right.")),
            Err(p) => List::Failed(p),
        };
    }

    /// What it is doing, and the question for its password if it needs one.
    fn show(&mut self, ui: &mut egui::Ui) {
        let name = self.kind.name();
        match &self.list {
            List::NotAsked => {
                if theme::button(ui, Look::Quiet, &format!("Show logins from {name}")).clicked() {
                    self.start(ui.ctx(), None);
                }
            }
            List::Ready(_, at) if at.elapsed() > FRESH => self.start(ui.ctx(), None),
            List::Ready(..) => {}
            List::Busy(_) => {
                theme::working(ui, waiting(self.kind));
                if theme::button(ui, Look::Quiet, "Stop").clicked() {
                    self.list = List::NotAsked;
                }
            }
            List::Failed(p) => {
                theme::result(ui, p.text(self.kind), true);
                if theme::button(ui, Look::Quiet, "Try again").clicked() {
                    self.start(ui.ctx(), None);
                }
            }
            List::Locked(why) => {
                let why = *why;
                theme::above(ui, &format!("Password of your {name} file"));
                let r = theme::password(ui, &mut self.password, "KeePass password", "", f32::INFINITY, &mut self.shown);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if let Some(why) = why {
                    theme::result(ui, why, true);
                }
                if !rustremote::policy::get().no_saved_passwords {
                    theme::check(ui, &mut self.remember, "Keep it in the encrypted vault");
                }
                if theme::button(ui, Look::Normal, "Unlock").clicked() || enter {
                    self.start(ui.ctx(), Some(self.password.clone()));
                }
            }
        }
    }

    fn items(&self) -> &[Item] {
        match &self.list {
            List::Ready(items, _) => items,
            _ => &[],
        }
    }
}

fn waiting(kind: Kind) -> &'static str {
    match kind {
        Kind::OnePassword => "Waiting for 1Password. Approve it there if it asks.",
        Kind::KeePass => "Opening the KeePass file…",
    }
}

/// The password managers in use.
#[derive(Default)]
pub struct Managers {
    sources: Vec<Source>,
    /// Turned off by the organization.
    pub off: bool,
}

impl Managers {
    pub fn new() -> Self {
        Self { off: rustremote::policy::get().no_password_managers, ..Default::default() }
    }

    /// Follows the settings. Changed ones start over, locked.
    pub fn configure(&mut self, config: &Config) {
        let off = self.off;
        let on = |k: Kind| !off && config.on(k);
        self.sources.retain(|s| {
            let keep = on(s.kind) && s.config.same(config, s.kind);
            if !keep {
                s.manager.lock();
            }
            keep
        });
        for kind in [Kind::OnePassword, Kind::KeePass] {
            if on(kind) && !self.sources.iter().any(|s| s.kind == kind) {
                if let Some(m) = manager(config, kind) {
                    self.add(kind, config.clone(), m);
                }
            }
        }
    }

    pub fn add(&mut self, kind: Kind, config: Config, manager: Manager) {
        self.sources.push(Source { kind, config, manager, list: List::NotAsked, password: Default::default(), shown: false, remember: false, kept: false });
    }

    pub fn any(&self) -> bool {
        !self.sources.is_empty()
    }

    /// Everything opened or listed is forgotten.
    pub fn lock(&mut self) {
        for s in self.sources.drain(..) {
            s.manager.lock();
        }
    }

    fn source(&mut self, kind: Option<Kind>) -> Result<&mut Source, String> {
        if self.off {
            return Err(OFF.into());
        }
        let Some(kind) = kind else { return Err("This login is in a password manager that this version doesn't know. Update the app.".into()) };
        self.sources.iter_mut().find(|s| s.kind == kind).ok_or_else(|| format!("This login is in {0}, which isn't set up on this computer. Turn {0} on in Settings.", kind.name()))
    }
}

/// Getting one login's values.
pub struct Fetch {
    pub link: Link,
    want: Want,
    job: Option<Job<Login>>,
    problem: Option<String>,
    /// It was locked: carries on by itself once it is unlocked.
    locked: bool,
}

impl Fetch {
    pub fn new(link: Link, want: Want) -> Self {
        Self { link, want, job: None, problem: None, locked: false }
    }

    /// Call every frame. Gives the login once.
    pub fn step(&mut self, m: &mut Managers, ctx: &egui::Context) -> Option<Login> {
        if self.problem.is_some() {
            return None;
        }
        let s = match m.source(self.link.kind()) {
            Ok(s) => s,
            Err(e) => {
                self.problem = Some(e);
                return None;
            }
        };
        if self.locked {
            s.poll(ctx);
            match &s.list {
                List::Ready(..) => self.locked = false,
                List::Failed(p) => self.problem = Some(p.text(s.kind)),
                // "Stop" was pressed.
                List::NotAsked => self.problem = Some(Problem::Stopped.text(s.kind)),
                _ => {}
            }
            return None;
        }
        let Some(job) = &self.job else {
            let (link, want, wake) = (self.link.clone(), self.want, ctx.clone());
            self.job = Some(s.manager.start(pw::PATIENCE, move || wake.request_repaint(), move |p, stop| p.fetch(&link, want, stop)));
            return None;
        };
        let Some(r) = job.poll() else {
            ctx.request_repaint_after(Duration::from_millis(100));
            return None;
        };
        self.job = None;
        match r {
            Ok(l) => return Some(l),
            Err(Problem::Locked) => {
                self.locked = true;
                s.start(ctx, None); // tries the kept password, or asks for it
            }
            Err(p) => self.problem = Some(p.text(s.kind)),
        }
        None
    }

    /// Shows how it is going.
    pub fn show(&mut self, m: &mut Managers, ui: &mut egui::Ui) {
        if let Some(p) = &self.problem {
            theme::result(ui, p, true);
            if theme::button(ui, Look::Quiet, "Try again").clicked() {
                *self = Self::new(self.link.clone(), self.want);
            }
        } else if let (true, Ok(s)) = (self.locked, m.source(self.link.kind())) {
            s.show(ui);
        } else {
            theme::working(ui, self.link.kind().map_or("", waiting));
        }
    }
}

/// A login saved in this app, as offered in the list. No secrets.
#[derive(Clone)]
pub struct Own {
    pub item: Item,
    /// Where its password is in the vault.
    pub key: Option<String>,
    /// Or in which password manager.
    pub link: Option<Link>,
}

/// What was picked from the list.
#[derive(Clone)]
pub enum Picked {
    Own(Own),
    Managed(Link),
}

/// A search box over the app's own logins and those of the password managers.
#[derive(Default)]
pub struct Chooser {
    query: String,
    at: usize,
    moved: bool,
    started: bool,
}

impl Chooser {
    /// Returns the login that is marked, and whether it was chosen (Enter or a
    /// double-click).
    pub fn show(&mut self, ui: &mut egui::Ui, own: &[Own], m: &mut Managers) -> (Option<Picked>, bool) {
        for s in &mut m.sources {
            s.poll(ui.ctx());
        }
        let id = Id::new("login-search");
        let typing = ui.memory(|m| m.has_focus(id));
        let key = |k| typing && ui.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        let (up, down, enter) = (key(Key::ArrowUp), key(Key::ArrowDown), key(Key::Enter));
        let r = theme::search(ui, &mut self.query, id, "Search your logins", "Search your logins");
        if !std::mem::replace(&mut self.started, true) || ui.memory(|m| m.focused().is_none()) {
            r.request_focus();
        }
        if r.changed() {
            self.at = 0;
        }
        let found: Vec<(&Item, Picked, &str)> = own
            .iter()
            .map(|o| (&o.item, Picked::Own(o.clone()), "Saved here"))
            .chain(m.sources.iter().flat_map(|s| s.items().iter().map(|i| (i, Picked::Managed(i.link.clone()), s.kind.name()))))
            .filter(|(i, ..)| i.matches(&self.query))
            .collect();
        if down {
            self.at += 1;
        } else if up {
            self.at = self.at.saturating_sub(1);
        }
        self.moved |= up || down;
        self.at = self.at.min(found.len().saturating_sub(1));
        let mut chosen = enter && !found.is_empty();
        ui.add_space(4.0);
        let height = 30.0;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut area = egui::ScrollArea::vertical().id_salt("login-list").max_height(LINES * height).auto_shrink([false, true]);
            if std::mem::take(&mut self.moved) {
                area = area.vertical_scroll_offset((self.at as f32 - LINES / 2.0).max(0.0) * height);
            }
            area.show_rows(ui, height, found.len(), |ui, rows| {
                for n in rows {
                    let (item, _, from) = &found[n];
                    let r = line(ui, ("login", n), item, from, n == self.at, height);
                    if r.clicked() || r.double_clicked() {
                        self.at = n;
                        chosen |= r.double_clicked();
                        ui.memory_mut(|m| m.request_focus(id));
                    }
                }
            });
        });
        if found.is_empty() && !m.sources.iter().any(|s| matches!(s.list, List::Busy(_))) {
            theme::quiet(ui, if self.query.trim().is_empty() { "No logins here yet." } else { "Nothing found." });
        }
        let picked = found.into_iter().nth(self.at).map(|(_, p, _)| p);
        for s in &mut m.sources {
            s.show(ui);
        }
        (picked, chosen)
    }
}

/// One login in the list: its name, the user name, and where it is.
fn line(ui: &mut egui::Ui, id: impl std::hash::Hash, item: &Item, from: &str, chosen: bool, height: f32) -> egui::Response {
    let t = theme::of(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let r = ui.interact(rect, ui.id().with(id), Sense::click());
    let place = if item.place.is_empty() { from.to_string() } else { format!("{from}, {}", item.place) };
    r.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, chosen, format!("{}, {}, {place}", item.link.title, item.user)));
    if chosen || r.hovered() {
        ui.painter().rect_filled(rect, t.corner(), if chosen { t.selected } else { t.hover });
    }
    let cut = |text: &str, size: f32, color, width: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), FontId::proportional(size), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
        ui.fonts(|f| f.layout_job(job))
    };
    let put = |g: std::sync::Arc<egui::Galley>, x: f32| ui.painter().galley(pos2(x, rect.center().y - g.size().y / 2.0), g, t.text);
    let where_ = cut(&place, 12.0, t.text2, rect.width() * 0.35);
    let end = rect.right() - 12.0 - where_.size().x;
    let title = cut(&item.link.title, 14.0, t.text, (end - rect.left()) * 0.6);
    let user_at = rect.left() + 12.0 + title.size().x + 10.0;
    let user = cut(&item.user, 12.0, t.text2, end - user_at - 10.0);
    put(where_, end);
    put(title, rect.left() + 12.0);
    put(user, user_at);
    r
}

/// The text boxes for paths: they are saved when they are left, not at every key.
pub fn path_fields() -> [Id; 2] {
    [Id::new("keepass-path"), Id::new("keepass-key-path")]
}

/// Which file to ask for (needs the window, so the app does it).
#[derive(Clone, Copy, PartialEq)]
pub enum Browse {
    File,
    Key,
}

/// The password managers in Settings.
#[derive(Default)]
pub struct Setup {
    check: Option<Job<Vec<(String, String)>>>,
    accounts: Vec<(String, String)>,
    result: Option<Result<(), Problem>>,
    pub browse: Option<Browse>,
}

impl Setup {
    pub fn show(&mut self, ui: &mut egui::Ui, c: &mut Config, off: bool) {
        theme::section(ui, "Password managers");
        if off {
            theme::quiet(ui, OFF);
            return;
        }
        if let Some(r) = self.check.as_ref().and_then(Job::poll) {
            self.check = None;
            self.result = Some(r.and_then(|a| {
                self.accounts = a;
                if self.accounts.is_empty() { Err(Problem::Setup(pw::TURN_ON_1PASSWORD.into())) } else { Ok(()) }
            }));
        }
        let about = "Pick a login while connected and it is typed into the remote computer.";
        if theme::switch_row(ui, "1Password", about, &mut c.one_password).changed() {
            (self.result, self.check) = (None, None);
            if c.one_password {
                self.start(c, ui.ctx());
            }
        }
        if c.one_password {
            self.one_password(ui, c);
        }
        theme::line(ui);
        let [file, key] = path_fields();
        let mut path = |ui: &mut egui::Ui, name: &str, about: &str, hint: &str, text: &mut String, id: Id, what: Browse| {
            theme::row(ui, name, about, 300.0, |ui| {
                if ui.add(Button::new(Look::Normal, "Choose…")).clicked() {
                    self.browse = Some(what);
                }
                let left = ui.available_width() - 8.0;
                theme::Field::new(text, name).hint(hint).id(id).width(left).show(ui);
            });
        };
        path(ui, "KeePass file", "Only read, never changed.", "None", &mut c.keepass, file, Browse::File);
        if !c.keepass.trim().is_empty() {
            theme::line(ui);
            path(ui, "KeePass key file", "Only if your file needs one.", "None", &mut c.key_file, key, Browse::Key);
        }
        if secrets::has(KEEPASS_KEY) {
            theme::line(ui);
            theme::row(ui, "KeePass password", "Kept in the encrypted vault.", 100.0, |ui| {
                if theme::button(ui, Look::Normal, "Forget").clicked() {
                    let _ = secrets::delete(KEEPASS_KEY);
                }
            });
        }
        theme::line(ui);
    }

    fn start(&mut self, c: &Config, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.check = manager(c, Kind::OnePassword).map(|m| {
            m.start(pw::PATIENCE, move || ctx.request_repaint(), |p, stop| {
                p.there(stop)?;
                p.accounts(stop)
            })
        });
    }

    fn one_password(&mut self, ui: &mut egui::Ui, c: &mut Config) {
        if self.check.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
            theme::working(ui, "Looking for 1Password…");
            return;
        }
        match &self.result {
            Some(Ok(())) => {
                theme::result(ui, "Found. 1Password asks you the first time a login is needed.", false);
            }
            Some(Err(p)) => {
                theme::wrap(ui);
                theme::warn(ui, p.text(Kind::OnePassword));
            }
            None => {}
        }
        if self.accounts.len() > 1 {
            let name = self.accounts.iter().find(|a| a.0 == c.account).map_or("Choose…", |a| a.1.as_str());
            theme::row(ui, "1Password account", "", 300.0, |ui| {
                theme::pick_box(ui, "1Password account", name, 300.0, |ui| {
                    for (id, name) in &self.accounts {
                        if theme::item(ui, c.account == *id, name).clicked() {
                            c.account.clone_from(id);
                        }
                    }
                });
            });
        }
        if theme::button(ui, Look::Quiet, "Check again").clicked() {
            self.start(c, ui.ctx());
        }
        ui.add_space(6.0);
    }
}

/// Text that names the remote computer, so nobody types into the wrong one.
pub fn target_line(ui: &mut egui::Ui, name: &str, place: &str) {
    let t = theme::of(ui.ctx());
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("Into {name}, {place}")));
    ui.painter().rect_filled(rect, t.corner(), t.selected);
    let p = ui.painter().with_clip_rect(rect.shrink2(vec2(10.0, 0.0)));
    let g = p.text(pos2(rect.left() + 12.0, rect.center().y), Align2::LEFT_CENTER, "Into", FontId::proportional(14.0), t.text2);
    let g = p.text(pos2(g.right() + 6.0, rect.center().y), Align2::LEFT_CENTER, name, theme::strong_font(ui.ctx(), 14.0), t.text);
    p.text(pos2(g.right() + 10.0, rect.center().y), Align2::LEFT_CENTER, place, FontId::proportional(12.0), t.text2);
}
