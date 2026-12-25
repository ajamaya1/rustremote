use super::*;
use crate::store::{self, VncOptions};
use crate::vault::{self, KdfParams, Vault};
use eframe::egui::{Context, Event, Key, Modifiers, PointerButton, RawInput, Rect, ViewportIdMap};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Mutex;

const CHILD: &str = "RUSTREMOTE_WINDOWS_TEST";

/// Runs a scenario in a process of its own: vault and data folder are global.
fn alone(test: &str) {
    let dir = std::env::temp_dir().join(format!("rr-win-{}", store::new_id()));
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("app::own_windows::tests::{test}"), "--ignored", "--nocapture"])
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

type Notes = Arc<Mutex<Vec<String>>>;

/// Writes down what happens to it.
struct FakeTab {
    notes: Notes,
    status: TabStatus,
}

impl FakeTab {
    fn note(&self, t: impl Into<String>) {
        self.notes.lock().unwrap().push(t.into());
    }
}

impl TabSession for FakeTab {
    fn ui(&mut self, ui: &mut egui::Ui, _: &TabHost) {
        self.note(if ui.ctx().viewport_id() == ViewportId::ROOT { "drawn as a tab" } else { "drawn in a window" });
        for e in ui.input(|i| i.events.clone()) {
            if let Event::Text(t) = e {
                self.note(format!("typed {t}"));
            }
        }
    }
    fn hidden(&mut self) {
        self.note("hidden");
    }
    fn moved(&mut self, to: ViewportId) {
        self.note(if to == ViewportId::ROOT { "moved to the main window" } else { "moved to a window" });
    }
    fn status(&self) -> TabStatus {
        self.status.clone()
    }
    fn disconnect(&mut self) {
        self.note("disconnected");
    }
}
impl Drop for FakeTab {
    fn drop(&mut self) {
        self.note("gone");
    }
}

/// The app with stand-ins for the system's windows.
struct Desk {
    ctx: Context,
    app: App,
    windows: ViewportIdMap<egui::ViewportOutput>,
    time: f64,
}

impl Desk {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.set_embed_viewports(false);
        let mut app = App::with_window(ctx.clone(), 0);
        unlock(&mut app);
        Self { ctx, app, windows: Default::default(), time: 0.0 }
    }
    fn input(&mut self, id: ViewportId, info: ViewportInfo, events: Vec<Event>) -> RawInput {
        self.time += 0.1;
        RawInput {
            viewport_id: id,
            viewports: [(id, info)].into_iter().collect(),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        }
    }
    /// Draws the main window.
    fn main(&mut self) {
        let raw = self.input(ViewportId::ROOT, Default::default(), vec![]);
        let app = &mut self.app;
        let out = self.ctx.clone().run(raw, |ctx| eframe::App::update(app, ctx, &mut eframe::Frame::_new_kittest()));
        self.windows = out.viewport_output;
        self.windows.remove(&ViewportId::ROOT);
    }
    /// Draws a session's window; returns the words in it.
    fn window(&mut self, id: ViewportId, info: ViewportInfo, events: Vec<Event>) -> String {
        let cb = self.windows[&id].viewport_ui_cb.clone().expect("draws by itself");
        let raw = self.input(id, info, events);
        let out = self.ctx.clone().run(raw, |ctx| cb(ctx));
        fn words(s: &egui::Shape, out: &mut String) {
            match s {
                egui::Shape::Text(t) => *out += &format!("{}\n", t.galley.text()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| words(s, out)),
                _ => {}
            }
        }
        let mut text = String::new();
        out.shapes.iter().for_each(|s| words(&s.shape, &mut text));
        text
    }
    fn open(&mut self, name: &str, protocol: Protocol) -> Notes {
        let notes = Notes::default();
        let session = Session { name: name.into(), host: "h".into(), protocol, ..Session::default() };
        self.app.store.sessions.push(session.clone());
        let inner = Box::new(FakeTab { notes: notes.clone(), status: TabStatus::Connected });
        self.app.tabs.push(OpenTab { session, inner, logged: "", saved_host: "h".into() });
        self.app.active_tab = Some(self.app.tabs.len() - 1);
        notes
    }
    fn only_window(&self) -> ViewportId {
        assert_eq!(self.windows.len(), 1);
        *self.windows.keys().next().unwrap()
    }
}

