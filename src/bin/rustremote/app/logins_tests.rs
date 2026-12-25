//! Fill and linked logins with made-up sessions and a made-up password manager.

use super::super::Selection;
use super::*;
use crate::store;
use crate::tabs::{TabHost, TabSession, LINK_CHANGED, NOT_CONNECTED};
use crate::vault::{self, KdfParams, Vault};
use eframe::egui::{pos2, Context, Event, PointerButton, Pos2, RawInput, Rect, Shape, ViewportId, ViewportInfo};
use rustremote::fill::Press;
use rustremote::pw::{self, Config, Manager, Problem, Provider, Stop};
use std::sync::{Arc, Mutex};

const CHILD: &str = "RUSTREMOTE_LOGINS_TEST";

/// Runs a scenario in a process of its own: vault and data folder are global.
fn alone(test: &str) {
    let dir = std::env::temp_dir().join(format!("rr-logins-{}", store::new_id()));
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("app::logins::tests::{test}"), "--ignored", "--nocapture"])
        .env("RUSTREMOTE_DATA_DIR", &dir)
        .env(CHILD, "1")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
}

fn unlock(app: &mut App) {
    let dir = store::data_dir().join(store::new_id());
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = Vault::create(&dir, &format!("{}-uncommon-walrus", store::new_id()), KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap();
    v.set_lock_with_windows(false).unwrap(); // the test computer's screen may be locked
    vault::install(v);
    app.gate.set_unlocked();
}

/// What a made-up session got, and how it is doing.
struct Got {
    typed: String,
    keys: usize,
    status: TabStatus,
    link: u64,
}

struct FakeTab(Arc<Mutex<Got>>);

impl TabSession for FakeTab {
    fn ui(&mut self, ui: &mut egui::Ui, _: &TabHost) {
        self.0.lock().unwrap().keys += ui.input(|i| i.events.iter().filter(|e| matches!(e, Event::Text(_) | Event::Key { .. })).count());
    }
    fn status(&self) -> TabStatus {
        self.0.lock().unwrap().status.clone()
    }
    fn disconnect(&mut self) {}
    fn fill_target(&mut self) -> Result<Target, String> {
        let g = self.0.lock().unwrap();
        if g.status != TabStatus::Connected {
            return Err(NOT_CONNECTED.into());
        }
        Ok(Target { link: g.link, way: Way::Characters, asks: true })
    }
    fn type_login(&mut self, f: Fill, link: u64) -> Result<(), String> {
        if self.fill_target()?.link != link {
            return Err(LINK_CHANGED.into());
        }
        let text: String = f.presses().map(|p| match p { Press::Char(c) => c, Press::Tab => '>', Press::Enter => '!' }).collect();
        self.0.lock().unwrap().typed += &text;
        Ok(())
    }
}

/// A password manager that does what the test says.
pub struct Stand(pub Arc<Mutex<Script>>);

#[derive(Default)]
pub struct Script {
    pub items: Vec<Item>,
    pub login: Option<Login>,
    pub problem: Option<Problem>,
    /// Waits this long before it answers, unless stopped.
    pub slow: Duration,
    pub fetched: usize,
}

impl Provider for Stand {
    fn there(&mut self, _: &Stop) -> pw::Result<()> {
        Ok(())
    }
    fn list(&mut self, _: &Stop) -> pw::Result<Vec<Item>> {
        Ok(self.0.lock().unwrap().items.clone())
    }
    fn fetch(&mut self, _: &Link, _: Want, stop: &Stop) -> pw::Result<Login> {
        let slow = {
            let mut s = self.0.lock().unwrap();
            s.fetched += 1;
            s.slow
        };
        let start = Instant::now();
        while start.elapsed() < slow {
            stop.check()?;
            std::thread::sleep(Duration::from_millis(5));
        }
        let s = self.0.lock().unwrap();
        match &s.problem {
            Some(p) => Err(p.clone()),
            None => Ok(s.login.clone().unwrap()),
        }
    }
    fn lock(&mut self) {}
}

pub fn login(user: &str, password: &str) -> Login {
    Login { user: user.to_string().into(), password: password.to_string().into(), code: "123456".to_string().into() }
}

pub fn item(title: &str, user: &str, place: &str) -> Item {
    Item { link: Link { manager: "1password".into(), item: title.into(), title: title.into(), ..Default::default() }, user: user.into(), place: place.into() }
}

/// Puts the made-up manager in the place of 1Password.
pub fn pretend(app: &mut App, s: Script) -> Arc<Mutex<Script>> {
    let s = Arc::new(Mutex::new(s));
    let config = Config { one_password: true, ..Default::default() };
    app.store.settings.managers = config.clone();
    app.edit_settings.managers = config.clone();
    app.logins.managers.lock();
    app.logins.managers.add(pw::Kind::OnePassword, config, Manager::new(Stand(s.clone())));
    s
}

struct Desk {
    ctx: Context,
    app: App,
    time: f64,
    focused: bool,
}

fn key(key: Key, pressed: bool) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }
}

