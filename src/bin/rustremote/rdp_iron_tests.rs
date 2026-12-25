//! Runs the RDP tab against a real RDP server inside the test, with NLA and
//! a throwaway certificate and password.

use super::*;
use crate::audit;
use crate::store::{Protocol, RdpOptions};
use ironrdp::connector::DesktopSize;
use ironrdp::displaycontrol::pdu::DisplayControlMonitorLayout;
use ironrdp::pdu::input::fast_path::KeyboardFlags;
use ironrdp::pdu::rdp::capability_sets::server_codecs_capabilities;
use ironrdp::server::{
    GfxServerFactory,     BitmapUpdate, Credentials, DisplayContext, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer, RdpServerDisplay,
    RdpServerDisplayUpdates, RdpServerInputHandler, ServerResult, TlsIdentityCtx,
};
use std::num::{NonZeroU16, NonZeroUsize};
use std::path::{Path, PathBuf};

// ------------------------------------------------------------- keyboard --

#[derive(Debug, PartialEq, Clone)]
enum K {
    Down(u8),
    Up(u8),
    Text(u16),
}

fn take(k: &mut Keys) -> Vec<K> {
    std::mem::take(&mut k.out)
        .into_iter()
        .filter_map(|e| match e {
            FastPathInputEvent::KeyboardEvent(f, c) => Some(if f.contains(KeyboardFlags::RELEASE) { K::Up(c) } else { K::Down(c) }),
            FastPathInputEvent::UnicodeKeyboardEvent(f, c) if !f.contains(KeyboardFlags::RELEASE) => Some(K::Text(c)),
            _ => None,
        })
        .collect()
}

fn key(k: Key, phys: Key, pressed: bool, m: Modifiers) -> Event {
    Event::Key { key: k, physical_key: Some(phys), pressed, repeat: false, modifiers: m }
}
fn text(s: &str) -> Event {
    Event::Text(s.into())
}

#[test]
fn ordinary_typing_uses_key_presses() {
    let mut k = Keys::new();
    k.events(&[key(Key::A, Key::A, true, Modifiers::NONE), text("a"), key(Key::A, Key::A, false, Modifiers::NONE)], Modifiers::NONE);
    assert_eq!(take(&mut k), [K::Down(0x1e), K::Up(0x1e)]);
    // Shift+1 = "!"
    k.events(&[key(Key::Exclamationmark, Key::Num1, true, Modifiers::SHIFT), text("!")], Modifiers::SHIFT);
    assert_eq!(take(&mut k), [K::Down(0x2a), K::Down(0x02)]);
    k.events(&[key(Key::Num1, Key::Num1, false, Modifiers::NONE)], Modifiers::NONE);
    assert_eq!(take(&mut k), [K::Up(0x02), K::Up(0x2a)]);
}

#[test]
fn other_layouts_type_what_they_say() {
    let mut k = Keys::new();
    // French keyboard: the key left of "Z" position types "a"
    k.events(&[key(Key::A, Key::Q, true, Modifiers::NONE), text("a")], Modifiers::NONE);
    assert_eq!(take(&mut k), [K::Down(0x1e)]);
    k.events(&[key(Key::A, Key::Q, false, Modifiers::NONE)], Modifiers::NONE);
    assert_eq!(take(&mut k), [K::Up(0x1e)]);
    // "é" does not exist on a US keyboard; Caps Lock "B" neither without Shift
    k.events(&[key(Key::Num2, Key::Num2, true, Modifiers::NONE), text("é")], Modifiers::NONE);
    assert_eq!(take(&mut k), [K::Text(0xe9)]);
    k.events(&[key(Key::B, Key::B, true, Modifiers::NONE), text("B")], Modifiers::NONE);
    assert_eq!(take(&mut k), [K::Text(b'B' as u16)]);
    // German Mac: Option+L = "@", typed without Alt
    k.events(&[key(Key::L, Key::L, true, Modifiers::ALT), text("@")], Modifiers::ALT);
    assert_eq!(take(&mut k), [K::Down(0x38), K::Up(0x38), K::Text(b'@' as u16), K::Down(0x38)]);
}