fn take(n: &Notes) -> Vec<String> {
    let mut v = std::mem::take(&mut *n.lock().unwrap());
    v.dedup();
    v
}

fn typed(t: &str) -> Vec<Event> {
    vec![Event::Text(t.into())]
}

/// Clicks a word in a window that was just drawn.
fn click(d: &mut Desk, id: ViewportId, word: &str) {
    let mut at = None;
    let cb = d.windows[&id].viewport_ui_cb.clone().unwrap();
    let raw = d.input(id, Default::default(), vec![]);
    let out = d.ctx.clone().run(raw, |ctx| cb(ctx));
    for s in &out.shapes {
        if let egui::Shape::Text(t) = &s.shape {
            if t.galley.text() == word {
                at = Some(t.visual_bounding_rect().center());
            }
        }
    }
    let pos = at.unwrap_or_else(|| panic!("no \"{word}\""));
    let press = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    d.window(id, Default::default(), vec![Event::PointerMoved(pos)]);
    d.window(id, Default::default(), vec![press(true)]);
    d.window(id, Default::default(), vec![press(false)]);
}

#[test]
fn sessions_in_their_own_windows() {
    alone("windows_scenario");
}

#[test]
#[ignore]
fn windows_scenario() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut d = Desk::new();
    let other = d.open("other", Protocol::Ssh);
    let notes = d.open("mac", Protocol::Vnc);
    d.main();
    d.main();
    assert!(d.windows.is_empty() && take(&notes) == ["drawn as a tab"]);
    take(&other);

    // Out: same session, nothing disconnected, the main window shows another.
    d.app.change_place(1);
    assert_eq!(take(&notes), ["hidden", "moved to a window"]);
    d.main();
    let id = d.only_window();
    assert_eq!(d.app.active_tab, Some(0));
    assert_eq!(d.windows[&id].builder.title.as_deref(), Some(format!("mac - {NAME}").as_str()));
    let text = d.window(id, Default::default(), typed("a"));
    assert!(text.contains("Back to a tab") && text.contains("Full screen") && !text.contains("Reconnect"), "{text}");
    assert_eq!(take(&notes), ["drawn in a window", "typed a"]);
    // Asking for it shows its window, not an empty tab.
    let again = d.app.tabs[1].session.clone();
    d.app.apply(super::super::Action::Show(again.id.clone()));
    d.app.connect(again.clone());
    assert_eq!((d.app.active_tab, d.app.tabs.len()), (Some(0), 2));
    d.main();
    assert!(d.windows[&id].commands.contains(&ViewportCommand::Focus));

    // The Mac's menu bar has to know who has the keyboard.
    let focus = |f| ViewportInfo { focused: Some(f), ..Default::default() };
    d.window(id, focus(true), vec![]);
    assert_eq!(with_keyboard(), Some(id));
    d.window(id, focus(false), vec![]);
    assert_eq!(with_keyboard(), None);
    d.window(id, focus(true), vec![]);
    take(&notes);

    // Typing there counts as using the app.
    assert!(last_used().is_none(), "the main window has just asked");
    d.window(id, Default::default(), typed("b"));
    assert!(last_used().is_some_and(|t| t < Duration::from_secs(5)));
    d.window(id, Default::default(), vec![]);
    assert!(last_used().is_none());
    take(&notes);

    // Locked: no picture, no name, and nothing typed gets through.
    vault::lock().unwrap();
    let text = d.window(id, Default::default(), typed("secret"));
    assert!(text.contains(&format!("{NAME} is locked")) && !text.contains("Back to a tab"), "{text}");
    assert_eq!(take(&notes), ["hidden"]);
    d.main();
    assert!(!d.app.gate.is_unlocked());
    assert_eq!(d.windows[&id].builder.title.as_deref(), Some(format!("Locked - {NAME}").as_str()));
    assert!(d.app.store.sessions.is_empty());
    // What was asked just before locking isn't done afterwards.
    find(id).unwrap().borrow_mut().ask = Some(Ask::BackToTab);
    d.main();
    assert_eq!(d.only_window(), id);
    click(&mut d, id, "Unlock in the main window");
    assert_eq!(find(id).unwrap().borrow().ask, Some(Ask::MainWindow));
    d.main();
    assert!(!take(&notes).iter().any(|n| n.contains("drawn") || n.contains("typed")));
    unlock(&mut d.app);
    d.main();
    d.window(id, Default::default(), typed("c"));
    assert_eq!(take(&notes), ["drawn in a window", "typed c"]);

    // Back, still the same session.
    click(&mut d, id, "Back to a tab");
    take(&notes);
    d.main();
    assert!(d.windows.is_empty() && d.app.active_tab == Some(1));
    assert_eq!(with_keyboard(), None);
    assert_eq!(take(&notes), ["hidden", "moved to the main window", "drawn as a tab"]);

    // Closing the window ends the session, also while locked, without asking.
    for locked in [false, true] {
        let notes = if locked { d.open("mac2", Protocol::Vnc) } else { notes.clone() };
        let i = d.app.active_tab.unwrap();
        let n = d.app.tabs.len();
        d.app.change_place(i);
        d.main();
        let id = d.only_window();
        if locked {
            vault::lock().unwrap();
        }
        d.window(id, ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() }, vec![]);
        take(&notes);
        d.main();
        assert!(d.windows.is_empty() && d.app.tabs.len() == n - 1);
        let end = take(&notes);
        assert!(end.ends_with(&["disconnected".into(), "gone".into()]), "{end:?}");
        if locked {
            unlock(&mut d.app);
        }
    }
    assert!(!take(&other).iter().any(|n| n.contains("disconnected")), "the other one goes on");

    // Disconnecting from the list ends it, as with a tab.
    let notes = d.open("mac3", Protocol::Vnc);
    d.app.change_place(1);
    d.main();
    let s = d.app.tabs[1].session.clone();
    d.app.apply(super::super::Action::Disconnect(vec![s.id]));
    assert!(take(&notes).ends_with(&["disconnected".into(), "gone".into()]));
    d.main();
    assert!(d.windows.is_empty() && d.app.tabs.len() == 1);

    // Reconnecting stays in the window; the old connection is gone.
    let old = d.open("mac4", Protocol::Vnc);
    d.app.change_place(1);
    d.main();
    let id = d.only_window();
    let new = Notes::default();
    let s = d.app.tabs[1].session.clone();
    d.app.tabs[1].inner.disconnect();
    let inner = keep(d.app.tabs.get(1), &s, Box::new(FakeTab { notes: new.clone(), status: TabStatus::Closed(Some("why".into())) }));
    d.app.tabs[1].inner = inner;
    assert_eq!((take(&old).last().unwrap().as_str(), take(&new)), ("gone", vec!["moved to a window".to_string()]));
    d.main();
    assert_eq!(d.only_window(), id);
    // A session that ended can be started again from there; the login is
    // asked for in the main window.
    let text = d.window(id, Default::default(), vec![]);
    assert!(text.contains("Ended: why") && text.contains("Reconnect as…"), "{text}");
    click(&mut d, id, "Reconnect as…");
    d.main();
    assert!(d.app.prompt.take().is_some_and(|p| p.session.id == s.id));

    // The last tab leaves in full screen: the main window goes back to normal.
    d.app.close_tab(1);
    d.app.active_tab = Some(0);
    d.app.set_focus_mode(true);
    d.app.change_place(0);
    assert!(!d.app.focus_mode && d.app.active_tab.is_none());
    d.main();
    // Quitting ends what is in a window too.
    take(&other);
    drop(d.app);
    assert_eq!(take(&other).last().unwrap(), "gone");
}

