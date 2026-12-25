//! Where two features meet: sessions in windows of their own, and deleting,
//! folders, the lock and settings while they run.

use super::super::super::{found_by, host_port, is_tailscale, Action, FolderDialog, Selection};
use super::*;
use crate::secrets;

/// Like `alone`, for the tests of this file.
fn apart(test: &str) {
    let dir = std::env::temp_dir().join(format!("rr-more-win-{}", store::new_id()));
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("app::own_windows::tests::more::{test}"), "--ignored", "--nocapture"])
        .env("RUSTREMOTE_DATA_DIR", &dir)
        .env(CHILD, "1")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
}

macro_rules! scenario {
    ($test:ident, $desk:ident, $body:block) => {
        mod $test {
            use super::*;

            #[test]
            fn run() {
                apart(concat!(stringify!($test), "::child"));
            }

            #[test]
            #[ignore]
            fn child() {
                if std::env::var_os(CHILD).is_none() {
                    return;
                }
                let mut $desk = Desk::new();
                $body
            }
        }
    };
}

fn ended(n: &Notes) -> bool {
    n.lock().unwrap().iter().any(|n| n == "disconnected" || n == "gone")
}

scenario!(deleting_a_session_closes_its_own_window_and_no_other, d, {
    let keep = d.open("keep", Protocol::Ssh);
    let gone = d.open("gone", Protocol::Vnc);
    assert!(d.app.save_store());
    let (stays, goes) = (d.app.tabs[0].session.id.clone(), d.app.tabs[1].session.id.clone());
    secrets::set(&secrets::session_key(&goes), "made-up").unwrap();
    d.app.change_place(1);
    d.app.change_place(0);
    d.main();
    assert_eq!(d.windows.len(), 2);

    d.app.apply(Action::DeleteSession(goes.clone()));
    d.main();
    assert!(take(&gone).ends_with(&["disconnected".into(), "gone".into()]));
    assert!(!ended(&keep));
    assert_eq!(d.windows.len(), 1);
    assert_eq!(d.app.tabs.iter().map(|t| t.session.id.clone()).collect::<Vec<_>>(), [stays]);
    assert!(!secrets::has(&secrets::session_key(&goes)));
});

scenario!(renaming_a_folder_keeps_its_sessions_running, d, {
    let tab = d.open("in a tab", Protocol::Ssh);
    let window = d.open("in a window", Protocol::Vnc);
    let other = d.open("elsewhere", Protocol::Ssh);
    for (i, group) in [(0, "work"), (1, "work"), (2, "home")] {
        d.app.store.sessions[i].group = group.into();
        d.app.tabs[i].session.group = group.into();
    }
    assert!(d.app.save_store());
    d.app.change_place(1);
    d.main();
    let id = d.only_window();

    d.app.folder_dialog = Some(FolderDialog { session: None, old: "work".into(), name: " مشاريع 2 ".into(), focus_requested: false });
    d.main();
    d.main();
    let enter = Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
    let raw = d.input(ViewportId::ROOT, Default::default(), vec![enter]);
    let app = &mut d.app;
    let _ = d.ctx.clone().run(raw, |ctx| eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest()));
    assert!(d.app.folder_dialog.is_none(), "Enter says OK");
    let groups: Vec<_> = d.app.store.sessions.iter().map(|s| s.group.clone()).collect();
    assert_eq!(groups, ["مشاريع 2", "مشاريع 2", "home"]);
    d.main();
    assert_eq!(d.only_window(), id, "the same window");
    assert!(!ended(&tab) && !ended(&window));

    d.app.apply(Action::DisconnectAll("مشاريع 2".into()));
    d.main();
    assert!(ended(&tab) && ended(&window) && !ended(&other));
    assert!(d.windows.is_empty() && d.app.tabs.len() == 1);
});

scenario!(connect_all_opens_nothing_twice, d, {
    let a = d.open("a", Protocol::Vnc);
    let b = d.open("b", Protocol::Ssh);
    for s in d.app.store.sessions.iter_mut().take(2) {
        s.group = "g".into();
    }
    assert!(d.app.save_store());
    d.app.change_place(0);
    d.main();
    d.app.apply(Action::ConnectAll("g".into()));
    d.app.apply(Action::ConnectAll("g".into()));
    assert!(d.app.queue.is_empty());
    d.main();
    assert!(d.app.prompt.is_none() && d.app.tabs.len() == 2 && d.windows.len() == 1);
    assert!(!ended(&a) && !ended(&b));
});