#[test]
fn shortcuts() {
    let cmd = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
    let mut k = Keys::new();
    k.events(&[Event::Copy], cmd); // Cmd+C
    assert_eq!(take(&mut k), [K::Down(0x1d), K::Down(0x2e), K::Up(0x2e)]);
    k.events(&[key(Key::A, Key::A, true, cmd)], cmd); // Cmd+A: released even if macOS doesn't say so
    assert_eq!(take(&mut k), [K::Down(0x1e), K::Up(0x1e)]);
    k.events(&[], Modifiers::NONE);
    assert_eq!(take(&mut k), [K::Up(0x1d)]);
    // Option+F opens a menu although the Mac would type "ƒ"
    k.events(&[key(Key::F, Key::F, true, Modifiers::ALT), text("ƒ")], Modifiers::ALT);
    assert_eq!(take(&mut k), [K::Down(0x38), K::Down(0x21)]);
    k.release_all();
    let up = take(&mut k);
    assert!(up.contains(&K::Up(0x38)) && up.contains(&K::Up(0x21)), "{up:?}");
    k.combo(&[CTRL, ALT, (true, 0x53)]);
    assert_eq!(take(&mut k), [K::Down(0x1d), K::Down(0x38), K::Down(0x53), K::Up(0x53), K::Up(0x38), K::Up(0x1d)]);
}

// --------------------------------------------------------------- helpers --

#[test]
fn sizes_and_screen_updates() {
    assert_eq!(remote_size(Vec2::new(800.4, 601.0), 2.0, false), (1600, 1202, 200));
    assert_eq!(remote_size(Vec2::new(801.0, 601.0), 2.0, true), (800, 600, 100));
    assert_eq!(remote_size(Vec2::new(10.0, 99999.0), 1.0, false), (200, 8192, 100));
    let mut s = Screen::default();
    s.update(4, 3, 0, 0, 4, 3, &[1; 12]);
    assert_eq!(s.take_damage(), [(0, 0, 4, 3)]);
    s.update(4, 3, 1, 1, 2, 1, &[7, 0x102030]);
    assert_eq!((s.px[5], s.px[6], s.px[7]), ([0, 0, 7, 255], [0x10, 0x20, 0x30, 255], [0, 0, 1, 255]));
    assert_eq!(s.take_damage(), [(1, 1, 3, 2)]);
    s.update(4, 3, 3, 1, 2, 1, &[9, 9]); // outside: ignored
    assert_eq!(s.px[7], [0, 0, 1, 255]);
    assert!(s.take_damage().is_empty());
    let img = screen_image(&s, (1, 1, 3, 2), 1);
    assert_eq!((img.size, img.pixels), ([2, 1], vec![Color32::from_rgb(0, 0, 7), Color32::from_rgb(0x10, 0x20, 0x30)]));
    assert_eq!(screen_image(&s, (0, 0, 4, 3), 3).size, [2, 1]);
}

#[test]
fn changes_far_apart_stay_apart() {
    let mut s = Screen::default();
    let px = vec![5; 1000 * 1000];
    s.update(1000, 1000, 0, 0, 1000, 1000, &px);
    s.take_damage();
    s.update(1000, 1000, 0, 0, 10, 10, &px);
    s.update(1000, 1000, 990, 990, 10, 10, &px);
    s.update(1000, 1000, 0, 10, 10, 10, &px); // next to the first
    let mut d = s.take_damage();
    d.sort();
    assert_eq!(d, [(0, 0, 10, 20), (990, 990, 1000, 1000)]);
    // Many small ones: every one is covered, by a short list.
    for i in 0..300 {
        s.update(1000, 1000, i * 37 % 990, i * 91 % 990, 5, 5, &px);
    }
    let d = s.take_damage();
    assert!(d.len() <= 16);
    for (x, y) in (0..300).map(|i| (i * 37 % 990, i * 91 % 990)) {
        assert!(d.iter().any(|a| a.0 <= x && a.1 <= y && a.2 >= x + 5 && a.3 >= y + 5), "{x} {y}");
    }
}