#[test]
fn sizes_and_places_are_remembered() {
    alone("places_scenario");
}

#[test]
#[ignore]
fn places_scenario() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let mut d = Desk::new();
    let _notes = d.open("mac", Protocol::Vnc);
    let at = |x: f32, y: f32, w: f32, h: f32| ViewportInfo {
        outer_rect: Some(Rect::from_min_size(Pos2::new(x, y), Vec2::new(w + 2.0, h + 30.0))),
        inner_rect: Some(Rect::from_min_size(Pos2::new(x + 1.0, y + 30.0), Vec2::new(w, h))),
        ..Default::default()
    };
    d.app.change_place(0);
    d.main();
    let id = d.only_window();
    assert_eq!(d.windows[&id].builder.position, None);
    d.window(id, at(50.0, 60.0, 640.0, 480.0), vec![]);
    // Full screen isn't a size to remember, and the window isn't told to move.
    d.window(id, ViewportInfo { fullscreen: Some(true), ..at(0.0, 0.0, 1920.0, 1080.0) }, vec![]);
    d.main();
    assert_eq!(d.windows[&id].builder.inner_size, Some(Vec2::new(1024.0, 700.0)));
    d.app.change_place(0);
    d.main();
    d.app.change_place(0);
    d.main();
    let id2 = d.only_window();
    assert_ne!(id, id2);
    let b = &d.windows[&id2].builder;
    assert_eq!((b.position, b.inner_size), (Some(Pos2::new(50.0, 60.0)), Some(Vec2::new(640.0, 480.0))));
}