scenario!(locking_keeps_every_window_running_and_starts_nothing, d, {
    let a = d.open("secret name a", Protocol::Vnc);
    let b = d.open("secret name b", Protocol::Ssh);
    let tab = d.open("secret name c", Protocol::Ssh);
    assert!(d.app.save_store());
    d.app.change_place(0);
    d.app.change_place(1);
    d.main();
    assert_eq!(d.windows.len(), 2);
    let ids: Vec<_> = d.windows.keys().copied().collect();
    vault::lock().unwrap();
    for n in [&a, &b, &tab] {
        take(n);
    }
    d.main();
    for id in &ids {
        find(*id).unwrap().borrow_mut().ask = Some(Ask::Reconnect);
    }
    d.main();
    assert!(d.app.prompt.is_none() && d.app.tabs.len() == 3 && d.app.store.sessions.is_empty());
    assert_eq!(d.windows.len(), 2);
    for id in &ids {
        let text = d.window(*id, Default::default(), typed("x"));
        assert!(text.contains("locked") && !text.contains("secret name"), "{text}");
        assert!(!d.windows[id].builder.title.as_deref().unwrap().contains("secret"));
    }
    for n in [&a, &b, &tab] {
        let seen = take(n);
        assert!(seen.iter().all(|e| e == "hidden"), "{seen:?}");
    }
});

scenario!(a_session_changed_to_one_that_must_be_a_tab_leaves_its_window, d, {
    let old = d.open("pc", Protocol::Vnc);
    d.app.change_place(0);
    d.main();
    assert_eq!(d.windows.len(), 1);
    let mut s = d.app.tabs[0].session.clone();
    s.protocol = Protocol::CloudPc;
    d.app.tabs[0].inner.disconnect();
    let new = Notes::default();
    let inner = keep(d.app.tabs.first(), &s, Box::new(FakeTab { notes: new.clone(), status: TabStatus::Connected }));
    assert!(inner.window().is_none());
    d.app.tabs[0] = OpenTab { session: s, inner, logged: "", saved_host: "h".into() };
    d.app.front(0);
    d.main();
    assert!(d.windows.is_empty() && d.app.active_tab == Some(0));
    assert!(take(&old).ends_with(&["gone".into()]));
    assert!(take(&new).contains(&"drawn as a tab".to_string()));
});

scenario!(changing_settings_leaves_running_sessions_where_they_are, d, {
    let tab = d.open("a", Protocol::Ssh);
    let window = d.open("b", Protocol::Vnc);
    assert!(d.app.save_store());
    d.app.change_place(1);
    d.main();
    let id = d.only_window();
    d.app.apply(Action::Select(Selection::Settings));
    d.app.edit_settings.open_in_tabs = false;
    d.app.apply(Action::Select(Selection::None));
    assert!(!d.app.store.settings.open_in_tabs);
    d.main();
    assert_eq!(d.only_window(), id);
    assert_eq!(d.app.tabs.len(), 2);
    for i in 0..2 {
        let s = d.app.store.sessions[i].clone();
        d.app.connect(s);
    }
    assert!(d.app.tabs.len() == 2 && d.app.connections.is_empty() && d.app.prompt.is_none());
    assert!(!ended(&tab) && !ended(&window));
});

#[test]
fn quick_connect_takes_any_text_without_breaking_it_apart() {
    let long = "é".repeat(5000);
    for (typed, host, port) in [
        ("", "", 3389),
        ("   ", "", 3389),
        (":22", "", 22),
        ("pc:", "pc:", 3389),
        ("pc:65535", "pc", 65535),
        ("pc:65536", "pc:65536", 3389),
        ("pc:-1", "pc:-1", 3389),
        ("pc:abc", "pc:abc", 3389),
        ("сервер:5901", "сервер", 5901),
        ("🦀:1", "🦀", 1),
        ("خادم", "خادم", 3389),
        ("a\nb:2", "a\nb", 2), // refused later, by `validate`
        ("\u{3000}pc\u{a0}", "pc", 3389),
        ("[", "[", 3389),
        ("[]", "", 3389),
        ("[::1]x", "[::1]x", 3389),
        ("::1", "::1", 3389),
        (long.as_str(), long.as_str(), 3389),
    ] {
        assert_eq!(host_port(typed, 3389), (host.to_string(), port), "{typed:.30?}");
    }
}

#[test]
fn only_addresses_tailscale_hands_out_count_as_tailscale() {
    for yes in ["100.64.0.0", "100.127.255.255"] {
        assert!(is_tailscale(yes), "{yes}");
    }
    for no in ["", "100.63.255.255", "100.128.0.0", "101.64.0.1", "100.64.0.1 ", "100.64.0.1:22", "100.064.0.1", "100.64.example.com", "１００.64.0.1"] {
        assert!(!is_tailscale(no), "{no:?}");
    }
}

#[test]
fn search_finds_sessions_by_name_address_or_folder_in_any_script() {
    let s = Session { name: "Бухгалтерия ÉTAGE".into(), host: "Box.Example".into(), group: "مكتب 🧪".into(), ..Session::default() };
    for q in ["", "бухгал", "étage", "box.ex", "مكتب", "🧪"] {
        assert!(found_by(&s, q), "{q}");
    }
    for q in ["rdp", "zzz", "éta ge"] {
        assert!(!found_by(&s, q), "{q}");
    }
}
