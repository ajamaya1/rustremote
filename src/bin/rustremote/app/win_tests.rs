//! The whole app in a real window: full screen, scaling, and what the taskbar
//! shows. Not run by themselves, as they open windows:
//! `RR_WINDOWS=<folder for pictures> RUSTREMOTE_DATA_DIR=<empty folder>
//! cargo test full_screen_for_every_session -- --ignored --nocapture`, one at a
//! time. With RDP_TEST_PORT also a stand-in RDP server on this computer (user
//! "tester", password "loopback-test").

use super::*;
use crate::app::full_screen::MOUSE;
use crate::rdp_embed::RdpTab;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_F11};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, IsWindowVisible, PostMessageW, GWL_EXSTYLE, GWL_STYLE, WINDOWPLACEMENT, WM_KEYDOWN, WM_KEYUP, WS_VISIBLE,
};

type Step = (&'static str, Box<dyn FnMut(&mut App, &Context, f32) -> bool>);

struct Run {
    app: App,
    steps: Vec<Step>,
    at: usize,
    since: Option<Instant>,
    shot: Option<Arc<egui::ColorImage>>,
    out: std::path::PathBuf,
}

thread_local! {
    /// A picture to take: its name. Gone once it is saved.
    static SHOOT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

impl eframe::App for Run {
    fn raw_input_hook(&mut self, _: &Context, raw: &mut RawInput) {
        for e in &raw.events {
            if let Event::Screenshot { image, .. } = e {
                self.shot = Some(image.clone());
            }
        }
    }
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        eframe::App::update(&mut self.app, ctx, frame);
        ctx.request_repaint_after(Duration::from_millis(20));
        if let Some(name) = SHOOT.take() {
            if let Some(img) = self.shot.take() {
                println!("shot {name} bar {} mouse {:?}", self.app.edge.shown(), MOUSE.get());
                bmp(self.out.join(format!("{name}.bmp")), &img);
            } else {
                ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
                SHOOT.set(Some(name));
                return;
            }
        }
        // Exactly 0 the first time a step is asked.
        let t = self.since.map_or(0.0, |s| s.elapsed().as_secs_f32());
        self.since.get_or_insert_with(Instant::now);
        let Some((name, step)) = self.steps.get_mut(self.at) else { return ctx.send_viewport_cmd(ViewportCommand::Close) };
        if step(&mut self.app, ctx, t) {
            println!("ok {name} bar {} mouse {:?} t {t}", self.app.edge.shown(), MOUSE.get());
            self.at += 1;
            self.since = None;
        } else if t > 25.0 {
            println!("STUCK at {name}: {:?}", self.app.tabs.iter().map(|t| (t.session.name.clone(), t.inner.status(), t.inner.log())).collect::<Vec<_>>());
            std::process::exit(1);
        }
    }
}

fn run(set_up: impl FnOnce(&mut App, &Context) + 'static, steps: Vec<Step>) {
    let (Some(out), Some(_)) = (std::env::var_os("RR_WINDOWS"), std::env::var_os("RUSTREMOTE_DATA_DIR")) else { return };
    let mut o = crate::window_options();
    o.event_loop_builder = Some(Box::new(|b| {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        b.with_any_thread(true);
    }));
    crate::winsec::harden_process();
    let n = steps.len();
    let done = Rc::new(std::cell::Cell::new(0));
    let d = done.clone();
    eframe::run_native("rr-window-test", o, Box::new(move |cc| {
        let mut app = App::new(cc);
        unlock(&mut app);
        MOUSE.set(Some(Some(400.0)));
        set_up(&mut app, &cc.egui_ctx);
        let mut steps = steps;
        steps.push(("the end", Box::new(move |_, _, _| {
            d.set(n);
            true
        })));
        Ok(Box::new(Run { app, steps, at: 0, since: None, shot: None, out: out.into() }))
    }))
    .unwrap();
    assert_eq!(done.get(), n);
    println!("all steps done");
}

fn step(name: &'static str, f: impl FnMut(&mut App, &Context, f32) -> bool + 'static) -> Step {
    (name, Box::new(f))
}
fn picture(name: &'static str) -> Step {
    let mut asked = false;
    step(name, move |_, _, _| {
        if !std::mem::replace(&mut asked, true) {
            SHOOT.set(Some(name.into()));
            return false;
        }
        true // the picture is taken before the next step
    })
}

fn four(r: RECT) -> [i32; 4] {
    [r.left, r.top, r.right, r.bottom]
}
fn rect(w: HWND) -> [i32; 4] {
    // SAFETY: a question into a plain struct.
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(w, &mut r);
        four(r)
    }
}
/// The whole monitor the window is on.
fn screen(w: HWND) -> [i32; 4] {
    // SAFETY: as above.
    unsafe {
        let mut i: MONITORINFO = std::mem::zeroed();
        i.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut i);
        four(i.rcMonitor)
    }
}
/// Everything Windows knows about where the window is.
type State = ([i32; 4], [i32; 4], u32, isize, isize);
fn state(w: HWND) -> State {
    // SAFETY: as above.
    unsafe {
        let mut p: WINDOWPLACEMENT = std::mem::zeroed();
        p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        GetWindowPlacement(w, &mut p);
        (rect(w), four(p.rcNormalPosition), p.showCmd, GetWindowLongPtrW(w, GWL_STYLE) | WS_VISIBLE as isize, GetWindowLongPtrW(w, GWL_EXSTYLE))
    }
}
fn press(w: HWND, key: u16) {
    // SAFETY: plain messages, as Windows sends them.
    unsafe {
        PostMessageW(w, WM_KEYDOWN, key as usize, 1 | 0x57 << 16);
        PostMessageW(w, WM_KEYUP, key as usize, 1 | 0x57 << 16 | 3 << 30);
    }
}

