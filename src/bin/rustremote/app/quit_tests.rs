use super::super::OpenTab;
use super::*;
use crate::store::{self, Protocol, Session};
use crate::tabs::{TabHost, TabSession};
use crate::vault::{self, KdfParams, Vault};
use eframe::egui::{Event, Key, Modifiers, RawInput, Rect, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use std::rc::Rc;

const CHILD: &str = "RUSTREMOTE_QUIT_TEST";

/// Runs a scenario in a process of its own: vault and data folder are global.
fn alone(test: &str) {
    let dir = std::env::temp_dir().join(format!("rr-quit-{}", store::new_id()));
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("app::quit::tests::{test}"), "--ignored", "--nocapture"])
        .env("RUSTREMOTE_DATA_DIR", &dir)
        .env(CHILD, "1")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
}

type Shared = Rc<Cell<(bool, u32)>>;

/// Connected until told otherwise; counts the keys that reach it.
struct Fake(Shared);

impl TabSession for Fake {
    fn ui(&mut self, ui: &mut egui::Ui, _: &TabHost) {
        let r = ui.allocate_response(ui.available_size(), egui::Sense::click());
        // Like the terminal: takes the keyboard when nobody has it.
        if ui.memory(|m| m.focused().is_none()) {
            r.request_focus();
        }
        if r.has_focus() {
            let keys = ui.input(|i| i.events.iter().filter(|e| matches!(e, Event::Key { pressed: true, .. })).count());
            let (live, n) = self.0.get();
            self.0.set((live, n + keys as u32));
        }
    }
    fn status(&self) -> TabStatus {
        if self.0.get().0 { TabStatus::Connected } else { TabStatus::Closed(None) }
    }
    fn disconnect(&mut self) {
        self.0.set((false, self.0.get().1));
    }
}

fn unlock(app: &mut App) {
    let dir = store::data_dir().join(store::new_id());
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = Vault::create(&dir, &store::new_id().repeat(2), KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap();
    v.set_lock_with_windows(false).unwrap(); // the test computer's screen may be locked
    vault::install(v);
    app.gate.set_unlocked();
}

fn open(app: &mut App, name: &str) -> Shared {
    let shared: Shared = Rc::new(Cell::new((true, 0)));
    let session = Session { name: name.into(), host: "h".into(), protocol: Protocol::Ssh, ..Session::default() };
    app.store.sessions.push(session.clone());
    app.tabs.push(OpenTab { session, inner: Box::new(Fake(shared.clone())), logged: "", saved_host: "h".into() });
    app.active_tab = Some(app.tabs.len() - 1);
    shared
}

struct Desk {
    ctx: egui::Context,
    app: App,
    time: f64,
}

impl Desk {
    /// Draws the main window; returns its words and what it asks of the system.
    fn frame(&mut self, close: bool, key: Option<Key>) -> (String, Vec<ViewportCommand>) {
        self.time += 0.1;
        let info = ViewportInfo { events: if close { vec![ViewportEvent::Close] } else { vec![] }, ..Default::default() };
        let events = key.iter().flat_map(|&key| [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE })).collect();
        let raw = RawInput {
            viewports: [(ViewportId::ROOT, info)].into_iter().collect(),
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let mut out = self.ctx.clone().run(raw, |ctx| app.draw(ctx, None));
        fn words(s: &egui::Shape, out: &mut String) {
            match s {
                egui::Shape::Text(t) => *out += &format!("{}\n", t.galley.text()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| words(s, out)),
                _ => {}
            }
        }
        let mut text = String::new();
        out.shapes.iter().for_each(|s| words(&s.shape, &mut text));
        (text, out.viewport_output.remove(&ViewportId::ROOT).unwrap().commands)
    }
}

#[test]
fn asks_before_open_sessions_end() {
    alone("asking");
}

#[test]
#[ignore]
fn asking() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    use ViewportCommand::{CancelClose, Close};
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    let mut d = Desk { app: App::with_window(ctx.clone(), 0), ctx, time: 0.0 };
    let closes = |c: &[ViewportCommand]| (c.contains(&CancelClose), c.contains(&Close));

    // Nothing open: it just closes, also while locked.
    assert_eq!(closes(&d.frame(true, None).1), (false, false));
    unlock(&mut d.app);
    assert_eq!(closes(&d.frame(true, None).1), (false, false));

    let (one, two) = (open(&mut d.app, "One"), open(&mut d.app, "Two"));
    d.frame(false, None);
    d.frame(false, Some(Key::A));
    assert_eq!(two.get().1, 1, "typing reaches the session in front");

    // One of them in a window of its own counts too.
    d.app.change_place(0);
    let (_, c) = d.frame(true, None);
    assert_eq!(closes(&c), (true, false));
    assert!(c.contains(&ViewportCommand::Minimized(false)) || d.frame(false, None).1.contains(&ViewportCommand::Minimized(false)), "comes to the front");
    let (text, _) = d.frame(false, None);
    assert!(text.contains(&format!("Quit {}?", rustremote::NAME)) && text.contains("2 sessions are open. Quitting ends them."), "{text}");
    d.frame(false, Some(Key::A));
    assert_eq!(two.get().1, 1, "not while the question is there");
    // Closing again doesn't get around it, Escape leaves everything as it was.
    assert_eq!(closes(&d.frame(true, None).1), (true, false));
    assert_eq!(closes(&d.frame(false, Some(Key::Escape)).1), (false, false));
    let (text, _) = d.frame(false, None);
    assert!(!text.contains("Quitting ends"), "{text}");
    assert!(one.get().0 && two.get().0);

    // Locked: the same question.
    d.app.gate.lock_now();
    d.frame(true, None);
    let (text, _) = d.frame(false, None);
    assert!(text.contains("2 sessions are open."), "{text}");
    d.frame(false, Some(Key::Escape));

    // One ended: the question counts what is left. Enter quits.
    one.set((false, 0));
    d.frame(true, None);
    let (text, _) = d.frame(false, None);
    assert!(text.contains("1 session is open. Quitting ends it."), "{text}");
    assert_eq!(closes(&d.frame(false, Some(Key::Enter)).1), (false, true));
    assert_eq!(closes(&d.frame(true, None).1), (false, false), "and now it closes");
}

#[test]
#[ignore]
fn ending() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    let mut d = Desk { app: App::with_window(ctx.clone(), 0), ctx, time: 0.0 };
    // They end while the question is on screen: nothing left to ask.
    let one = open(&mut d.app, "One");
    d.frame(true, None);
    one.set((false, 0));
    assert!(d.frame(false, None).1.contains(&ViewportCommand::Close));
    // An update the user started doesn't ask.
    open(&mut d.app, "Two");
    for_sure();
    assert!(!d.frame(true, None).1.contains(&ViewportCommand::CancelClose));
}

#[test]
fn no_question_without_a_reason() {
    alone("ending");
}
