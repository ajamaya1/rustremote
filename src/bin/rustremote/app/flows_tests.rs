//! Everyday use, clicked and typed as a person would, in both looks.

use super::*;
use egui::{Event, Key, Modifiers, PointerButton};

const FLOWS: &str = "RUSTREMOTE_FLOWS_TEST";

/// Runs in a process of its own: the vault belongs to the whole process.
#[test]
fn everyday_use() {
    let dir = std::env::temp_dir().join(format!("rr-flows-{}", store::new_id()));
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::shots::flows::flows", "--ignored", "--nocapture"])
        .env("RUSTREMOTE_DATA_DIR", &dir)
        .env(FLOWS, "1")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
}

impl Studio {
    fn wait(&mut self, seconds: f64) {
        self.time += seconds;
        self.frame(vec![]);
        self.frame(vec![]);
    }

    fn press(&mut self, at: egui::Pos2, pressed: bool, modifiers: Modifiers) {
        self.frame(vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers }]);
    }

    fn tap_at(&mut self, at: egui::Pos2, times: usize, modifiers: Modifiers) {
        self.wait(1.0); // not part of an earlier double-click
        self.frame(vec![Event::PointerMoved(at)]);
        for _ in 0..times {
            self.press(at, true, modifiers);
            self.press(at, false, modifiers);
        }
        self.frame(vec![]);
    }

    fn tap(&mut self, text: &str) {
        let at = self.find(text);
        self.tap_at(at, 1, Modifiers::NONE);
    }

    fn double(&mut self, text: &str) {
        let at = self.find(text);
        self.tap_at(at, 2, Modifiers::NONE);
    }

    fn menu(&mut self, text: &str) {
        self.wait(1.0);
        let at = self.find(text);
        self.click(at, PointerButton::Secondary);
        self.wait(0.5);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.frame(vec![Event::Key { key, physical_key: None, pressed, repeat: false, modifiers }]);
        }
        self.frame(vec![]);
    }

    fn typed(&mut self, text: &str) {
        self.frame(vec![Event::Text(text.into())]);
        self.frame(vec![]);
    }

    fn sees(&mut self, text: &str) -> bool {
        let out = self.frame(vec![]);
        out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains(text)))
    }

    fn saved(&self, name: &str) -> &Session {
        self.app.store.sessions.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no \"{name}\""))
    }

    fn has(&self, name: &str) -> bool {
        self.app.store.sessions.iter().any(|s| s.name == name)
    }

    fn front(&self) -> Option<&str> {
        self.app.active_tab.map(|i| self.app.tabs[i].session.name.as_str())
    }
}

/// A fresh vault with the sample sessions.
fn start(mac: bool) -> Studio {
    start_with(mac, &format!("{}-uncommon-walrus", store::new_id()), false)
}