#[test]
fn remembered_certificates() {
    let f = std::env::temp_dir().join(format!("rr-known-{}", crate::store::new_id()));
    assert_eq!(known_fingerprint(&f, "pc1"), None);
    remember_fingerprint(&f, "pc1", "AA").unwrap();
    remember_fingerprint(&f, "pc2", "BB").unwrap();
    remember_fingerprint(&f, "PC1", "CC").unwrap();
    assert_eq!(known_fingerprint(&f, "pc1").as_deref(), Some("CC"));
    assert_eq!(known_fingerprint(&f, "pc2").as_deref(), Some("BB"));

    assert_eq!(std::fs::read_to_string(&f).unwrap().lines().count(), 2);
    assert!(!std::fs::read_to_string(&f).unwrap().to_lowercase().contains("pc1"), "names are hidden");
    assert!(forget_fingerprint(&f, "Pc1").unwrap() && !forget_fingerprint(&f, "pc1").unwrap());
    assert_eq!((known_fingerprint(&f, "pc1"), known_fingerprint(&f, "pc2").as_deref()), (None, Some("BB")));
    // The name it is remembered under is the one the connection uses.
    let d = f.with_extension("d");
    std::fs::create_dir_all(&d).unwrap();
    remember_fingerprint(&d.join(KNOWN), "box.example.com:3390", "DD").unwrap();
    assert!(!forget_certificate(&d, "box.example.com", 3389).unwrap() && forget_certificate(&d, "Box.example.com", 3390).unwrap());
    std::fs::remove_dir_all(&d).unwrap();
    std::fs::remove_file(&f).unwrap();
}

// ----------------------------------------------------------- end to end --

const W: u16 = 640;
const H: u16 = 480;
/// What the test server shows, as 0x00RRGGBB.
const COLOR: u32 = 0x2266CC;

type Asked = (u32, u32, Option<u32>);

#[derive(Clone, Default)]
struct Pc {
    keys: Arc<Mutex<Vec<String>>>,
    mouse: Arc<Mutex<Vec<String>>>,
    /// Sizes the client asked for while connected: width, height, scale.
    asked: Arc<Mutex<Vec<Asked>>>,
}
impl RdpServerInputHandler for Pc {
    fn keyboard(&mut self, e: KeyboardEvent) {
        lock(&self.keys).push(format!("{e:?}"));
    }
    fn mouse(&mut self, e: MouseEvent) {
        lock(&self.mouse).push(format!("{e:?}"));
    }
}
/// The pictures; the PC's own size, or the one asked for last.
struct Frames(Pc, (u16, u16));
#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Frames {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let size = self.0.now();
        if size != self.1 {
            self.1 = size;
            return Ok(Some(DisplayUpdate::Resize(DesktopSize { width: size.0, height: size.1 })));
        }
        let [_, r, g, b] = COLOR.to_be_bytes();
        let data = [b, g, r, 255].repeat(size.0 as usize * size.1 as usize);
        Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: NonZeroU16::new(size.0).unwrap(),
            height: NonZeroU16::new(size.1).unwrap(),
            format: PixelFormat::BgrA32,
            data: data.into(),
            stride: NonZeroUsize::new(size.0 as usize * 4).unwrap(),
        })))
    }
}
#[async_trait::async_trait]
impl RdpServerDisplay for Pc {
    async fn size(&mut self) -> DesktopSize {
        let (width, height) = self.now();
        DesktopSize { width, height }
    }
    async fn updates(&mut self, _: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(Frames(self.clone(), self.now())))
    }
    fn request_layout(&mut self, layout: DisplayControlMonitorLayout) {
        let m = &layout.monitors()[0];
        let (w, h) = m.dimensions();
        lock(&self.asked).push((w, h, m.desktop_scale_factor()));
    }
}
impl Pc {
    fn now(&self) -> (u16, u16) {
        lock(&self.asked).last().map_or((W, H), |a| (a.0 as u16, a.1 as u16))
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn temp_dir() -> Dir {
    let d = std::env::temp_dir().join(format!("rr-rdp-{}", crate::store::new_id()));
    std::fs::create_dir(&d).unwrap();
    Dir(d)
}

fn make_cert(dir: &Path, name: &str) -> (PathBuf, PathBuf) {
    let (cert, key) = (dir.join(format!("{name}.pem")), dir.join(format!("{name}-key.pem")));
    let out = std::process::Command::new("/usr/bin/openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=rustremote-test", "-addext", "subjectAltName=DNS:rustremote-test", "-keyout"])
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    (cert, key)
}

struct TestServer {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl TestServer {
    fn start(port: u16, cert: &(PathBuf, PathBuf), password: &str, pc: &Pc) -> Self {
        Self::start_with(port, cert, password, pc, true)
    }

    /// `nla`: with Network Level Authentication, else TLS only.
    fn start_with(port: u16, cert: &(PathBuf, PathBuf), password: &str, pc: &Pc, nla: bool) -> Self {
        Self::run(port, cert, password, pc.clone(), pc.clone(), None, nla)
    }

