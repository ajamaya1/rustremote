//! Measurements, not tests: what the whole app costs in everyday situations.
//! Opens the real window with a throwaway data folder and made-up sessions:
//! `RUSTREMOTE_DATA_DIR=<empty folder> RR_SCENE=<scene> cargo test --release
//! --bin rustremote whole_app -- --ignored --nocapture`
//!
//! Scenes: home, vnc-still, vnc-busy, term-still, term-busy. With RR_STATE=
//! home the session's tab isn't in front, with RR_STATE=min the window is
//! minimised.

use super::*;
use crate::vault::{self, KdfParams, Vault};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use windows_sys::Win32::Foundation::{FILETIME, HANDLE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes};
use winit::platform::windows::EventLoopBuilderExtWindows;

type Times = unsafe extern "system" fn(HANDLE, *mut FILETIME, *mut FILETIME, *mut FILETIME, *mut FILETIME) -> i32;

/// Processor time used so far, in milliseconds.
fn cpu(of: HANDLE, times: Times) -> f64 {
    // SAFETY: fills four plain structs.
    unsafe {
        let mut t = [std::mem::zeroed::<FILETIME>(); 4];
        let [a, b, k, u] = &mut t;
        times(of, a, b, k, u);
        let ms = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 1e4;
        ms(k) + ms(u)
    }
}
fn thread_cpu() -> f64 {
    cpu(unsafe { GetCurrentThread() }, GetThreadTimes)
}

/// What the stand-in server used (in microseconds): not the app's doing.
static SERVER_US: AtomicU64 = AtomicU64::new(0);
static PICTURES: AtomicU64 = AtomicU64::new(0);

/// A 1920x1080 screen. `busy`: an area of 640x360 changes 60 times a second.
fn serve(l: TcpListener, busy: bool) -> std::io::Result<()> {
    let (mut s, _) = l.accept()?;
    let get = |s: &mut std::net::TcpStream, n: usize| {
        let mut v = vec![0; n];
        s.read_exact(&mut v).map(|_| v)
    };
    s.set_nodelay(true)?;
    s.write_all(b"RFB 003.889\n")?;
    get(&mut s, 12)?;
    s.write_all(&[1, 1])?;
    get(&mut s, 1)?;
    s.write_all(&[0; 4])?;
    get(&mut s, 1)?;
    s.write_all(&[7, 128, 4, 56, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, 0, 0, 0, 1, b'x'])?;
    get(&mut s, 20)?;
    let n = get(&mut s, 4)?[3] as usize;
    get(&mut s, n * 4)?;
    let mut next = Instant::now();
    let mut sent = 0u32;
    loop {
        let t = get(&mut s, 1)?[0];
        get(&mut s, match t { 3 => 9, 4 => 7, _ => 5 })?;
        if t != 3 || (sent > 0 && !busy) {
            continue;
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next = Instant::now().max(next) + Duration::from_micros(16_000);
        let (w, h) = if sent == 0 { (1920u16, 1080u16) } else { (640, 360) };
        let mut m = vec![0u8, 0, 0, 1, 0, 100, 0, 100];
        if sent == 0 {
            m[4..].fill(0);
        }
        m.extend([w.to_be_bytes(), h.to_be_bytes()].concat());
        m.extend(0i32.to_be_bytes());
        m.resize(m.len() + w as usize * h as usize * 4, sent as u8);
        s.write_all(&m)?;
        sent += 1;
        PICTURES.store(sent as u64, Ordering::Relaxed);
        SERVER_US.store((thread_cpu() * 1e3) as u64, Ordering::Relaxed);
    }
}

struct Watched {
    app: App,
    scene: String,
    state: String,
    opened: Instant,
    frames: u32,
    before: (f64, u32),
    ready: Arc<AtomicU64>,
}


impl Watched {
    fn open(&mut self, ctx: &egui::Context) {
        let s = Session { name: "speed".into(), host: "127.0.0.1".into(), ..Session::default() };
        let inner: Box<dyn TabSession> = match self.scene.as_str() {
            "vnc-still" | "vnc-busy" => {
                let l = TcpListener::bind("127.0.0.1:0").unwrap();
                let mut s = Session { port: l.local_addr().unwrap().port(), ..s.clone() };
                s.vnc.live = false;
                s.vnc.clipboard = false;
                let busy = self.scene == "vnc-busy";
                std::thread::spawn(move || serve(l, busy));
                let c = ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() };
                Box::new(crate::vnc_tab::VncTab::start(&s, &c, ctx))
            }
            "term-still" => Box::new(crate::term_tab::SshTab::start_command(&["cmd.exe", "/d", "/k", "echo ready"], ctx)),
            "term-busy" => {
                self.opened = Instant::now();
                Box::new(crate::term_tab::term_speed::start_flood(&store::data_dir(), ctx))
            }
            _ => return,
        };
        self.app.tabs.push(OpenTab { session: s, inner, logged: "", saved_host: String::new() });
        self.app.active_tab = (self.state != "home").then_some(0);
    }
}