fn open_all(app: &mut App, ctx: &Context, notes: &Notes) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let n = notes.clone();
    std::thread::spawn(move || serve(l, [40, 90, 160], Duration::from_millis(15), n));
    let creds = |u: &str, p: &str| crate::launch::ResolvedCreds { username: u.into(), domain: String::new(), password: p.into() };
    let s = Session { name: "Studio Mac".into(), host: "127.0.0.1".into(), port, protocol: Protocol::Vnc, vnc: VncOptions { clipboard: false, live: false, ..Default::default() }, ..Session::default() };
    app.launch(&s, creds("", ""));
    let session = Session { name: "Terminal".into(), protocol: Protocol::Ssh, ..Session::default() };
    app.tabs.push(OpenTab { session, inner: Box::new(crate::term_tab::SshTab::start_command(&["cmd.exe", "/k", "echo a terminal"], ctx)), logged: "", saved_host: String::new() });
    if let Some(port) = std::env::var("RDP_TEST_PORT").ok().and_then(|p| p.parse().ok()) {
        let rdp = store::RdpOptions { ignore_cert: true, clipboard: false, sound: false, ..Default::default() };
        let s = Session { name: "Office PC".into(), host: "127.0.0.1".into(), port, protocol: Protocol::Rdp, rdp, ..Session::default() };
        app.launch(&s, creds("tester", "loopback-test"));
    }
    app.active_tab = Some(0);
}