    fn run(
        port: u16,
        cert: &(PathBuf, PathBuf),
        password: &str,
        input: Pc,
        display: impl RdpServerDisplay + 'static,
        gfx: Option<Box<dyn GfxServerFactory>>,
        nla: bool,
    ) -> Self {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (cert, password) = (cert.clone(), password.to_string());
        // On a busy Mac the port of a server that just ended can take a moment to be free.
        let t = Instant::now();
        while std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "port {port} stays taken");
            std::thread::sleep(Duration::from_millis(50));
        }
        let thread = std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, async move {
                    let id = TlsIdentityCtx::init_from_paths(&cert.0, &cert.1).unwrap();
                    let acceptor = id.make_acceptor().unwrap();
                    let builder = RdpServer::builder().with_addr(([127, 0, 0, 1], port));
                    let builder = if nla { builder.with_hybrid(acceptor, id.pub_key) } else { builder.with_tls(acceptor) };
                    let mut server = builder
                        .with_input_handler(input)
                        .with_display_handler(display)
                        .with_gfx_factory(gfx)
                        // RemoteFX, as real Windows PCs use; not the server library's own codecs.
                        .with_bitmap_codecs(server_codecs_capabilities(&["remotefx:on", "qoi:off", "qoiz:off"]).unwrap())
                        .build();
                    server.set_credentials(Some(Credentials { username: "tester".into(), password, domain: None }));
                    tokio::select! {
                        r = Box::pin(server.run()) => r.unwrap(),
                        _ = rx => {}
                    }
                });
            })
            .unwrap();
        let t = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "test server did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        Self { stop: Some(tx), thread: Some(thread) }
    }
}
impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.stop.take().map(|s| s.send(()));
        let _ = self.thread.take().map(|t| t.join());
    }
}

/// Below the ports the system hands out by itself: servers here stop and start
/// again, and nothing else may take the port meanwhile.
fn free_port() -> u16 {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    loop {
        let n = std::process::id().wrapping_mul(37).wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed));
        let port = 20000 + (n % 10000) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn tab(port: u16, user: &str, password: &str, known: &Path, f: impl FnOnce(&mut RdpOptions)) -> RdpTab {
    let mut s = Session { host: "127.0.0.1".into(), port, protocol: Protocol::Rdp, ..Session::default() };
    s.rdp.sound = false;
    f(&mut s.rdp);
    let c = ResolvedCreds { username: user.into(), domain: String::new(), password: password.into() };
    let mut t = RdpTab::new(&s, &c).unwrap();
    t.params.as_mut().unwrap().known = known.to_path_buf();
    t
}

fn frame(ctx: &Context, t: &mut RdpTab, events: Vec<Event>) {
    frame_at(ctx, egui::ViewportId::ROOT, t, events, Vec2::new(700.0, 560.0), 1.0);
}

fn frame_in(ctx: &Context, window: egui::ViewportId, t: &mut RdpTab, events: Vec<Event>) {
    frame_at(ctx, window, t, events, Vec2::new(700.0, 560.0), 1.0);
}

fn frame_at(ctx: &Context, window: egui::ViewportId, t: &mut RdpTab, events: Vec<Event>, size: Vec2, ppp: f32) {
    let screen = Rect::from_min_size(Pos2::ZERO, size);
    let viewport = egui::ViewportInfo { native_pixels_per_point: Some(ppp), ..Default::default() };
    let raw = egui::RawInput {
        viewport_id: window,
        viewports: [(window, viewport)].into_iter().collect(),
        screen_rect: Some(screen),
        events,
        focused: true,
        max_texture_side: Some(16384),
        ..Default::default()
    };
    let _ = ctx.run(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| t.ui(ui, &TabHost { parent_hwnd: 0, pixels_per_point: ppp, full: None }));
    });
}