impl Desk {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let mut app = App::with_window(ctx.clone(), 0);
        unlock(&mut app);
        Self { ctx, app, time: 0.0, focused: true }
    }
    /// Draws the main window; the words in it and where they are.
    fn frame(&mut self, events: Vec<Event>) -> Vec<(String, Pos2)> {
        self.time += 0.1;
        let modifiers = events.iter().find_map(|e| match e { Event::Key { modifiers, pressed: true, .. } => Some(*modifiers), _ => None }).unwrap_or_default();
        let raw = RawInput {
            viewports: [(ViewportId::ROOT, ViewportInfo { focused: Some(self.focused), ..Default::default() })].into_iter().collect(),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1100.0, 800.0))),
            time: Some(self.time),
            focused: self.focused,
            modifiers,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let out = self.ctx.clone().run(raw, |ctx| eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest()));
        let words = |s: &egui::epaint::ClippedShape| match &s.shape {
            Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)),
            _ => None,
        };
        out.shapes.iter().filter_map(words).collect()
    }
    fn sees(&mut self, text: &str) -> bool {
        self.frame(vec![]).iter().any(|(t, _)| t.contains(text))
    }
    /// Draws until this is on screen.
    fn wait(&mut self, text: &str) {
        let start = Instant::now();
        while !self.sees(text) {
            assert!(start.elapsed() < Duration::from_secs(20), "never saw \"{text}\": {:?}", self.frame(vec![]));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn click(&mut self, word: &str) {
        self.frame(vec![]);
        let at = self.frame(vec![]).into_iter().rev().find(|(t, _)| t == word).unwrap_or_else(|| panic!("no \"{word}\"")).1;
        let press = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        self.frame(vec![Event::PointerMoved(at)]);
        self.frame(vec![press(true)]);
        self.frame(vec![press(false)]);
        self.frame(vec![Event::PointerMoved(pos2(1.0, 1.0))]);
    }
    fn open(&mut self, name: &str) -> Arc<Mutex<Got>> {
        let got = Arc::new(Mutex::new(Got { typed: String::new(), keys: 0, status: TabStatus::Connected, link: 1 }));
        let session = Session { name: name.into(), host: "h".into(), protocol: Protocol::Vnc, ..Session::default() };
        self.app.store.sessions.push(session.clone());
        self.app.tabs.push(OpenTab { session, inner: Box::new(FakeTab(got.clone())), logged: "", saved_host: "h".into() });
        self.app.active_tab = Some(self.app.tabs.len() - 1);
        got
    }
    fn shortcut(&mut self) {
        let modifiers = Modifiers { ctrl: !cfg!(target_os = "macos"), mac_cmd: cfg!(target_os = "macos"), command: true, shift: true, alt: false };
        for pressed in [true, false] {
            self.frame(vec![Event::Key { key: Key::L, physical_key: None, pressed, repeat: false, modifiers }]);
        }
        self.frame(vec![]);
    }
    /// Opens the box, searches and presses Enter, which stays down.
    fn pick(&mut self, search: &str) {
        self.shortcut();
        assert!(self.app.logins.fill.is_some());
        self.frame(vec![Event::Text(search.into())]);
        self.frame(vec![key(Key::Enter, true)]);
        self.frame(vec![]);
    }
    fn release(&mut self) {
        self.frame(vec![key(Key::Enter, false)]);
        self.frame(vec![]);
    }
    fn message(&self) -> String {
        self.app.logins.fill.as_ref().and_then(|b| b.message.clone()).unwrap_or_default()
    }
    fn close(&mut self) {
        self.frame(vec![key(Key::Escape, true)]);
        self.frame(vec![key(Key::Escape, false)]);
        assert!(self.app.logins.fill.is_none());
    }
}

fn typed(g: &Arc<Mutex<Got>>) -> String {
    std::mem::take(&mut g.lock().unwrap().typed)
}

fn credential(app: &mut App, name: &str, user: &str, password: &str) -> String {
    let c = Credential { name: name.into(), username: user.into(), ..Default::default() };
    if !password.is_empty() {
        secrets::set(&secrets::credential_key(&c.id), password).unwrap();
    }
    let id = c.id.clone();
    app.store.credentials.push(c);
    id
}

#[test]
fn saved_logins_are_typed_where_they_were_meant() {
    alone("saved_scenario");
}

#[test]
#[ignore]
fn saved_scenario() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut d = Desk::new();
    let a = d.open("first");
    let b = d.open("second");
    credential(&mut d.app, "Work login", "amy", "p@ss");
    credential(&mut d.app, "Other", "bob", "other");
    d.frame(vec![]);

    // Nothing of the search reaches the session, nor does the Enter that picks.
    b.lock().unwrap().keys = 0;
    d.pick("work");
    assert_eq!((typed(&b), b.lock().unwrap().keys), (String::new(), 0), "not while Enter is held");
    d.release();
    assert_eq!((typed(&b), typed(&a)), ("p@ss".into(), String::new()));
    assert!(d.app.logins.fill.is_none());
    d.release();
    assert_eq!(typed(&b), "", "only once");

    // By button and mouse: both, and Enter only when it is ticked.
    d.click("Fill login");
    assert!(d.sees("second") && d.sees("Into"));
    d.click("Both");
    d.click("Press Enter afterwards");
    d.click("Work login");
    d.click("Type the user name and password");
    d.frame(vec![]);
    assert_eq!(typed(&b), "amy>p@ss!");
    d.shortcut();
    assert!(!d.app.logins.fill.as_ref().unwrap().enter, "the tick isn't remembered");
    d.shortcut();
    assert!(d.app.logins.fill.is_none(), "the shortcut closes it too");

    // Another tab comes to the front in the last moment.
    d.pick("work");
    d.app.active_tab = Some(0);
    d.release();
    assert_eq!((typed(&a), typed(&b)), Default::default());
    assert!(d.app.logins.fill.is_none());
    d.app.active_tab = Some(1);

    // The connection dropped and came back.
    d.pick("work");
    b.lock().unwrap().link = 2;
    d.release();
    assert_eq!(typed(&b), "");
    assert!(d.sees(LINK_CHANGED));
    d.close();
    d.pick("work");
    b.lock().unwrap().status = TabStatus::Reconnecting("1".into());
    d.release();
    assert!(typed(&b).is_empty() && d.sees(NOT_CONNECTED));
    b.lock().unwrap().status = TabStatus::Connected;
    d.release();
    assert_eq!(typed(&b), "", "it has to be picked again");
    d.close();

    // Another window comes to the front.
    d.pick("work");
    d.focused = false;
    d.release();
    assert_eq!((typed(&b), d.message()), (String::new(), AWAY.into()));
    d.focused = true;
    d.release();
    assert_eq!(typed(&b), "");
    d.close();

    // The session starts over, or is closed.
    d.pick("work");
    let id = d.app.tabs[1].session.id.clone();
    d.app.logins.restarted(&id);
    d.release();
    d.pick("work");
    let tab = d.app.tabs.pop().unwrap();
    d.release();
    assert!(typed(&b).is_empty() && typed(&a).is_empty() && d.app.logins.fill.is_none());
    d.app.tabs.push(tab);
    d.app.active_tab = Some(1);

    // In a window of its own: still that one, though another tab is in front.
    d.app.change_place(1);
    d.frame(vec![]);
    d.app.toggle_fill(1);
    d.frame(vec![]);
    d.frame(vec![Event::Text("work".into())]);
    d.frame(vec![key(Key::Enter, true)]);
    d.release();
    assert_eq!((typed(&b), typed(&a)), ("p@ss".into(), String::new()));
    d.app.change_place(1);
    d.frame(vec![]);

    // Locked: nothing is typed and nothing is left.
    d.pick("work");
    vault::lock().unwrap();
    d.release();
    assert!(typed(&b).is_empty() && !d.app.logins.is_open());
    d.app.toggle_fill(1);
    assert!(d.app.logins.fill.is_none());
}