/// F11, the bar, and back to exactly the same window, for one tab.
fn there_and_back(i: usize, pictures: Option<[&'static str; 2]>) -> Vec<Step> {
    let before: Rc<std::cell::Cell<Option<State>>> = Rc::default();
    let (b1, b2) = (before.clone(), before);
    let sized: Rc<std::cell::Cell<Option<[i32; 4]>>> = Rc::default();
    let s2 = sized.clone();
    let mut all = vec![
        step("connected", move |a, _, t| {
            a.active_tab = Some(i);
            t > 1.5 && a.tabs[i].inner.status() == TabStatus::Connected
        }),
        step("F11", move |a, _, t| {
            if t <= 0.0 {
                b1.set(Some(state(a.parent_hwnd)));
                // Where the session's keys go: Remote Desktop's own window, or egui's.
                let to = session_window(a, i);
                // SAFETY: a focus question.
                println!("   keys go to {to:#x}, the app is {:#x}, focus {:#x}", a.parent_hwnd, unsafe { GetFocus() });
                press(to, VK_F11);
                return false;
            }
            t > 1.0 && a.focus_mode
        }),
        step("fills the screen", move |a, _, t| {
            let w = a.parent_hwnd;
            t > 0.5 && {
                assert_eq!(rect(w), screen(w));
                assert!(MOUSE.get() == Some(Some(400.0)));
                true
            }
        }),
        step("the bar goes away", move |a, ctx, t| {
            t > 4.5 && !a.edge.shown() && {
                sized.set(inside(a, i));
                if let Some(r) = sized.get() {
                    println!("   Remote Desktop has {r:?}, asked for {:?}", asked(a, i));
                    assert_eq!(r, screen(a.parent_hwnd), "all of it");
                }
                println!("   screen {:?}", ctx.screen_rect());
                MOUSE.set(Some(Some(0.0)));
                true
            }
        }),
        step("and comes back at the edge", move |a, _, t| {
            if a.edge.shown() {
                MOUSE.set(Some(Some(20.0)));
            }
            t > 2.0 && a.edge.shown() && {
                if let Some(r) = s2.get() {
                    let now = inside(a, i).unwrap();
                    assert!(now[1] > r[1] && now[3] - now[1] == r[3] - r[1] && now[2] - now[0] == r[2] - r[0], "only moved: {now:?}");
                }
                true
            }
        }),
        step("F11 again", move |a, _, t| {
            if t <= 0.0 {
                press(session_window(a, i), VK_F11);
                return false;
            }
            MOUSE.set(Some(Some(400.0)));
            let now = state(a.parent_hwnd);
            // A slow picture may still be on its way.
            t > 1.5 && !a.focus_mode && (Some(now) == b2.get() || t > 6.0) && {
                assert_eq!(Some(now), b2.get(), "exactly as before");
                println!("   back after {t:.1} s at {:?}", now.0);
                true
            }
        }),
    ];
    if let Some([with, without]) = pictures {
        all.insert(5, picture(with));
        all.insert(4, step("", |_, _, _| {
            MOUSE.set(Some(Some(400.0)));
            true
        }));
        all.insert(5, picture(without));
        all.insert(6, step("", |_, _, _| {
            MOUSE.set(Some(Some(0.0)));
            true
        }));
    }
    all
}

/// Remote Desktop's window of a tab.
fn control(a: &App, i: usize) -> Option<&RdpTab> {
    let t: &dyn TabSession = &*a.tabs[i].inner;
    // SAFETY: only RDP sessions are made as an `RdpTab`.
    (a.tabs[i].session.protocol == Protocol::Rdp).then(|| unsafe { &*(std::ptr::from_ref(t).cast::<RdpTab>()) })
}
fn session_window(a: &App, i: usize) -> HWND {
    control(a, i).and_then(|t| t.keyboard_window()).unwrap_or(a.parent_hwnd)
}
fn inside(a: &App, i: usize) -> Option<[i32; 4]> {
    let w = control(a, i)?.window()?;
    // SAFETY: a question.
    assert!(unsafe { IsWindowVisible(w) } != 0);
    Some(rect(w))
}
fn asked(a: &App, i: usize) -> Option<(i32, i32, i32)> {
    control(a, i)?.asked_size()
}

#[test]
#[ignore = "opens a window"]
fn full_screen_for_every_session() {
    let notes = Notes::default();
    let n = notes.clone();
    let mut steps = vec![];
    steps.extend(there_and_back(0, Some(["full-vnc-bar", "full-vnc"])));
    let n3 = notes.clone();
    steps.push(step("the Mac never saw F11", move |_, _, _| {
        assert!(!n3.lock().unwrap().iter().any(|n| n.contains("ffc8")), "{:?}", n3.lock().unwrap());
        true
    }));
    steps.extend(there_and_back(1, Some(["full-ssh-bar", "full-ssh"])));
    if std::env::var_os("RDP_TEST_PORT").is_some() {
        steps.extend(there_and_back(2, None));
        steps.push(step("F11 for the other computer, picked from the menu", |a, _, t| {
            if t <= 0.0 {
                assert_eq!(a.tabs[2].session.protocol, Protocol::Rdp);
                let tab: &mut dyn TabSession = &mut *a.tabs[2].inner;
                // SAFETY: as in `control`.
                unsafe { &mut *std::ptr::from_mut(tab).cast::<RdpTab>() }.pick("F11");
            }
            t > 3.0 && {
                assert!(!a.focus_mode, "not for the app");
                println!("{:?}", a.tabs[2].inner.log().last());
                true
            }
        }));
    }
    steps.push(step("maximized", |_, ctx, t| {
        if t <= 0.0 {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        t > 1.5 && ctx.input(|i| i.viewport().maximized) == Some(true)
    }));
    steps.extend(there_and_back(0, None));
    steps.push(step("the session goes on", move |a, _, _| a.tabs.iter().all(|t| t.inner.status() == TabStatus::Connected)));
    run(move |a, ctx| {
        // SAFETY: our own window.
        unsafe { SetFocus(a.parent_hwnd) };
        open_all(a, ctx, &n);
    }, steps);
    // SAFETY: a question about no window.
    let _ = unsafe { GetClientRect(0, &mut std::mem::zeroed()) };
}