/// Draws frames until `f` is true; answers certificate questions with `answer`.
fn until(ctx: &Context, t: &mut RdpTab, answer: Option<Answer>, what: &str, mut f: impl FnMut(&RdpTab) -> bool) {
    let began = Instant::now();
    loop {
        frame(ctx, t, vec![]);
        if let (Some(a), Some(sh)) = (answer, &t.sh) {
            if let Some(q) = &lock(&sh.st).ask {
                let _ = q.reply.send(a);
            }
        }
        if f(t) {
            return;
        }
        if began.elapsed() > Duration::from_secs(20) {
            let seen = t.sh.as_ref().map(|s| lock(&s.screen)).map(|s| (s.w, s.h, s.px.iter().copied().find(|p| *p != [0, 0, 0, 255])));
            panic!("waiting for {what}: {:?} {:#?} screen {seen:x?}", t.status(), t.log());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn asking(t: &RdpTab) -> Option<bool> {
    t.sh.as_ref().and_then(|s| lock(&s.st).ask.as_ref().map(|a| a.changed))
}
fn closed(t: &RdpTab) -> bool {
    matches!(t.status(), TabStatus::Closed(_))
}
fn shows_color(t: &RdpTab) -> bool {
    let sc = lock(&t.sh.as_ref().unwrap().screen);
    sc.w == W as usize && sc.h == H as usize && near(sc.px[sc.w * 100 + 100]) && near(sc.px[sc.w * 400 + 600])
}
fn near(p: [u8; 4]) -> bool {
    p[..3].iter().zip(&COLOR.to_be_bytes()[1..]).all(|(a, b)| a.abs_diff(*b) < 10)
}

#[test]
fn connects_draws_sends_input_and_reconnects() {
    let d = temp_dir();
    let known = d.0.join("known.txt");
    let (cert, cert2) = (make_cert(&d.0, "a"), make_cert(&d.0, "b"));
    let password = crate::store::new_id();
    let (port, pc, ctx) = (free_port(), Pc::default(), Context::default());
    let server = TestServer::start(port, &cert, &password, &pc);

    let mut t = tab(port, "tester", &password, &known, |_| {});
    until(&ctx, &mut t, None, "the certificate question", |t| asking(t) == Some(false));
    assert!(!known.exists());
    until(&ctx, &mut t, Some(Answer::Always), "the picture", |t| t.status() == TabStatus::Connected && shows_color(t));
    assert!(known.exists());

    frame(&ctx, &mut t, vec![key(Key::A, Key::A, true, Modifiers::NONE), text("a"), key(Key::A, Key::A, false, Modifiers::NONE)]);
    let mid = Pos2::new(350.0, 300.0);
    frame(&ctx, &mut t, vec![Event::PointerMoved(mid)]);
    frame(&ctx, &mut t, vec![Event::PointerButton { pos: mid, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
    frame(&ctx, &mut t, vec![Event::PointerButton { pos: mid, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE }]);
    until(&ctx, &mut t, None, "keys and clicks to arrive", |_| {
        let (k, m) = (lock(&pc.keys).join(" "), lock(&pc.mouse).join(" "));
        k.contains("Pressed { code: 30") && k.contains("Released { code: 30") && m.contains("Left, pressed: true") && m.contains("Left, pressed: false")
    });

    // A dialog open over it keeps the keyboard, even with no field in use.
    lock(&pc.keys).clear();
    let behind = |t: &mut RdpTab, events: Vec<Event>| {
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 560.0))), events, focused: true, ..Default::default() };
        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| t.ui(ui, &TabHost { parent_hwnd: 0, pixels_per_point: 1.0, full: None }));
            egui::Modal::new(egui::Id::new("dialog")).show(ctx, |ui| ui.label("Log in"));
        });
    };
    behind(&mut t, vec![]);
    behind(&mut t, vec![]);
    behind(&mut t, vec![key(Key::Z, Key::Z, true, Modifiers::NONE), text("z"), key(Key::Z, Key::Z, false, Modifiers::NONE)]);
    for _ in 0..3 {
        frame(&ctx, &mut t, vec![]);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!lock(&pc.keys).join(" ").contains("code: 44"), "typed into the dialog, sent to the PC");

    // Moved to its own window with a key held down: the key is let go, the
    // connection stays, and typing goes on there.
    lock(&pc.keys).clear();
    frame(&ctx, &mut t, vec![key(Key::B, Key::B, true, Modifiers::NONE), text("b")]);
    let own = egui::ViewportId::from_hash_of("own");
    t.hidden();
    t.moved(own);
    for _ in 0..3 {
        frame_in(&ctx, own, &mut t, vec![]);
    }
    frame_in(&ctx, own, &mut t, vec![key(Key::C, Key::C, true, Modifiers::NONE), text("c"), key(Key::C, Key::C, false, Modifiers::NONE)]);
    let began = Instant::now();
    loop {
        frame_in(&ctx, own, &mut t, vec![]);
        let k = lock(&pc.keys).join(" ");
        if k.contains("Released { code: 48") && k.contains("Pressed { code: 46") {
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(20), "{k}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!((t.status(), t.log().iter().filter(|l| *l == "connected").count()), (TabStatus::Connected, 1));
    t.hidden();
    t.moved(egui::ViewportId::ROOT);

    // The PC goes away and comes back: same certificate, no question.
    drop(server);
    until(&ctx, &mut t, None, "noticing the lost link", |t| matches!(t.status(), TabStatus::Reconnecting(_)));
    let server = TestServer::start(port, &cert, &password, &pc);
    until(&ctx, &mut t, None, "reconnecting", |t| t.status() == TabStatus::Connected);
    t.disconnect();
    assert!(closed(&t));
    drop(t);

    // Remembered: connects without asking.
    let mut t = tab(port, "tester", &password, &known, |_| {});
    until(&ctx, &mut t, None, "connecting to a known PC", |t| t.status() == TabStatus::Connected);
    drop((t, server));

    // Another certificate: warns, and "no" means no.
    let _server = TestServer::start(port, &cert2, &password, &pc);
    let mut t = tab(port, "tester", &password, &known, |_| {});
    until(&ctx, &mut t, None, "the changed-certificate warning", |t| asking(t) == Some(true));
    until(&ctx, &mut t, Some(Answer::No), "refusal", closed);
    assert!(format!("{:?}", t.status()).contains("not accepted"), "{:?}", t.status());
    assert!(!t.log().join("\n").contains(&password), "the password is never logged");
    let (log, intact) = audit::read(&d.0);
    assert!(intact && log.len() == 2 && log[1].detail.contains("changed=true decision=refused"), "{:?}", log.len());
}

#[test]
fn wrong_password_and_strict_mode_are_refused_once() {
    let d = temp_dir();
    let known = d.0.join("known.txt");
    let cert = make_cert(&d.0, "a");
    let password = crate::store::new_id();
    let (port, pc, ctx) = (free_port(), Pc::default(), Context::default());
    let _server = TestServer::start(port, &cert, &password, &pc);

    let mut t = tab(port, "tester", "not-the-password", &known, |_| {});
    until(&ctx, &mut t, Some(Answer::Once), "the login to fail", closed);
    assert!(!known.exists(), "\"once\" is not remembered");
    assert_eq!(t.log().iter().filter(|l| l.contains("attempt")).count(), 0, "no retries with a wrong password");

    let mut t = tab(port, "tester", &password, &known, |o| o.strict_cert = true);
    until(&ctx, &mut t, None, "strict mode to refuse", |t| {
        assert_eq!(asking(t), None);
        closed(t)
    });
    assert!(format!("{:?}", t.status()).contains("certificate"), "{:?}", t.status());
}

#[test]
fn failures_are_explained() {
    let (d, ctx) = (temp_dir(), Context::default());
    let known = d.0.join("known.txt");
    let mut t = tab(free_port(), "tester", "x", &known, |_| {});
    until(&ctx, &mut t, None, "a refused connection", closed);
    assert!(format!("{:?}", t.status()).contains("Could not connect"), "{:?}", t.status());
    let mut t = tab(1, "tester", "", &known, |_| {});
    until(&ctx, &mut t, None, "a missing password", closed);
    assert!(format!("{:?}", t.status()).contains("password are needed"), "{:?}", t.status());
    // Closed before it was ever drawn.
    let mut t = tab(1, "tester", "x", &known, |_| {});
    t.disconnect();
    assert!(closed(&t));
}

#[test]
fn hostile_screen_sizes_are_ignored() {
    let mut s = Screen::default();
    s.update(65535, 65535, 0, 0, 1, 1, &[1]);
    s.update(4, 4, 3, 0, 2, 1, &[1, 1]);
    s.update(4, 4, 0, 0, 4, 4, &[1]);
    assert!((s.w, s.h) == (0, 0) && s.take_damage().is_empty());
    s.update(4, 4, 3, 3, 1, 1, &[7]);
    assert_eq!(s.px[15], [0, 0, 7, 255]);
}

#[test]
fn only_the_gateway_address_counts_as_the_gateway() {
    assert!(is_gateway(Some("Gw.example:443"), "gw.example:443"));
    assert!(!is_gateway(Some("gw.example:443"), "pc.example:3389"));
    assert!(!is_gateway(None, "gw.example:443"));
}

/// A server that answers the first message by choosing plain TLS, though only
/// NLA was offered. Returns what was offered and what arrived afterwards.
#[test]
fn a_server_choosing_plain_tls_gets_nothing() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut head = [0u8; 4];
        s.read_exact(&mut head).unwrap();
        let mut request = vec![0u8; u16::from_be_bytes([head[2], head[3]]) as usize - 4];
        s.read_exact(&mut request).unwrap();
        // X.224 connection confirm, negotiation response: PROTOCOL_SSL.
        s.write_all(&[3, 0, 0, 19, 14, 0xd0, 0, 0, 0x12, 0x34, 0, 2, 0, 8, 0, 1, 0, 0, 0]).unwrap();
        let mut after = Vec::new();
        let _ = s.read_to_end(&mut after);
        (request[request.len() - 4], after)
    });
    let (d, ctx) = (temp_dir(), Context::default());
    let mut t = tab(port, "tester", "secret-for-test", &d.0.join("known.txt"), |o| o.ignore_cert = true);
    until(&ctx, &mut t, None, "plain TLS to be refused", closed);
    let (offered, after) = server.join().unwrap();
    assert_eq!(offered & 0x0b, 0x0a, "NLA only, no plain TLS");
    assert!(after.is_empty(), "nothing is sent after a choice that wasn't offered: {after:?}");
    assert!(format!("{:?}", t.status()).contains("Network Level Authentication"), "{:?}", t.status());
}