#[test]
fn a_password_manager_can_do_no_harm() {
    alone("manager_scenario");
}

#[test]
#[ignore]
fn manager_scenario() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut d = Desk::new();
    let t = d.open("server");
    let many = (0..50_000).map(|n| item(&format!("Filler {n}"), "x", ""));
    let items = [item("Domain admin", "root", "IT")].into_iter().chain(many).collect();
    let s = pretend(&mut d.app, Script { items, login: Some(login("root", "from-manager")), ..Default::default() });
    let list = |d: &mut Desk| {
        d.shortcut();
        if d.sees("Show logins from 1Password") {
            d.click("Show logins from 1Password");
        }
        d.wait("Filler 0");
        d.frame(vec![Event::Text("admin".into())]);
    };
    let choose = |d: &mut Desk| {
        list(d);
        d.frame(vec![key(Key::Enter, true)]);
        d.frame(vec![key(Key::Enter, false)]);
    };
    let settle = |d: &mut Desk| {
        for _ in 0..40 {
            d.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    // Nothing is asked before the person wants it.
    d.shortcut();
    settle(&mut d);
    assert!(!d.sees("Filler 0"));
    d.close();
    choose(&mut d);
    settle(&mut d);
    assert_eq!((typed(&t), s.lock().unwrap().fetched), ("from-manager".into(), 1));

    // Values that would press keys of their own.
    for bad in ["rm -rf\n", "\u{1b}[A", ""] {
        s.lock().unwrap().login = Some(login("root", bad));
        choose(&mut d);
        settle(&mut d);
        assert!(typed(&t).is_empty() && !d.message().is_empty(), "{bad:?}");
        d.close();
    }
    s.lock().unwrap().login = Some(login("root", "from-manager"));

    // Problems are said, and cancelling a slow one is final.
    s.lock().unwrap().problem = Some(Problem::Refused);
    choose(&mut d);
    d.wait("1Password didn't allow it.");
    d.close();
    (s.lock().unwrap().problem, s.lock().unwrap().slow) = (None, Duration::from_millis(150));
    choose(&mut d);
    d.wait("Waiting for 1Password");
    d.close();
    std::thread::sleep(Duration::from_millis(250));
    settle(&mut d);
    assert_eq!(typed(&t), "");

    // Approved in another window: it asks once more before it types.
    choose(&mut d);
    d.focused = false;
    std::thread::sleep(Duration::from_millis(250));
    settle(&mut d);
    d.focused = true;
    d.wait("Press Enter to type it into server");
    assert_eq!(typed(&t), "");
    d.frame(vec![key(Key::Enter, true)]);
    d.release();
    assert_eq!(typed(&t), "from-manager");

    // But not for ever.
    choose(&mut d);
    d.focused = false;
    std::thread::sleep(Duration::from_millis(250));
    settle(&mut d);
    d.focused = true;
    match &mut d.app.logins.fill.as_mut().unwrap().stage {
        Stage::Hold { since, .. } => *since -= HOLD + Duration::from_secs(1),
        _ => panic!("should wait"),
    }
    d.wait("it took too long");
    d.release();
    assert_eq!(typed(&t), "");
    d.close();

    // Turned off by the organization.
    d.app.logins.managers.off = true;
    d.shortcut();
    assert!(!d.app.logins.is_open() && !d.sees("Fill login"));
}

#[test]
fn linked_logins_connect() {
    alone("linked_scenario");
}

#[test]
#[ignore]
fn linked_scenario() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut d = Desk::new();
    let s = pretend(&mut d.app, Script { login: Some(login("amy", "from-manager")), ..Default::default() });
    let id = credential(&mut d.app, "Linked", "", "old password");
    let mut c = d.app.store.credentials[0].clone();
    c.link = Some(item("Work", "amy", "").link);

    // Linking it takes the password that was kept here away.
    d.app.select(Selection::Credential(id.clone()));
    d.app.save_credential(&c);
    assert!(!secrets::has(&secrets::credential_key(&id)));

    // Nothing listens there.
    let add = |d: &mut Desk, name: &str| {
        let s = Session { name: name.into(), host: "127.0.0.1".into(), port: 1, protocol: Protocol::Vnc, credential_id: Some(id.clone()), ..Session::default() };
        d.app.store.sessions.push(s.clone());
        s
    };
    let all: Vec<Session> = ["one", "two", "three"].map(|n| add(&mut d, n)).into();
    let until = |d: &mut Desk, tabs: usize| {
        let start = Instant::now();
        while d.app.tabs.len() < tabs || d.app.logins.is_open() || !d.app.queue.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(20) && d.app.prompt.is_none());
            d.frame(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    d.app.queue.extend(all.clone());
    until(&mut d, 3);
    assert_eq!(s.lock().unwrap().fetched, 1, "one question for all three");
    d.frame(vec![]);
    assert!(d.app.logins.kept.is_none());
    assert!(!secrets::has(&secrets::credential_key(&id)), "never saved here");

    // Refused: said once, and the rest isn't tried.
    d.app.tabs.clear();
    d.app.active_tab = None;
    s.lock().unwrap().problem = Some(Problem::Refused);
    d.app.queue.extend(all.clone());
    d.wait("1Password didn't allow it.");
    d.click("Cancel");
    assert!(d.app.queue.is_empty() && !d.app.logins.is_open() && d.app.tabs.is_empty());
    assert_eq!(s.lock().unwrap().fetched, 2);

    // Typing it instead: nothing to remember it under.
    d.app.connect(all[0].clone());
    d.wait("1Password didn't allow it.");
    d.click("Type it instead");
    assert!(d.app.prompt.take().is_some_and(|p| p.remember_key.is_none()));

    // Not set up on this computer, from a newer version, or not allowed.
    d.app.store.settings.managers = Config::default();
    d.app.connect(all[0].clone());
    d.wait("isn't set up on this computer");
    d.click("Cancel");
    d.app.store.credentials[0].link.as_mut().unwrap().manager = "future".into();
    d.app.connect(all[0].clone());
    d.wait("this version doesn't know");
    d.click("Cancel");
    d.app.logins.managers.off = true;
    d.app.connect(all[0].clone());
    d.wait(pw_ui::OFF);
    // Locking forgets the question.
    vault::lock().unwrap();
    d.frame(vec![]);
    assert!(!d.app.logins.is_open());
}