fn start_with(mac: bool, password: &str, passkey: bool) -> Studio {
    let dir = store::data_dir();
    let _ = vault::lock();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = Vault::create(&dir, password, KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap();
    if passkey {
        let c = v.passkey_challenge();
        let made = crate::passkey::Created { id: vec![1; 40], secret: zeroize::Zeroizing::new([7; 32]) };
        v.add_passkey("Made up", &c, &made).unwrap();
    }
    *v.store_mut() = sample();
    v.save().unwrap();
    vault::install(v);
    let mut s = Studio::new(mac, false, 1.0, vec2(1180.0, 1400.0));
    s.app.shown_tailscale = Some(Net::Absent);
    s.step = 0.02;
    s.wait(0.1);
    s
}

const NONE: Modifiers = Modifiers::NONE;

#[test]
#[ignore]
fn flows() {
    if std::env::var_os(FLOWS).is_none() {
        return;
    }
    for mac in [false, true] {
        println!("mac look: {mac}");
        starting_and_ending(start(mac));
        renaming_and_deleting(start(mac));
        keyboard_only(start(mac));
        several_at_once(start(mac));
        dragging(start(mac));
        folders(start(mac));
        ways_into_the_editor(start(mac));
        the_editor(start(mac));
        addresses(start(mac));
        logins(start(mac));
        locking(start(mac));
        how_the_vault_unlocks(mac);
    }
    let _ = vault::lock();
}

fn starting_and_ending(mut s: Studio) {
    // One click shows the settings, two connect.
    s.tap("Media PC");
    assert!(s.app.prompt.is_none() && s.app.edit_session.as_ref().unwrap().name == "Media PC");
    s.double("Media PC");
    assert_eq!(s.app.prompt.take().unwrap().session.name, "Media PC");

    // On a running one that isn't on screen: goes there, and doesn't end it.
    s.open("Mac mini", TabStatus::Connected, None);
    s.open("File server", TabStatus::Connected, None);
    s.app.active_tab = Some(0);
    s.double("File server");
    assert_eq!((s.front(), s.app.tabs.len()), (Some("File server"), 2));
    // Once it is on screen, it ends, and one click brings it back.
    let row = s.row("File server");
    s.tap_at(row, 2, NONE);
    assert_eq!(s.app.tabs.len(), 1, "{:?}", s.app.status);
    assert!(s.sees("Disconnected \"File server\""));
    s.tap("Reconnect");
    assert_eq!(s.app.prompt.take().unwrap().session.name, "File server");

    // The setting turns that off.
    s.app.store.settings.double_click_ends = false;
    s.app.active_tab = Some(0);
    let row = s.row("Mac mini");
    s.tap_at(row, 2, NONE);
    assert_eq!(s.app.tabs.len(), 1);
    s.app.store.settings.double_click_ends = true;

    // Programs in a terminal would stop: that is asked.
    s.open("Build box", TabStatus::Connected, None);
    s.app.active_tab = Some(1);
    let row = s.row("Build box");
    s.tap_at(row, 2, NONE);
    assert!(s.app.list.ask.is_some() && s.app.tabs.len() == 2);
    s.key(Key::Escape, NONE);
    assert!(s.app.list.ask.is_none() && s.app.tabs.len() == 2);
    s.tap_at(row, 2, NONE);
    s.key(Key::Enter, NONE);
    assert_eq!(s.app.tabs.len(), 1);
    // Not with tmux, where they go on.
    let id = s.id("Build box");
    s.app.store.sessions.iter_mut().find(|x| x.id == id).unwrap().ssh.tmux_session = "main".into();
    s.open("Build box", TabStatus::Connected, None);
    s.app.active_tab = Some(1);
    s.tap_at(row, 2, NONE);
    assert!(s.app.list.ask.is_none() && s.app.tabs.len() == 1);
}

impl Studio {
    /// The row of the list, also when the name is on a tab too.
    fn row(&mut self, name: &str) -> egui::Pos2 {
        let id = egui::Id::new(("session", self.id(name)));
        self.frame(vec![]);
        self.ctx.read_response(id).unwrap_or_else(|| panic!("no row for {name}")).rect.center()
    }
}

fn renaming_and_deleting(mut s: Studio) {
    s.tap("Media PC");
    s.key(Key::F2, NONE);
    s.typed("Film PC");
    s.key(Key::Enter, NONE);
    assert!(s.has("Film PC") && !s.has("Media PC"));
    assert_eq!(s.app.edit_session.as_ref().unwrap().name, "Film PC");
    assert!(s.app.prompt.is_none(), "Enter in the name doesn't connect");
    s.key(Key::F2, NONE);
    s.typed("other");
    s.key(Key::Escape, NONE);
    assert!(s.has("Film PC"));

    // Deleted at once, with its password; both come back.
    let key = secrets::session_key(&s.id("Film PC"));
    secrets::set(&key, "kept").unwrap();
    s.key(Key::Delete, NONE);
    assert!(!s.has("Film PC") && !secrets::has(&key));
    s.tap("Undo");
    assert!(s.has("Film PC") && secrets::get(&key).as_deref() == Some("kept"));
    s.tap("Film PC");
    s.key(Key::Delete, NONE);
    s.key(Key::Z, Modifiers::COMMAND);
    assert!(s.has("Film PC"));
    // What could be brought back is forgotten after a while.
    s.tap("Film PC");
    s.key(Key::Delete, NONE);
    s.app.status_at -= NEWS_UNDO;
    s.frame(vec![]);
    s.frame(vec![]);
    assert!(s.app.list.undo.is_none());

    // A connected one asks first.
    s.open("File server", TabStatus::Connected, None);
    let row = s.row("File server");
    s.tap_at(row, 1, NONE);
    s.app.active_tab = None;
    s.menu("File server");
    s.tap("Delete");
    assert!(s.has("File server") && s.app.list.ask.is_some());
    s.key(Key::Enter, NONE);
    assert!(!s.has("File server") && s.app.tabs.is_empty());

    // A copy has the password too, and its name is ready to be typed.
    let key = secrets::session_key(&s.id("Mac mini"));
    secrets::set(&key, "same").unwrap();
    s.menu("Mac mini");
    s.tap("Duplicate");
    s.typed("Second Mac");
    s.key(Key::Enter, NONE);
    assert_eq!(secrets::get(&secrets::session_key(&s.id("Second Mac"))).as_deref(), Some("same"));
}

fn keyboard_only(mut s: Studio) {
    let n = s.app.store.sessions.len();
    s.key(Key::N, Modifiers::COMMAND | Modifiers::SHIFT);
    assert!(s.app.edit_cred.is_some() && s.app.store.sessions.len() == n);
    s.key(Key::Comma, Modifiers::COMMAND);
    assert!(s.app.selection == Selection::Settings);
    s.app.select(Selection::None);
    s.key(Key::F, Modifiers::COMMAND);
    s.typed("ma");
    s.key(Key::ArrowDown, NONE);
    s.key(Key::Enter, NONE);
    assert_eq!(s.app.prompt.take().unwrap().session.name, "Mac mini");
    // Down, up, and folded folders are skipped.
    s.app.search.clear();
    s.tap("File server");
    s.app.select(Selection::None);
    s.key(Key::ArrowDown, NONE);
    s.key(Key::F2, NONE);
    s.typed("Office computer");
    s.key(Key::Enter, NONE);
    assert!(s.has("Office computer"));
    s.key(Key::ArrowLeft, NONE);
    s.key(Key::ArrowLeft, NONE);
    assert!(s.app.store.folder("Office").unwrap().closed && !s.sees("File server"));
    s.key(Key::ArrowRight, NONE);
    assert!(s.sees("File server"));
    // Edit, and to a running one without ending it.
    s.key(Key::ArrowDown, NONE);
    s.key(Key::E, Modifiers::COMMAND);
    assert_eq!(s.app.edit_session.as_ref().unwrap().name, "Build box");
    s.open("Build box", TabStatus::Connected, None);
    s.key(Key::Enter, NONE);
    assert_eq!((s.front(), s.app.tabs.len()), (Some("Build box"), 1));
}

fn several_at_once(mut s: Studio) {
    s.tap("Build box");
    let at = s.find("Office PC");
    s.tap_at(at, 1, Modifiers::SHIFT);
    assert_eq!(s.app.list.marked.len(), 3);
    assert!(s.sees("3 sessions chosen"));
    let at = s.row("Media PC");
    s.tap_at(at, 1, Modifiers::COMMAND);
    assert_eq!(s.app.list.marked.len(), 4);
    s.tap("Delete 4");
    assert_eq!(s.app.store.sessions.len(), 2);
    s.tap("Undo");
    assert_eq!(s.app.store.sessions.len(), 6);

    // Connect several with one shared login: it is typed once.
    let login = s.app.store.credentials[0].id.clone();
    s.app.folder_login("Office", Some(login), false);
    s.app.folder_login("Office", None, true);
    let ids = ["Office PC", "File server", "Build box"].map(|n| s.id(n)).to_vec();
    s.app.apply(Action::ConnectMany(ids));
    s.wait(0.1);
    let p = s.app.prompt.as_ref().unwrap();
    assert_eq!((p.others, p.share, p.username.as_str()), (2, true, "alex"));
    // Cancel stops them all.
    s.key(Key::Escape, NONE);
    assert!(s.app.prompt.is_none() && s.app.queue.is_empty());

    // Many at once is asked.
    for n in 0..12 {
        s.app.store.sessions.push(session(&format!("m{n}"), "Many", Protocol::Rdp, "m.example.com"));
    }
    let ids = s.app.store.sessions.iter().filter(|x| x.group == "Many").map(|x| x.id.clone()).collect();
    s.app.apply(Action::ConnectMany(ids));
    assert!(s.app.list.ask.is_some() && s.app.queue.is_empty());
}

fn dragging(mut s: Studio) {
    let drag = |s: &mut Studio, from: egui::Pos2, to: egui::Pos2, drop: bool| {
        s.wait(1.0);
        s.frame(vec![Event::PointerMoved(from)]);
        s.press(from, true, NONE);
        for n in 1..=8 {
            s.frame(vec![Event::PointerMoved(from + (to - from) * (n as f32 / 8.0))]);
        }
        s.frame(vec![]);
        if !drop {
            s.key(Key::Escape, NONE);
        }
        s.press(to, false, NONE);
        s.frame(vec![]);
    };
    let (from, to) = (s.row("Build box"), s.row("Mac mini"));
    drag(&mut s, from, to, false);
    assert_eq!(s.saved("Build box").group, "Office");
    drag(&mut s, from, to, true);
    assert_eq!(s.saved("Build box").group, "Home");
    assert!(s.app.edit_session.is_none() && s.app.prompt.is_none());
    s.tap("Undo");
    assert_eq!(s.saved("Build box").group, "Office");
}

fn folders(mut s: Studio) {
    // A new one is empty, named in place, and stays.
    s.menu("Office");
    s.tap("New folder");
    s.typed("Lab");
    s.key(Key::Enter, NONE);
    assert!(s.app.store.folder("Lab").is_some() && s.sees("Empty. Drag sessions here."));
    // Folded ones stay folded after the vault was locked.
    s.tap("Home");
    if s.app.store.folder("Home").is_none_or(|f| !f.closed) {
        // "Home" is also the first tab.
        s.app.apply(Action::Fold("Home".into(), true));
    }
    assert!(!s.sees("Media PC"));
    assert!(vault::with(|v| v.store().folder("Home").unwrap().closed).unwrap());

    // Its login goes to sessions that have none, and to new ones.
    s.app.store.sessions[1].username.clear();
    let login = s.app.store.credentials[0].id.clone();
    s.app.apply(Action::FolderLogin("Office".into(), Some(login.clone())));
    assert!(s.saved("File server").folder_login && !s.saved("Build box").folder_login);
    s.app.apply(Action::NewSession(Some("Office".into())));
    assert!(s.app.edit_session.as_ref().unwrap().folder_login);
    s.app.select(Selection::None);
    // Without the folder they keep it, so it still goes to the same computers.
    s.app.apply(Action::DeleteFolder("Office".into()));
    let files = s.saved("File server");
    assert_eq!((files.group.as_str(), files.credential_id.as_deref(), files.folder_login), ("", Some(login.as_str()), false));
    s.app.undo();
    assert!(s.saved("File server").folder_login && s.saved("File server").group == "Office");
    // Another folder's login never comes along unsaid.
    let id = s.id("File server");
    s.app.apply(Action::Move(vec![id], "Lab".into()));
    assert!(s.app.status.0.contains("login no longer applies"), "{}", s.app.status.0);
    assert!(s.app.store.login_of(s.saved("File server")).is_none());
}

/// Every way in, also while it is connected, and nothing typed is lost.
fn ways_into_the_editor(mut s: Studio) {
    let edits = |s: &Studio, name: &str| s.app.active_tab.is_none() && s.app.edit_session.as_ref().is_some_and(|e| e.name == name);
    s.tap("Office PC");
    assert!(edits(&s, "Office PC"));
    s.open("Mac mini", TabStatus::Connected, None);
    s.app.active_tab = Some(0);
    s.menu("Mac mini"); // its tab
    s.tap("Edit");
    assert!(edits(&s, "Mac mini"));
    // Back to the connection by one click, and to the editor from the list.
    let row = s.row("Mac mini");
    s.app.edit_session.as_mut().unwrap().notes = "typed".into();
    s.tap_at(row, 1, NONE);
    assert_eq!(s.front(), Some("Mac mini"));
    s.wait(1.0);
    s.click(row, PointerButton::Secondary);
    s.wait(0.5);
    s.tap("Edit");
    assert!(edits(&s, "Mac mini"));
    assert_eq!(s.app.edit_session.as_ref().unwrap().notes, "typed");
    s.app.edit_session.as_mut().unwrap().notes = "typed more".into();
    s.tap("Media PC");
    assert!(edits(&s, "Media PC"));
    assert_eq!(s.saved("Mac mini").notes, "typed more");
    s.key(Key::Comma, Modifiers::COMMAND);
    s.menu("Office PC");
    s.tap("Edit");
    assert!(edits(&s, "Office PC"));
    assert_eq!(s.app.tabs.len(), 1, "the connection went on");
}

fn the_editor(mut s: Studio) {
    // Nothing typed: nothing kept. Anything typed: kept.
    let n = s.app.store.sessions.len();
    s.key(Key::N, Modifiers::COMMAND);
    s.tap("Office PC");
    assert_eq!(s.app.store.sessions.len(), n);
    s.key(Key::N, Modifiers::COMMAND);
    // The cursor is in Host; an address fills the other fields.
    s.typed("ssh://me@box.example.com:2222");
    s.tap("Office PC");
    let new = s.saved("box.example.com");
    assert_eq!((new.protocol, new.username.as_str(), new.port), (Protocol::Ssh, "me", 2222));
    s.key(Key::N, Modifiers::COMMAND);
    s.app.edit_session.as_mut().unwrap().notes = "call first".into();
    s.tap("Office PC");
    assert_eq!(s.saved("New session").notes, "call first");

    // Cancel: a new one is given up, which can be undone.
    s.key(Key::N, Modifiers::COMMAND);
    s.typed("gone.example.com");
    s.tap("Cancel");
    assert!(s.app.edit_session.is_none() && !s.has("gone.example.com"));
    s.tap("Undo");
    assert_eq!(s.app.edit_session.as_ref().unwrap().host, "gone.example.com");
    s.tap("Cancel");
    // A saved one goes back to how it was.
    s.tap("Office PC");
    s.app.edit_session.as_mut().unwrap().notes = "typed".into();
    s.tap("Cancel");
    assert_ne!(s.app.edit_session.as_ref().unwrap().notes, "typed");

    // Connect without a host says so there, and saves nothing.
    s.key(Key::N, Modifiers::COMMAND);
    s.tap("Connect");
    assert!(s.app.prompt.is_none() && s.sees("Needed to connect"));
    s.typed("here.example.com");
    assert!(!s.sees("Needed to connect"));
    s.tap("Connect");
    assert_eq!(s.app.prompt.take().unwrap().session.host, "here.example.com");
    assert!(s.has("here.example.com"), "saved without a password");
}

fn addresses(mut s: Studio) {
    s.key(Key::F, Modifiers::COMMAND);
    s.typed("me@new.example.com");
    s.key(Key::Enter, NONE);
    let p = s.app.prompt.take().unwrap();
    assert_eq!((p.session.host.as_str(), p.username.as_str(), p.session.protocol), ("new.example.com", "me", Protocol::Ssh));
    assert!(p.remember_key.is_none(), "it isn't saved");
    assert!(!s.has("new.example.com"));
    // A tab of it can be saved: it was a dead end.
    let quick = p.session.clone();
    s.app.tabs.push(OpenTab { saved_host: String::new(), session: quick, inner: Box::new(Fake(TabStatus::Connected, None)), logged: "" });
    s.app.search.clear();
    s.menu("new.example.com");
    s.tap("Save as session…");
    assert_eq!(s.app.edit_session.as_ref().unwrap().host, "new.example.com");
}

fn logins(mut s: Studio) {
    // A refused login is asked for, not sent again.
    let key = secrets::session_key(&s.id("Media PC"));
    secrets::set(&key, "wrong").unwrap();
    s.open("Media PC", TabStatus::Closed(Some("The PC did not accept the user name or password. (error 0x807)".into())), None);
    let row = s.row("Media PC");
    s.tap_at(row, 2, NONE);
    let p = s.app.prompt.take().unwrap();
    assert!(p.refused && p.remember, "the new password replaces the wrong one");
    // Another end connects again with the saved one: this is refused here
    // because of the host, which shows that nothing was asked.
    s.app.tabs.clear();
    let id = s.id("Media PC");
    s.app.store.sessions.iter_mut().find(|x| x.id == id).unwrap().host = "-bad".into();
    s.open("Media PC", TabStatus::Closed(Some("The connection was lost.".into())), None);
    s.app.again(0);
    assert!(s.app.prompt.is_none() && s.app.status.0.contains("Not connected"));

    // A changed key is asked about, with the way on beside it.
    s.app.tabs.clear();
    s.open("Build box", TabStatus::Closed(Some(crate::term_tab::Problem::HostKeyChanged.message().into())), None);
    s.app.again(0);
    s.wait(0.1);
    assert!(s.sees("This computer's key has changed") && s.app.prompt.is_none());
    s.key(Key::Enter, NONE);
    assert!(s.app.list.ask.is_some(), "Enter alone doesn't throw a key away");
    s.key(Key::Escape, NONE);
    assert!(s.app.list.ask.is_none() && s.app.tabs.len() == 1);
    s.app.tabs.clear();
    s.menu("Build box");
    s.tap("Forget this computer's key…");
    assert!(s.sees("Your password stays saved."));
    s.key(Key::Escape, NONE);
    s.menu("Mac mini");
    assert!(!s.sees("Forget this computer's key…"), "VNC remembers none");
    s.key(Key::Escape, NONE);

    // "Connect with" uses another login this time only.
    let (work, home) = (s.app.store.credentials[0].id.clone(), s.app.store.credentials[1].id.clone());
    s.app.store.credentials[1].username = "home".into();
    let office = s.saved("Office PC").clone();
    s.app.apply(Action::ConnectWith(office.clone(), home.clone()));
    let p = s.app.prompt.take().unwrap();
    assert_eq!((p.username.as_str(), p.remember_key.clone()), ("home", Some(secrets::credential_key(&home))));
    // Its password is never kept under another user name, also when the login
    // is only the folder's.
    let folder = Session { credential_id: None, folder_login: true, ..office.clone() };
    s.app.folder_login("Office", Some(work.clone()), false);
    s.app.connect(folder);
    let mut p = s.app.prompt.take().unwrap();
    assert_eq!(p.remember_key, Some(secrets::credential_key(&work)));
    assert!(p.keep_key(&s.app.store).is_some());
    p.username = "someone.else".into();
    assert!(p.keep_key(&s.app.store).is_none());
    s.app.connect(office);
    assert_eq!(s.app.prompt.take().unwrap().remember_key.clone(), Some(secrets::credential_key(&work)));

    // The cursor goes to what is missing.
    s.app.store.sessions[1].username.clear();
    let files = s.app.store.sessions[1].clone();
    s.app.connect(files);
    s.wait(0.1);
    s.typed("bob");
    assert_eq!(s.app.prompt.as_ref().unwrap().username, "bob");
}

/// Settings > Vault: another way to unlock, in every direction that needs no
/// person at a fingerprint reader.
fn how_the_vault_unlocks(mac: bool) {
    const NEVER: &str = "No lock: it is always open for me on this computer";
    let pw = format!("{}-uncommon-walrus", store::new_id());
    let mut s = start_with(mac, &pw, false);
    s.app.select(Selection::Settings);
    s.wait(0.1);
    let off = || vault::with(|v| v.lock_off()).unwrap();
    s.tap(NEVER);
    assert!(s.sees("just this once") && !off(), "it is confirmed first");
    s.tap("A master password");
    assert!(!s.sees("just this once") && !off(), "picking the old one again gives up");
    // On a Mac this would write to the login keychain.
    if cfg!(windows) && vault::lock_off_allowed() {
        s.tap(NEVER);
        let at = s.find("Continue");
        s.tap_at(egui::pos2(at.x - 200.0, at.y), 1, NONE);
        s.typed("wrong");
        s.tap("Continue");
        assert!(!off() && s.sees("That password is wrong."));
        s.tap_at(egui::pos2(at.x - 200.0, at.y), 1, NONE);
        s.typed(&pw);
        s.tap("Continue");
        assert!(off() && s.sees("The vault lock is off."));
        s.tap("A master password");
        assert!(!off() && s.sees("The vault locks again"), "back without a question");
    }
    // From a passkey: a new password is chosen, checked while it is typed.
    if crate::passkey::unavailable().is_none() {
        let mut s = start_with(mac, &pw, true);
        s.app.select(Selection::Settings);
        s.wait(0.1);
        s.tap("A master password");
        assert!(s.sees("Choose the master password"));
        let at = s.find("Confirm master password");
        s.tap_at(at - vec2(0.0, 28.0), 1, NONE);
        s.typed("too short");
        assert!(s.sees("6 more characters needed."));
        s.tap("Cancel");
        assert!(!s.sees("Choose the master password") && vault::with(|v| v.has_local_passkey()).unwrap());
    }
}

fn locking(mut s: Studio) {
    let id = s.id("Media PC");
    let keys = [secrets::session_key(&id), secrets::session_ssh_key(&id)];
    for key in &keys {
        secrets::set(key, "secret").unwrap();
    }
    // Nothing of it stays behind, and all of it comes back.
    s.app.apply(Action::Delete(vec![id.clone()]));
    assert!(!keys.iter().any(|k| secrets::has(k)));
    s.app.undo();
    assert!(keys.iter().all(|k| secrets::get(k).as_deref() == Some("secret")));
    s.app.apply(Action::Delete(vec![id]));
    assert!(s.app.list.undo.is_some());
    // The button and the key lock at once, and an edit isn't lost.
    s.tap("Office PC");
    s.app.edit_session.as_mut().unwrap().notes = "half typed".into();
    s.key(Key::L, Modifiers::COMMAND);
    assert!(!vault::is_unlocked());
    s.app.wipe();
    assert!(s.app.list.undo.is_none() && s.app.list.typed.is_empty() && s.app.status.0.is_empty());
}