#[test]
fn what_stays_in_tabs() {
    let s = |protocol| Session { protocol, ..Session::default() };
    assert!(can_move(&s(Protocol::Vnc)) && can_move(&s(Protocol::Ssh)));
    assert_eq!(can_move(&s(Protocol::Rdp)), !cfg!(windows));
    assert!(!can_move(&s(Protocol::CloudPc)));
    // The menu says so.
    for (protocol, stays) in [(Protocol::Vnc, false), (Protocol::Rdp, cfg!(windows)), (Protocol::CloudPc, true)] {
        let inner = Box::new(FakeTab { notes: Default::default(), status: TabStatus::Connected });
        let t = OpenTab { session: s(protocol), inner, logged: "", saved_host: String::new() };
        let out = Context::default().run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| assert!(!menu(ui, &t)));
        });
        let text = format!("{:?}", out.shapes);
        assert!(text.contains("Move to its own window"));
        assert_eq!(text.contains("sessions stay in tabs."), stays);
    }
}

// ------------------------------------------------- with real windows ---

/// A VNC server with a moving picture. Notes the keys it gets and its end.
fn serve(l: TcpListener, colour: [u8; 3], pause: Duration, notes: Notes) {
    let (w, h) = (1280u16, 800u16);
    let read = |s: &mut TcpStream, n: usize| -> std::io::Result<Vec<u8>> {
        let mut v = vec![0; n];
        s.read_exact(&mut v)?;
        Ok(v)
    };
    let run = |mut s: TcpStream| -> std::io::Result<()> {
        s.write_all(b"RFB 003.889\n")?;
        read(&mut s, 12)?;
        s.write_all(&[1, 1])?;
        read(&mut s, 1)?;
        s.write_all(&0u32.to_be_bytes())?;
        read(&mut s, 1)?;
        let mut init = [w.to_be_bytes(), h.to_be_bytes()].concat();
        init.extend([32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, 0, 0, 0, 1, b't']);
        s.write_all(&init)?;
        let mut n = 0usize;
        loop {
            match read(&mut s, 1)?[0] {
                0 => drop(read(&mut s, 19)?),
                2 => {
                    let c = read(&mut s, 3)?;
                    read(&mut s, u16::from_be_bytes([c[1], c[2]]) as usize * 4)?;
                }
                3 => {
                    read(&mut s, 9)?;
                    std::thread::sleep(pause);
                    n += 1;
                    let mut m = vec![0u8, 0, 0, 1, 0, 0, 0, 0];
                    m.extend([w.to_be_bytes(), h.to_be_bytes()].concat());
                    m.extend(0i32.to_be_bytes());
                    for y in 0..h as usize {
                        for x in 0..w as usize {
                            let bar = (x + y + n * 8) % 160 < 40;
                            m.extend(if bar { [230, 230, 230, 0] } else { [colour[2], colour[1], colour[0], 0] });
                        }
                    }
                    s.write_all(&m)?;
                }
                4 => {
                    let k = read(&mut s, 7)?;
                    notes.lock().unwrap().push(format!("{} {:x}", if k[0] == 1 { "down" } else { "up" }, u32::from_be_bytes([k[3], k[4], k[5], k[6]])));
                }
                5 => drop(read(&mut s, 5)?),
                6 => {
                    let c = read(&mut s, 7)?;
                    read(&mut s, u32::from_be_bytes([c[3], c[4], c[5], c[6]]) as usize)?;
                }
                t => panic!("message {t}"),
            }
        }
    };
    let _ = run(l.accept().unwrap().0);
    notes.lock().unwrap().push("ended".into());
}