impl eframe::App for Watched {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.update(ctx, frame);
        self.frames += 1;
        self.ready.store(self.frames as u64, Ordering::Relaxed);
        if self.frames == 1 {
            println!("{:<11} {:<5} first picture drawn {:.0} ms after the start", self.scene, self.state, self.opened.elapsed().as_secs_f64() * 1e3);
            self.open(ctx);
            self.before = (cpu(unsafe { GetCurrentProcess() }, GetProcessTimes), self.frames);
            if self.state == "min" {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
        }
        if self.scene == "term-busy" && self.app.tabs.iter().any(|t| matches!(t.inner.status(), TabStatus::Closed(_))) {
            let used = cpu(unsafe { GetCurrentProcess() }, GetProcessTimes) - self.before.0;
            println!("{:<11} {:<5} 12 MB of output in {:.2} s with {} redraws, processor {used:.0} ms", self.scene, self.state, self.opened.elapsed().as_secs_f64(), self.frames - self.before.1);
            std::process::exit(0);
        }
    }
}

#[test]
#[ignore = "a measurement, run with --release"]
fn whole_app() {
    let Some(scene) = std::env::var("RR_SCENE").ok() else { return };
    assert!(std::env::var_os("RUSTREMOTE_DATA_DIR").is_some(), "only with a throwaway folder");
    let state = std::env::var("RR_STATE").unwrap_or_else(|_| "front".into());
    crate::winsec::harden_process(); // as in the app
    let dir = store::data_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    vault::install(Vault::create(&dir, &format!("{}-uncommon-walrus", store::new_id()), KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap());
    let opened = Instant::now();
    let frames = Arc::new(AtomicU64::new(0));
    let (seen, name) = (frames.clone(), format!("{scene:<11} {state:<5}"));
    std::thread::spawn(move || {
        while seen.load(Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
        if name.starts_with("term-busy") {
            return; // that one ends by itself
        }
        std::thread::sleep(Duration::from_secs(2));
        let now = || {
            let all = cpu(unsafe { GetCurrentProcess() }, GetProcessTimes);
            [all, SERVER_US.load(Ordering::Relaxed) as f64 / 1e3, seen.load(Ordering::Relaxed) as f64, PICTURES.load(Ordering::Relaxed) as f64]
        };
        let (t, a) = (Instant::now(), now());
        std::thread::sleep(Duration::from_secs(5));
        let (s, b) = (t.elapsed().as_secs_f64(), now());
        let d: Vec<f64> = a.iter().zip(b).map(|(a, b)| (b - a) / s).collect();
        println!("{name} {:>6.1} redraws/s, {:>5.1} pictures/s, processor {:>6.2}% of one core", d[2], d[3], (d[0] - d[1]) / 10.0);
        std::process::exit(0);
    });
    let o = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("RustRemote speed test").with_inner_size([1150.0, 720.0]).with_active(false),
        vsync: false, // as in the app
        event_loop_builder: Some(Box::new(|b| {
            b.with_any_thread(true);
        })),
        ..Default::default()
    };
    eframe::run_native("rr-speed-test", o, Box::new(move |cc| {
        println!("{scene:<11} {state:<5} window and drawing set up after {:.0} ms", opened.elapsed().as_secs_f64() * 1e3);
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let mut app = App::with_window(cc.egui_ctx.clone(), main_hwnd(cc));
        app.gate.already_unlocked();
        Ok(Box::new(Watched { app, scene, state, opened, frames: 0, before: (0.0, 0), ready: frames }))
    }))
    .unwrap();
}
