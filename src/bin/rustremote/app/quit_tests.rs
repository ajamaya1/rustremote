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
    let mut v = Vault::create(&dir, &format!("{}-uncommon-walrus", store::new_id()), KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap();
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

/// The app in real windows, one start after the other with the same data
/// folder: where the window opens, and what closing it does.
/// `cargo test --release starts_and_ends -- --ignored --nocapture`
#[cfg(windows)]
mod real {
    use super::*;
    use std::path::Path;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    static WINDOW: AtomicIsize = AtomicIsize::new(0);
    static FRAMES: AtomicU32 = AtomicU32::new(0);
    static ASKING: AtomicU32 = AtomicU32::new(0);

    struct Real(App);
    impl eframe::App for Real {
        fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            self.0.update(ctx, frame);
            WINDOW.store(self.0.parent_hwnd, Ordering::Relaxed);
            FRAMES.fetch_add(1, Ordering::Relaxed);
            ASKING.store(self.0.asks_to_quit as u32, Ordering::Relaxed);
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
            self.0.on_exit(gl);
        }
    }

    fn state(w: isize) -> ([i32; 4], bool, bool) {
        // SAFETY: questions about a window.
        unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(w, &mut r);
            ([r.left, r.top, r.right - r.left, r.bottom - r.top], IsZoomed(w) != 0, IsIconic(w) != 0)
        }
    }

    fn post(w: isize, msg: u32, wp: usize, lp: isize) {
        // SAFETY: a message without pointers to our own window.
        unsafe { PostMessageW(w, msg, wp, lp) };
        std::thread::sleep(Duration::from_millis(500));
    }

    /// What somebody does with the window, from outside its thread.
    fn act(step: &str) {
        while FRAMES.load(Ordering::Relaxed) < 25 {
            std::thread::sleep(Duration::from_millis(20));
        }
        let w = WINDOW.load(Ordering::Relaxed);
        println!("{step}: opened {:?}, dpi {}", state(w), unsafe { GetDpiForWindow(w) });
        let show = |how| {
            // SAFETY: our own window.
            unsafe { ShowWindowAsync(w, how) };
            std::thread::sleep(Duration::from_millis(700));
        };
        let press = |key: u16, scan: isize| {
            post(w, WM_KEYDOWN, key as usize, 1 | scan << 16);
            post(w, WM_KEYUP, key as usize, 1 | scan << 16 | 0xc000_0000_u32 as isize);
        };
        match step {
            "move" => {
                unsafe { SetWindowPos(w, 0, 300, 200, 1200, 800, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
                std::thread::sleep(Duration::from_millis(500));
            }
            "maximize" => show(SW_MAXIMIZE),
            "minimize" => show(SW_MINIMIZE),
            "restore" => show(SW_RESTORE),
            "sessions" => {
                show(SW_MINIMIZE);
                post(w, WM_CLOSE, 0, 0);
                let before = FRAMES.load(Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(500));
                println!("   closed while minimised: asks {}, {:?}, {} pictures meanwhile", ASKING.load(Ordering::Relaxed), state(w), FRAMES.load(Ordering::Relaxed) - before);
                press(0x1b, 0x01);
                println!("   Escape: asks {}, window there {}", ASKING.load(Ordering::Relaxed), unsafe { IsWindow(w) });
                post(w, WM_CLOSE, 0, 0);
                println!("   closed again: asks {}", ASKING.load(Ordering::Relaxed));
                press(0x0d, 0x1c);
                println!("   Enter: window there {}", unsafe { IsWindow(w) });
                return;
            }
            "shutdown" => {
                unsafe { SetWindowPos(w, 0, 350, 250, 1100, 760, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
                std::thread::sleep(Duration::from_millis(500));
                // Stopped by another program: the question is back.
                let may = unsafe { SendMessageW(w, WM_QUERYENDSESSION, 0, 0) };
                unsafe { SendMessageW(w, WM_ENDSESSION, 0, 0) };
                post(w, WM_CLOSE, 0, 0);
                println!("   may end {may}; called off: asks {}", ASKING.load(Ordering::Relaxed));
                press(0x1b, 0x01);
                unsafe { SendMessageW(w, WM_QUERYENDSESSION, 0, 0) };
                unsafe { SendMessageW(w, WM_ENDSESSION, 1, 0) };
                println!("   saved before the end: {:?}", crate::place::load());
                post(w, WM_CLOSE, 0, 0);
                println!("   shutting down: window there {}", unsafe { IsWindow(w) });
                return;
            }
            _ => {}
        }
        println!("   then {:?}", state(w));
        post(w, WM_CLOSE, 0, 0);
    }

    #[test]
    #[ignore]
    fn one_start() {
        let Ok(step) = std::env::var(CHILD) else { return };
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let mut options = crate::window_options();
        options.event_loop_builder = Some(Box::new(|b| {
            b.with_any_thread(true);
        }));
        let sessions = matches!(step.as_str(), "sessions" | "shutdown");
        let run = move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
            let mut app = App::new(cc);
            if sessions {
                unlock(&mut app);
                open(&mut app, "One");
                open(&mut app, "Two");
                app.change_place(0);
            }
            std::thread::spawn(move || act(&step));
            Ok(Box::new(Real(app)))
        };
        eframe::run_native("rr-quit", options, Box::new(run)).unwrap();
    }

    fn start(dir: &Path, step: &str, file: Option<&str>) {
        if let Some(f) = file {
            std::fs::write(dir.join("window.txt"), f).unwrap();
        }
        let args = ["--exact", "app::quit::tests::real::one_start", "--ignored", "--nocapture"];
        let mut run = std::process::Command::new(std::env::current_exe().unwrap()).args(args).env("RUSTREMOTE_DATA_DIR", dir).env(CHILD, step).spawn().unwrap();
        let begun = std::time::Instant::now();
        while run.try_wait().unwrap().is_none() {
            if begun.elapsed() > Duration::from_secs(40) {
                let _ = run.kill();
                panic!("{step} didn't end");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        println!("   saved {:?}", std::fs::read_to_string(dir.join("window.txt")));
    }

    #[test]
    #[ignore]
    fn starts_and_ends() {
        let dir = std::env::temp_dir().join(format!("rr-quit-{}", store::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        for step in ["move", "maximize", "minimize", "restore", "look"] {
            start(&dir, step, None);
        }
        start(&dir, "screen gone", Some("9000 -4000 1200 800 144 0"));
        start(&dir, "other scaling", Some("300 200 900 600 96 0"));
        start(&dir, "damaged file", Some("hello"));
        start(&dir, "sessions", None);
        start(&dir, "shutdown", None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