fn bmp(path: std::path::PathBuf, img: &egui::ColorImage) {
    let [w, h] = img.size;
    let mut out = b"BM".to_vec();
    for v in [54 + w * h * 4, 0, 54, 40, w, h, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        out.extend((v as u32).to_le_bytes());
    }
    for y in (0..h).rev() {
        out.extend(img.pixels[y * w..(y + 1) * w].iter().flat_map(|p| [p.b(), p.g(), p.r(), 255]));
    }
    std::fs::write(path, out).unwrap();
}

struct Real {
    app: App,
    out: std::path::PathBuf,
    fast: Notes,
    slow: Notes,
    step: usize,
    since: Instant,
    /// Redraws and the biggest gap between two, by window.
    drawn: HashMap<ViewportId, (u32, Instant, Duration)>,
    pictures: HashMap<ViewportId, Arc<egui::ColorImage>>,
    inject: Option<(ViewportId, Vec<Event>)>,
    /// For the pretended keyboard focus.
    focus: Option<ViewportId>,
    ids: Vec<ViewportId>,
    place: Option<ViewportInfo>,
    /// Drawing this window takes long.
    heavy: Option<ViewportId>,
}

impl Real {
    fn id(&self, i: usize) -> ViewportId {
        self.app.tabs[i].inner.window().unwrap()
    }
    fn shoot(&mut self, ctx: &Context) {
        self.pictures.clear();
        for id in std::iter::once(ViewportId::ROOT).chain(self.app.tabs.iter().filter_map(|t| t.inner.window())) {
            ctx.send_viewport_cmd_to(id, ViewportCommand::Screenshot(Default::default()));
        }
    }
    /// Saves the pictures once all are there.
    fn save(&mut self, name: &str, want: usize) -> bool {
        if self.pictures.len() < want {
            return false;
        }
        for (id, img) in &self.pictures {
            let who = self.ids.iter().position(|i| i == id).map_or("main".into(), |n| format!("window{n}"));
            bmp(self.out.join(format!("{name}-{who}.bmp")), img);
        }
        true
    }
    fn rates(&self, what: &str) {
        let s = self.since.elapsed().as_secs_f64();
        for (id, (n, _, gap)) in &self.drawn {
            let who = self.ids.iter().position(|i| i == id).map_or("main".into(), |n| format!("window{n}"));
            println!("{what}: {who} drawn {:.0} times/s, longest gap {} ms", *n as f64 / s, gap.as_millis());
        }
    }
}

