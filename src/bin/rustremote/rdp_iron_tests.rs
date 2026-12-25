//! Runs the RDP tab against a real RDP server inside the test, with NLA and
//! a throwaway certificate and password.

use super::*;
use crate::store::Protocol;
use ironrdp::connector::DesktopSize;
use ironrdp::pdu::input::fast_path::KeyboardFlags;
use ironrdp::pdu::rdp::capability_sets::server_codecs_capabilities;
use ironrdp::server::{
    BitmapUpdate, Credentials, DisplayContext, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer, RdpServerDisplay,
    RdpServerDisplayUpdates, RdpServerInputHandler, ServerResult, TlsIdentityCtx,
};
use std::num::{NonZeroU16, NonZeroUsize};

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
    s.damage = None;
    s.update(4, 3, 1, 1, 2, 1, &[7, 8]);
    assert_eq!((s.damage, s.px[5], s.px[6], s.px[7]), (Some((1, 1, 3, 2)), 7, 8, 1));
    s.update(4, 3, 3, 1, 2, 1, &[9, 9]); // outside: ignored
    assert_eq!(s.px[7], 1);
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
    std::fs::remove_file(&f).unwrap();
}

// ----------------------------------------------------------- end to end --

const W: u16 = 640;
const H: u16 = 480;
/// What the test server shows, as 0x00RRGGBB.
const COLOR: u32 = 0x2266CC;

#[derive(Clone, Default)]
struct Pc {
    keys: Arc<Mutex<Vec<String>>>,
    mouse: Arc<Mutex<Vec<String>>>,
}
impl RdpServerInputHandler for Pc {
    fn keyboard(&mut self, e: KeyboardEvent) {
        lock(&self.keys).push(format!("{e:?}"));
    }
    fn mouse(&mut self, e: MouseEvent) {
        lock(&self.mouse).push(format!("{e:?}"));
    }
}
struct Frames;
#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Frames {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let [_, r, g, b] = COLOR.to_be_bytes();
        let data = [b, g, r, 255].repeat(W as usize * H as usize);
        Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: NonZeroU16::new(W).unwrap(),
            height: NonZeroU16::new(H).unwrap(),
            format: PixelFormat::BgrA32,
            data: data.into(),
            stride: NonZeroUsize::new(W as usize * 4).unwrap(),
        })))
    }
}
#[async_trait::async_trait]
impl RdpServerDisplay for Pc {
    async fn size(&mut self) -> DesktopSize {
        DesktopSize { width: W, height: H }
    }
    async fn updates(&mut self, _: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(Frames))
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
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (cert, pc, password) = (cert.clone(), pc.clone(), password.to_string());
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
                        .with_input_handler(pc.clone())
                        .with_display_handler(pc)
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

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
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
    frame_in(ctx, egui::ViewportId::ROOT, t, events);
}

fn frame_in(ctx: &Context, window: egui::ViewportId, t: &mut RdpTab, events: Vec<Event>) {
    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 560.0));
    let raw = egui::RawInput { viewport_id: window, viewports: [(window, Default::default())].into_iter().collect(), screen_rect: Some(screen), events, focused: true, ..Default::default() };
    let _ = ctx.run(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| t.ui(ui, &TabHost { parent_hwnd: 0, pixels_per_point: 1.0 }));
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
            let seen = t.sh.as_ref().map(|s| lock(&s.screen)).map(|s| (s.w, s.h, s.px.iter().copied().find(|p| *p != 0)));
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
    let near = |p: u32| p.to_be_bytes().iter().zip(COLOR.to_be_bytes()).all(|(a, b)| a.abs_diff(b) < 10);
    sc.w == W as usize && sc.h == H as usize && near(sc.px[sc.w * 100 + 100]) && near(sc.px[sc.w * 400 + 600])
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
    assert!((s.w, s.h) == (0, 0) && s.damage.is_none());
    s.update(4, 4, 3, 3, 1, 1, &[7]);
    assert_eq!(s.px[15], 7);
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