#[test]
fn a_tls_only_server_is_refused_unless_allowed() {
    let d = temp_dir();
    let known = d.0.join("known.txt");
    let cert = make_cert(&d.0, "a");
    let password = crate::store::new_id();
    let (port, pc, ctx) = (free_port(), Pc::default(), Context::default());
    let _server = TestServer::start_with(port, &cert, &password, &pc, false);

    let mut t = tab(port, "tester", &password, &known, |o| o.ignore_cert = true);
    until(&ctx, &mut t, None, "TLS without NLA to be refused", closed);
    assert!(format!("{:?}", t.status()).contains("Network Level Authentication"), "{:?}", t.status());

    let mut t = tab(port, "tester", &password, &known, |o| o.ignore_cert = true);
    t.params.as_mut().unwrap().allow_no_nla = true;
    until(&ctx, &mut t, None, "the allowed connection", |t| t.status() == TabStatus::Connected);
}

/// The window's size on a Retina screen reaches the PC, with its scale, and the
/// PC's new picture arrives without connecting again.
#[test]
fn the_remote_screen_follows_the_window() {
    let d = temp_dir();
    let cert = make_cert(&d.0, "a");
    let password = crate::store::new_id();
    let (port, pc, ctx) = (free_port(), Pc::default(), Context::default());
    let _server = TestServer::start(port, &cert, &password, &pc);
    let mut t = tab(port, "tester", &password, &d.0.join("known.txt"), |o| o.ignore_cert = true);
    until(&ctx, &mut t, None, "the picture", shows_color);
    let began = Instant::now();
    loop {
        frame_at(&ctx, egui::ViewportId::ROOT, &mut t, vec![], Vec2::new(900.0, 650.0), 2.0);
        let sc = lock(&t.sh.as_ref().unwrap().screen);
        if sc.w > 1700 && near(sc.px[sc.w * 1000 + 1500]) {
            break;
        }
        drop(sc);
        assert!(began.elapsed() < Duration::from_secs(20), "{:?} {:#?} {:?}", t.status(), t.log(), lock(&pc.asked));
        std::thread::sleep(Duration::from_millis(20));
    }
    let asked = lock(&pc.asked).clone();
    let (w, h, scale) = asked[asked.len() - 1];
    assert!((1700..1800).contains(&w) && (1200..1300).contains(&h) && scale == Some(200), "{asked:?}");
    assert!(!t.log().join("\n").contains("reconnecting"), "{:#?}", t.log());
}