impl eframe::App for Real {
    /// Called for every window.
    fn raw_input_hook(&mut self, _: &Context, raw: &mut RawInput) {
        let id = raw.viewport_id;
        if self.since.elapsed() > Duration::from_secs(35) {
            self.rates("only these are still drawn");
            std::process::exit(1);
        }
        if self.heavy == Some(id) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let d = self.drawn.entry(id).or_insert((0, Instant::now(), Duration::ZERO));
        *d = (d.0 + 1, Instant::now(), d.2.max(d.1.elapsed()));
        for e in &raw.events {
            if let Event::Screenshot { image, .. } = e {
                self.pictures.insert(id, image.clone());
            }
        }
        if let Some(f) = self.focus {
            raw.focused = f == id;
            raw.viewports.get_mut(&id).unwrap().focused = Some(f == id);
        }
        if self.inject.as_ref().is_some_and(|(i, _)| *i == id) {
            raw.events.extend(self.inject.take().unwrap().1);
        }
        if self.app.tabs.get(2).and_then(|t| t.inner.window()) == Some(id) {
            self.place = raw.viewports.get(&id).cloned();
        }
    }

    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        eframe::App::update(&mut self.app, ctx, frame);
        let t = self.since.elapsed().as_secs_f32();
        if t > 30.0 {
            println!("stuck at step {}, {} pictures, {:?}", self.step, self.pictures.len(), self.fast.lock().unwrap());
            std::process::exit(1);
        }
        let connected = |a: &App| a.tabs.iter().all(|t| t.inner.status() == TabStatus::Connected);
        let key = |k, pressed| Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        let has = |n: &Notes, t: &str| n.lock().unwrap().iter().any(|x| x == t);
        let done = match self.step {
            0 => {
                self.app.active_tab = Some(0);
                t > 1.5 && connected(&self.app) && {
                    self.shoot(ctx);
                    true
                }
            }
            1 => self.save("1-tabs", 1) && {
                for i in 0..3 {
                    self.app.change_place(i);
                }
                self.ids = (0..3).map(|i| self.id(i)).collect();
                true
            },
            2 => t > 2.0 && {
                self.shoot(ctx);
                true
            },
            3 => self.save("2-windows", 4) && {
                self.drawn.clear();
                true
            },
            4 => t > 4.0 && {
                self.rates("open");
                for (i, n) in [(0, "fast"), (1, "slow")] {
                    println!("{n}: {:?}", self.app.tabs[i].inner.log());
                }
                self.focus = Some(self.id(0));
                self.fast.lock().unwrap().clear();
                true
            },
            // A key held down when the vault locks is let go. The slow one is
            // view only: it never gets a key.
            5 => t > 0.5 && {
                self.focus = Some(self.id(1));
                self.inject = Some((self.id(1), vec![key(Key::ArrowUp, true), key(Key::ArrowUp, false)]));
                true
            },
            6 => t > 0.7 && {
                assert!(self.inject.is_none() && self.slow.lock().unwrap().is_empty());
                self.focus = Some(self.id(0));
                assert_eq!(with_keyboard(), Some(self.id(1)), "until the next one is drawn");
                assert!(ctx.fonts(|f| f.has_glyphs(&egui::FontId::proportional(14.0), "↗")));
                #[cfg(windows)]
                {
                    let h: std::collections::BTreeSet<isize> = (0..3).map(|i| find(self.id(i)).unwrap().borrow().hwnd).collect();
                    assert!(h.len() == 3 && !h.contains(&0) && !h.contains(&self.app.parent_hwnd), "{h:?}");
                }
                self.inject = Some((self.id(0), vec![key(Key::ArrowUp, true)]));
                true
            },
            7 => has(&self.fast, "down ff52") && {
                vault::lock().unwrap();
                true
            },
            8 => t > 0.7 && {
                assert!(has(&self.fast, "up ff52"), "let go");
                self.fast.lock().unwrap().clear();
                self.inject = Some((self.id(0), vec![key(Key::ArrowDown, true), Event::Text("x".into())]));
                self.shoot(ctx);
                true
            },
            9 => t > 1.0 && self.save("3-locked", 4) && {
                assert!(self.fast.lock().unwrap().is_empty(), "nothing typed gets through");
                unlock(&mut self.app);
                // Only the minimised main window can lock the vault later on.
                // On a Mac it is closed, which leaves the app running.
                ctx.send_viewport_cmd(if cfg!(target_os = "macos") { ViewportCommand::Close } else { ViewportCommand::Minimized(true) });
                true
            },
            10 => t > 1.5 && {
                self.drawn.clear();
                true
            },
            11 => t > 3.0 && {
                self.rates("main minimised");
                #[cfg(windows)]
                // SAFETY: a query.
                assert_ne!(unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(self.app.parent_hwnd) }, 0);
                #[cfg(target_os = "macos")]
                assert!(!main_is_open(), "closed");
                let n = self.drawn[&ViewportId::ROOT].0;
                assert!(n >= 4, "the main window still looks after the rest: {n}");
                // Closing works meanwhile.
                ctx.send_viewport_cmd_to(self.id(1), ViewportCommand::Close);
                true
            },
            12 => self.app.tabs.len() == 2 && has(&self.slow, "ended") && {
                self.app.change_place(0); // also brings the main window back
                true
            },
            13 => t > 1.5 && {
                self.shoot(ctx);
                true
            },
            14 => self.save("4-one-back", 2) && {
                assert!(connected(&self.app));
                #[cfg(target_os = "macos")]
                assert!(main_is_open(), "it came back for the tab");
                let id = self.id(1);
                ctx.send_viewport_cmd_to(id, ViewportCommand::OuterPosition(Pos2::new(140.0, 120.0)));
                ctx.send_viewport_cmd_to(id, ViewportCommand::InnerSize(Vec2::new(700.0, 420.0)));
                true
            },
            15 => t > 1.0 && {
                let id = self.id(1);
                let p = find(id).unwrap().borrow().place.unwrap();
                println!("placed {p:?}");
                assert!((p.size - Vec2::new(700.0, 420.0)).length() < 3.0);
                self.app.change_place(1);
                true
            },
            16 => t > 1.0 && {
                self.app.change_place(1);
                true
            },
            17 => t > 1.5 && {
                let p = find(self.id(1)).unwrap().borrow().place.unwrap();
                println!("placed again {p:?}");
                assert!((p.size - Vec2::new(700.0, 420.0)).length() < 3.0 && (p.px / p.pixels_per_point - Pos2::new(140.0, 120.0).to_vec2()).to_vec2().length() < 3.0);
                self.ids = vec![self.id(1)];
                ctx.send_viewport_cmd_to(self.id(1), ViewportCommand::Fullscreen(true));
                true
            },
            18 => t > 2.5 && {
                self.shoot(ctx);
                true
            },
            19 => self.save("5-full-screen", 2) && {
                ctx.send_viewport_cmd_to(self.id(1), ViewportCommand::Fullscreen(false));
                true
            },
            20 => t > 2.5 && {
                let p = find(self.id(1)).unwrap().borrow().place.unwrap();
                assert!((p.size - Vec2::new(700.0, 420.0)).length() < 3.0, "{p:?}");
                self.app.change_place(0); // quit with everything in windows
                true
            },
            21 => t > 1.0 && {
                for i in 0..2 {
                    ctx.send_viewport_cmd_to(self.id(i), ViewportCommand::Minimized(true));
                }
                self.ids = vec![self.id(0), self.id(1)];
                true
            },
            22 => t > 1.0 && {
                self.drawn.clear();
                true
            },
            // Busy windows don't keep the others from being drawn.
            23 => t > 3.0 && {
                self.rates("sessions minimised");
                assert!(!cfg!(windows) || (self.drawn.len() == 3 && self.drawn.values().all(|d| d.0 >= 4)));
                ctx.send_viewport_cmd_to(self.id(0), ViewportCommand::Minimized(false));
                self.heavy = Some(self.id(0));
                true
            },
            24 => t > 1.0 && {
                self.drawn.clear();
                true
            },
            25 => t > 3.0 && {
                self.rates("slow to draw");
                assert!(!cfg!(windows) || (self.drawn.len() == 3 && self.drawn.values().all(|d| d.0 >= 3)));
                self.heavy = None;
                #[cfg(target_os = "macos")]
                crate::app::quit::for_sure();
                ctx.send_viewport_cmd(ViewportCommand::Close);
                true
            },
            _ => false,
        };
        if done {
            self.step += 1;
            self.since = Instant::now();
            println!("step {}", self.step);
        }
        // Its own pace is what is measured while it is minimised.
        if ![11, 23, 25].contains(&self.step) || t > 3.0 {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }
}

/// Is the main window on screen? egui doesn't know about closed ones.
#[cfg(target_os = "macos")]
fn main_is_open() -> bool {
    let app = objc2_app_kit::NSApplication::sharedApplication(objc2::MainThreadMarker::new().unwrap());
    app.windows().iter().any(|w| w.isVisible() && w.title().to_string() == MAIN)
}

const MAIN: &str = "RustRemote window test";

/// Not run by itself: opens real windows for half a minute and saves pictures
/// to RR_WINDOWS. Needs a throwaway RUSTREMOTE_DATA_DIR.
#[test]
#[ignore]
fn real_windows() {
    if cfg!(windows) {
        with_real_windows();
    }
}

/// macOS only opens windows from the main thread, where tests never run: with
/// RR_WINDOWS set, this runs instead of all tests, before `main`.
#[cfg(target_os = "macos")]
mod on_main_thread {
    extern "C" fn run() {
        if std::env::var_os("RR_WINDOWS").is_some() {
            super::with_real_windows();
            std::process::exit(0);
        }
    }
    #[used]
    #[link_section = "__DATA,__mod_init_func"]
    static RUN: extern "C" fn() = run;
}

fn with_real_windows() {
    let (Some(out), Some(_)) = (std::env::var_os("RR_WINDOWS"), std::env::var_os("RUSTREMOTE_DATA_DIR")) else { return };
    let (fast, slow) = (Notes::default(), Notes::default());
    let mut servers = Vec::new();
    for (n, colour, ms) in [(&fast, [40, 90, 160], 5), (&slow, [150, 60, 40], 2000)] {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        servers.push(l.local_addr().unwrap().port());
        let n = n.clone();
        std::thread::spawn(move || serve(l, colour, Duration::from_millis(ms), n));
    }
    let o = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_title(MAIN).with_inner_size([1150.0, 720.0]),
        vsync: !cfg!(windows),
        #[cfg(windows)]
        event_loop_builder: Some(Box::new(|b| {
            use winit::platform::windows::EventLoopBuilderExtWindows;
            b.with_any_thread(true);
        })),
        ..Default::default()
    };
    let (f, s) = (fast.clone(), slow.clone());
    eframe::run_native("rr-window-test", o, Box::new(move |cc| {
        let mut app = App::new(cc);
        unlock(&mut app);
        for (name, port) in ["Fast Mac", "Slow Mac"].into_iter().zip(servers) {
            let s = Session { name: name.into(), host: "127.0.0.1".into(), port, protocol: Protocol::Vnc, vnc: VncOptions { clipboard: false, live: false, view_only: name == "Slow Mac", ..Default::default() }, ..Session::default() };
            app.store.sessions.push(s.clone());
            app.launch(&s, crate::launch::ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() });
        }
        let shell: &[&str] = if cfg!(windows) { &["cmd.exe", "/k", "echo a terminal"] } else { &["/bin/sh", "-c", "echo a terminal; exec cat"] };
        let session = Session { name: "Terminal".into(), protocol: Protocol::Ssh, ..Session::default() };
        app.tabs.push(OpenTab { session, inner: Box::new(crate::term_tab::SshTab::start_command(shell, &cc.egui_ctx)), logged: "", saved_host: String::new() });
        let now = Instant::now();
        Ok(Box::new(Real { app, out: out.into(), fast: f, slow: s, step: 0, since: now, drawn: HashMap::new(), pictures: HashMap::new(), inject: None, focus: None, ids: Vec::new(), place: None, heavy: None }))
    }))
    .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert!(fast.lock().unwrap().iter().any(|n| n == "ended"), "quitting ends the sessions");
    println!("all steps done");
}

/// The whole app in a real window on Windows.
#[cfg(windows)]
#[path = "win_tests.rs"]
mod on_windows;

#[path = "more_window_tests.rs"]
mod more;