/// Two small changes in opposite corners: one box around both, against each on its own.
/// cargo test --release -- --ignored --nocapture corners_speed
#[test]
#[ignore = "measures"]
fn corners_speed() {
    let (w, h) = (3840, 2160);
    let mut s = Screen::default();
    s.update(w, h, 0, 0, w, h, &vec![0x102030; w * h]);
    s.take_damage();
    let small = vec![7; 200 * 40];
    s.update(w, h, 0, 0, 200, 40, &small);
    s.update(w, h, w - 200, h - 40, 200, 40, &small);
    let parts = s.take_damage();
    for (what, areas) in [("one box", vec![(0, 0, w, h)]), ("apart", parts)] {
        let t = Instant::now();
        for _ in 0..50 {
            for a in &areas {
                std::hint::black_box(screen_image(&s, *a, 1));
            }
        }
        println!("{what}: {:.3} ms to copy", t.elapsed().as_secs_f64() * 1000.0 / 50.0);
    }
}

#[cfg(target_os = "macos")]
#[path = "rdp_gfx_tests.rs"]
mod gfx;

/// The Mac's RDP: characters go as characters, whatever the keyboards are.
#[test]
fn a_login_is_typed_into_rdp() {
    let d = temp_dir();
    let cert = make_cert(&d.0, "a");
    let password = crate::store::new_id();
    let (port, pc, ctx) = (free_port(), Pc::default(), Context::default());
    let server = TestServer::start(port, &cert, &password, &pc);
    let mut t = tab(port, "tester", &password, &d.0.join("known.txt"), |_| {});
    assert_eq!(t.fill_target(), Err(NOT_CONNECTED.to_string()));
    until(&ctx, &mut t, Some(Answer::Once), "the picture", |t| t.status() == TabStatus::Connected && shows_color(t));
    until(&ctx, &mut t, None, "what the PC takes", |t| lock(&t.sh.as_ref().unwrap().st).takes_text);
    let to = t.fill_target().unwrap();
    assert_eq!(to.way, Way::Characters);
    let one = |t: &str| Fill::one(t.to_string().into(), false);
    assert!(t.type_login(one("a\nb"), to.link).is_err());
    assert_eq!(t.type_login(one("ab"), to.link + 1), Err(LINK_CHANGED.to_string()));

    // Shift is held here: it goes up first.
    frame(&ctx, &mut t, vec![key(Key::Tab, Key::Tab, true, Modifiers::SHIFT)]);
    lock(&pc.keys).clear();
    let long = "Zz9".repeat(50);
    let secret = format!("P\u{e9}\u{416}\u{1f511}!{long}");
    t.type_login(Fill::both("me".to_string().into(), secret.clone().into(), true), to.link).unwrap();
    until(&ctx, &mut t, None, "Enter to arrive", |_| lock(&pc.keys).iter().any(|k| k.contains("Released { code: 28")));
    let keys = lock(&pc.keys).clone();
    let typed: Vec<u16> = keys.iter().filter_map(|k| k.strip_prefix("UnicodePressed(")?.strip_suffix(')')?.parse().ok()).collect();
    assert_eq!(String::from_utf16(&typed).unwrap(), format!("me{secret}"), "{keys:?}");
    let at = |what: &str| keys.iter().position(|k| k.contains(what)).unwrap_or_else(|| panic!("no {what}: {keys:?}"));
    assert!(at("Released { code: 42") < at("UnicodePressed"));
    assert!(at("Synchronize") < at("UnicodePressed"), "Caps Lock off first");
    assert!(!t.log().join("\n").contains(&long));

    // A PC that doesn't take characters: refused, not guessed.
    lock(&t.sh.as_ref().unwrap().st).takes_text = false;
    assert!(t.type_login(one("ab"), to.link).unwrap_err().contains("by hand"));
    lock(&t.sh.as_ref().unwrap().st).takes_text = true;

    // The link drops and comes back while the person is choosing.
    drop(server);
    until(&ctx, &mut t, None, "noticing the lost link", |t| matches!(t.status(), TabStatus::Reconnecting(_)));
    assert_eq!(t.type_login(one("ab"), to.link), Err(NOT_CONNECTED.to_string()));
    let _server = TestServer::start(port, &cert, &password, &pc);
    until(&ctx, &mut t, Some(Answer::Once), "reconnecting", |t| t.status() == TabStatus::Connected && lock(&t.sh.as_ref().unwrap().st).takes_text);
    lock(&pc.keys).clear();
    assert_eq!(t.type_login(one("ab"), to.link), Err(LINK_CHANGED.to_string()));
    for _ in 0..10 {
        frame(&ctx, &mut t, vec![]);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!lock(&pc.keys).iter().any(|k| k.contains("Unicode")));
}
