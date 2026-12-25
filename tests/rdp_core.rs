//! Runs the screen-free Remote Desktop engine (src/rdp_core) against a real
//! RDP server inside the test, with NLA and a throwaway certificate and
//! password. Nothing leaves this computer.
#![cfg(not(windows))]

use ironrdp::cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp::cliprdr::pdu as clip;
use ironrdp::connector::DesktopSize;
use ironrdp::pdu::rdp::capability_sets::server_codecs_capabilities;
use ironrdp::server::{
    BitmapUpdate, CliprdrServerFactory, Credentials, DisplayContext, DisplayUpdate, KeyboardEvent, MouseEvent, PixelFormat, RdpServer,
    RdpServerDisplay, RdpServerDisplayUpdates, RdpServerInputHandler, ServerEvent, ServerEventSender, ServerResult, TlsIdentityCtx,
};
use rustremote::rdp_core::*;
use std::num::{NonZeroU16, NonZeroUsize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc::UnboundedSender;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------ the "PC" --

/// What the test server shows, as 0x00RRGGBB.
const COLOR: u32 = 0x2266CC;
const FROM_PC: &str = "copied on the PC\nsecond line é😀";

#[derive(Clone)]
struct Pc {
    input: Arc<Mutex<Vec<String>>>,
    size: Arc<Mutex<(u16, u16)>>,
    /// Text the PC pasted from us.
    pasted: Arc<Mutex<Vec<String>>>,
    events: Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>,
}
impl Default for Pc {
    fn default() -> Self {
        Self { input: Default::default(), size: Arc::new(Mutex::new((640, 480))), pasted: Default::default(), events: Default::default() }
    }
}
impl Pc {
    fn saw(&self, what: &str) -> bool {
        lock(&self.input).join(" ").contains(what)
    }
    fn clipboard(&self, m: ClipboardMessage) {
        if let Some(s) = &*lock(&self.events) {
            let _ = s.send(ServerEvent::Clipboard(m));
        }
    }
    /// Someone copies text on the PC.
    fn copy(&self) {
        self.clipboard(ClipboardMessage::SendInitiateCopy(vec![clip::ClipboardFormat::new(clip::ClipboardFormatId::CF_UNICODETEXT)]));
    }
}
impl RdpServerInputHandler for Pc {
    fn keyboard(&mut self, e: KeyboardEvent) {
        lock(&self.input).push(format!("{e:?}"));
    }
    fn mouse(&mut self, e: MouseEvent) {
        lock(&self.input).push(format!("{e:?}"));
    }
}

struct Frames {
    pc: Pc,
    shown: (u16, u16),
}
#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Frames {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (w, h) = *lock(&self.pc.size);
        if (w, h) != self.shown {
            self.shown = (w, h);
            return Ok(Some(DisplayUpdate::Resize(DesktopSize { width: w, height: h })));
        }
        let [_, r, g, b] = COLOR.to_be_bytes();
        let data = [b, g, r, 255].repeat(w as usize * h as usize);
        Ok(Some(DisplayUpdate::Bitmap(BitmapUpdate {
            x: 0,
            y: 0,
            width: NonZeroU16::new(w).unwrap(),
            height: NonZeroU16::new(h).unwrap(),
            format: PixelFormat::BgrA32,
            data: data.into(),
            stride: NonZeroUsize::new(w as usize * 4).unwrap(),
        })))
    }
}
#[async_trait::async_trait]
impl RdpServerDisplay for Pc {
    async fn size(&mut self) -> DesktopSize {
        let (width, height) = *lock(&self.size);
        DesktopSize { width, height }
    }
    async fn updates(&mut self, _: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        let shown = *lock(&self.size);
        Ok(Box::new(Frames { pc: self.clone(), shown }))
    }
    fn request_layout(&mut self, layout: ironrdp::displaycontrol::pdu::DisplayControlMonitorLayout) {
        let (w, h) = layout.desktop_size();
        let scale = layout.monitors()[0].desktop_scale_factor();
        lock(&self.input).push(format!("layout {w}x{h} {scale:?}"));
        *lock(&self.size) = (w as u16, h as u16);
    }
}

/// The PC's clipboard. It fetches what we offer right away.
struct PcClipboard(Pc);
impl ServerEventSender for PcClipboard {
    fn set_sender(&mut self, s: UnboundedSender<ServerEvent>) {
        *lock(&self.0.events) = Some(s);
    }
}
impl CliprdrBackendFactory for PcClipboard {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(PcBackend(self.0.clone()))
    }
}
impl CliprdrServerFactory for PcClipboard {}

struct PcBackend(Pc);
impl std::fmt::Debug for PcBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PcBackend")
    }
}
ironrdp::core::impl_as_any!(PcBackend);
impl CliprdrBackend for PcBackend {
    fn temporary_directory(&self) -> &str {
        ".cliprdr"
    }
    fn client_capabilities(&self) -> clip::ClipboardGeneralCapabilityFlags {
        clip::ClipboardGeneralCapabilityFlags::empty()
    }
    fn on_ready(&mut self) {}
    fn on_request_format_list(&mut self) {}
    fn on_process_negotiated_capabilities(&mut self, _: clip::ClipboardGeneralCapabilityFlags) {}
    fn on_remote_copy(&mut self, formats: &[clip::ClipboardFormat]) {
        lock(&self.0.input).push(format!("offered {}", formats.len()));
        if let Some(f) = formats.first() {
            self.0.clipboard(ClipboardMessage::SendInitiatePaste(f.id()));
        }
    }
    fn on_format_data_request(&mut self, _: clip::FormatDataRequest) {
        let text = FROM_PC.replace('\n', "\r\n");
        self.0.clipboard(ClipboardMessage::SendFormatData(clip::FormatDataResponse::new_unicode_string(&text)));
    }
    fn on_format_data_response(&mut self, r: clip::FormatDataResponse<'_>) {
        lock(&self.0.pasted).push(r.to_unicode_string().unwrap());
    }
    fn on_file_contents_request(&mut self, _: clip::FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: clip::FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: clip::LockDataId) {}
    fn on_unlock(&mut self, _: clip::LockDataId) {}
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn random() -> String {
    format!("{:032x}", rand::random::<u128>())
}
fn temp_dir() -> Dir {
    let d = std::env::temp_dir().join(format!("rr-core-{}", random()));
    std::fs::create_dir(&d).unwrap();
    Dir(d)
}

type Cert = (PathBuf, PathBuf);

fn make_cert(dir: &Path, name: &str) -> Cert {
    let (cert, key) = (dir.join(format!("{name}.pem")), dir.join(format!("{name}-key.pem")));
    let out = std::process::Command::new("/usr/bin/openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=rustremote-test"])
        .args(["-addext", "subjectAltName=DNS:rustremote-test", "-keyout"])
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .env_clear() // in the iOS simulator, its settings would confuse a Mac program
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
    /// `nla`: with Network Level Authentication, else TLS only.
    fn start(port: u16, cert: &Cert, password: &str, pc: &Pc, nla: bool) -> Self {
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
                        .with_display_handler(pc.clone())
                        .with_cliprdr_factory(Some(Box::new(PcClipboard(pc))))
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

// ----------------------------------------------------------- the "app" --

#[derive(Default)]
struct App {
    statuses: Mutex<Vec<Status>>,
    ask: Mutex<Option<CertificateAsk>>,
    asked: Mutex<u32>,
    frames: Mutex<u32>,
    texts: Mutex<Vec<String>>,
    security: Mutex<Vec<String>>,
}
impl Callbacks for App {
    fn status(&self, s: Status) {
        lock(&self.statuses).push(s);
    }
    fn certificate(&self, a: CertificateAsk) {
        *lock(&self.asked) += 1;
        *lock(&self.ask) = Some(a);
    }
    fn certificate_done(&self) {
        *lock(&self.ask) = None;
    }
    fn frame(&self) {
        *lock(&self.frames) += 1;
    }
    fn clipboard(&self, t: String) {
        lock(&self.texts).push(t);
    }
    fn security_event(&self, what: &str, detail: &str) {
        lock(&self.security).push(format!("{what} {detail}"));
    }
}

struct Test {
    app: Arc<App>,
    s: Session,
}

fn start(port: u16, user: &str, password: &str, known: &Path, f: impl FnOnce(&mut Options)) -> Test {
    let size = Size::for_view(400.0, 300.0, 2.0, Network::Auto);
    let mut o = Options::new("127.0.0.1", user, password.to_string().into(), size, known.to_path_buf());
    o.port = port;
    o.sound = false;
    f(&mut o);
    let app = Arc::new(App::default());
    Test { s: connect(o, app.clone()), app }
}

impl Test {
    fn until(&self, what: &str, mut f: impl FnMut(&Test) -> bool) {
        let began = Instant::now();
        while !f(self) {
            if began.elapsed() > Duration::from_secs(20) {
                panic!("waiting for {what}: {:?} {:#?}", self.s.status(), self.s.log());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn asking(&self) -> Option<CertificateAsk> {
        lock(&self.app.ask).clone()
    }
    fn answer(&self, a: Answer) {
        self.until("the certificate question", |t| t.asking().is_some());
        assert!(self.s.answer_certificate(&self.asking().unwrap().fingerprint, a));
    }
    fn connected(&self) {
        self.until("connecting", |t| t.s.status() == Status::Connected);
    }
    fn failure(&self) -> Failure {
        self.until("the end", |t| matches!(t.s.status(), Status::Closed(_)));
        match self.s.status() {
            Status::Closed(Some(f)) => f,
            s => panic!("{s:?}"),
        }
    }
    /// Waits for the picture in this size and the right color everywhere.
    fn picture(&self, w: usize, h: usize) {
        let near = |p: u32| p >> 24 == 255 && p.to_be_bytes()[1..].iter().zip(&COLOR.to_be_bytes()[1..]).all(|(a, b)| a.abs_diff(*b) < 10);
        let mut seen = String::new();
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(20) {
            self.s.redraw();
            let good = self.s.take_frame(|f| {
                assert_eq!(f.pixels.len(), f.width * f.height);
                assert!(f.dirty.iter().all(|r| r.x + r.width <= f.width && r.y + r.height <= f.height));
                let wrong = f.pixels.iter().filter(|p| !near(**p)).count();
                seen = format!("{} x {}, {wrong} wrong pixels", f.width, f.height);
                (f.width, f.height, wrong) == (w, h, 0)
            });
            if good == Some(true) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("waiting for the picture in {w} x {h}: saw {seen}, {:#?}", self.s.log());
    }
}

// --------------------------------------------------------------- tests --

#[test]
fn connects_draws_sends_input_and_reconnects() {
    let d = temp_dir();
    let known = d.0.join("known.txt");
    let (cert, cert2) = (make_cert(&d.0, "a"), make_cert(&d.0, "b"));
    let (password, port, pc) = (random(), free_port(), Pc::default());
    let server = TestServer::start(port, &cert, &password, &pc, true);

    let t = start(port, "tester", &password, &known, |_| {});
    t.until("the certificate question", |t| t.asking().is_some());
    let ask = t.asking().unwrap();
    assert!(!ask.changed && ask.endpoint == format!("127.0.0.1:{port}") && ask.fingerprint.len() == 95, "{ask:?}");
    assert!(!t.s.answer_certificate("AB:CD", Answer::Always), "an answer to another question doesn't count");
    std::thread::sleep(Duration::from_millis(300));
    assert!(t.s.status() == Status::Connecting && t.asking().is_some() && !known.exists());
    t.answer(Answer::Always);
    t.connected();
    t.picture(640, 480);
    assert!(known.exists() && t.asking().is_none());

    let mut key = KeyEvent { usage: 0x04, down: true, base: Some('a'), text: Some("a"), mods: Mods::default() };
    t.s.key(&key);
    key.down = false;
    t.s.key(&key);
    assert!(t.s.text("é", Mods::default()));
    t.s.mouse_move(320, 240);
    t.s.mouse_button(Button::Left, true);
    t.s.mouse_button(Button::Left, false);
    for x in 0..50 {
        t.s.mouse_move(400 + x, 300); // the last one must arrive by itself
    }
    t.until("keys and clicks to arrive", |_| {
        ["Pressed { code: 30", "Released { code: 30", "233", "Left, pressed: true", "Left, pressed: false", "x: 320, y: 240", "x: 449, y: 300"]
            .iter()
            .all(|w| pc.saw(w))
    });
    assert!(!pc.saw("x: 420,"), "movements in between are left out: {:?}", lock(&pc.input));

    // The PC goes away and comes back: same certificate, no question.
    drop(server);
    t.until("noticing the lost link", |t| matches!(t.s.status(), Status::Reconnecting { .. }));
    let server = TestServer::start(port, &cert, &password, &pc, true);
    t.s.reconnect_now();
    t.connected();
    assert_eq!(*lock(&t.app.asked), 1);
    t.s.close();
    assert_eq!(t.s.status(), Status::Closed(None));
    let told = lock(&t.app.statuses).clone();
    assert!(!told.iter().any(|s| matches!(s, Status::Closed(_))), "closing it yourself is no news: {told:?}");
    assert_eq!(*lock(&t.app.security), ["rdp.certificate changed=false decision=trusted-from-now-on"]);
    drop(t);

    // Remembered: connects without asking.
    let t = start(port, "tester", &password, &known, |_| {});
    t.connected();
    assert_eq!(*lock(&t.app.asked), 0);
    drop((t, server));

    // Another certificate: warns, and "no" means no.
    let _server = TestServer::start(port, &cert2, &password, &pc, true);
    let t = start(port, "tester", &password, &known, |_| {});
    t.until("the changed-certificate warning", |t| t.asking().is_some_and(|a| a.changed));
    t.answer(Answer::No);
    let f = t.failure();
    assert!(f.kind == FailureKind::Certificate && f.message.contains("not accepted"), "{f:?}");
    assert!(!t.s.log().join("\n").contains(&password), "the password is never logged");
    assert_eq!(*lock(&t.app.security), ["rdp.certificate changed=true decision=refused"]);
}

#[test]
fn the_size_follows_and_text_is_shared() {
    let d = temp_dir();
    let cert = make_cert(&d.0, "a");
    let (password, port, pc) = (random(), free_port(), Pc::default());
    let _server = TestServer::start(port, &cert, &password, &pc, true);
    let t = start(port, "tester", &password, &d.0.join("known.txt"), |o| o.certificate = CertCheck::AcceptAny);
    assert!(t.s.offer_clipboard("from the iPad\nsecond line")); // before the connection is up
    t.connected();
    t.picture(640, 480);

    let pasted = |text: &str| lock(&pc.pasted).last().is_some_and(|p| p == text);
    t.until("our text on the PC", |_| pasted("from the iPad\r\nsecond line"));
    pc.copy();
    t.until("the PC's text here", |t| lock(&t.app.texts).last().is_some_and(|x| x == FROM_PC));
    let offers = || lock(&pc.input).iter().filter(|l| l.starts_with("offered")).count();
    let before = offers();
    assert!(t.s.offer_clipboard(FROM_PC), "it came from there: not sent back");
    assert!(!t.s.offer_clipboard(&"x".repeat(9 << 20)), "too long");
    assert!(t.s.offer_clipboard("newer"));
    t.until("the newer text on the PC", |_| pasted("newer"));
    assert_eq!(offers(), before + 1);

    // Only the last of several sizes is asked for. (Multiples of 64: RemoteFX
    // blurs the corner of anything else.)
    for w in [500, 510, 576] {
        t.s.resize(Size::new(w, 384, 200));
        std::thread::sleep(Duration::from_millis(50));
    }
    t.until("the new size at the PC", |_| pc.saw("layout 576x384 Some(200)"));
    t.picture(576, 384);
    assert!(!pc.saw("layout 500") && !pc.saw("layout 510"), "{:?}", lock(&pc.input));
    assert_eq!(t.s.status(), Status::Connected);
}

#[test]
fn wrong_password_and_strict_mode_are_refused_once() {
    let d = temp_dir();
    let known = d.0.join("known.txt");
    let cert = make_cert(&d.0, "a");
    let (password, port, pc) = (random(), free_port(), Pc::default());
    let _server = TestServer::start(port, &cert, &password, &pc, true);

    let t = start(port, "tester", "not-the-password", &known, |_| {});
    t.answer(Answer::Once);
    let f = t.failure();
    assert_eq!(f.kind, FailureKind::Login, "{f:?}");
    assert!(!known.exists(), "\"once\" is not remembered");
    let told = lock(&t.app.statuses).clone();
    assert_eq!(told, [Status::Closed(Some(f))], "no retries with a wrong password");

    let t = start(port, "tester", &password, &known, |o| o.certificate = CertCheck::ValidOnly);
    let f = t.failure();
    assert!(f.kind == FailureKind::Certificate && f.message.contains("only accepts valid"), "{f:?}");
    assert_eq!(*lock(&t.app.asked), 0);
}

#[test]
fn failures_are_explained() {
    let d = temp_dir();
    let known = d.0.join("known.txt");
    let f = start(free_port(), "tester", "x", &known, |_| {}).failure();
    assert!(f.kind == FailureKind::Unreachable && f.message.contains("Could not connect"), "{f:?}");
    for (user, password) in [("tester", ""), (" ", "x")] {
        let f = start(1, user, password, &known, |_| {}).failure();
        assert!(f.kind == FailureKind::NeedLogin && f.message.contains("password are needed"), "{f:?}");
    }
    // Closed right away.
    let t = start(free_port(), "tester", "x", &known, |_| {});
    t.s.close();
    assert_eq!(t.s.status(), Status::Closed(None));
    t.s.close();
    t.s.mouse_move(1, 1);
    assert!(!t.s.offer_clipboard("x") && t.s.take_frame(|_| ()).is_none());
}

#[test]
fn closing_ends_the_certificate_question() {
    let d = temp_dir();
    let cert = make_cert(&d.0, "a");
    let (port, pc) = (free_port(), Pc::default());
    let _server = TestServer::start(port, &cert, "x", &pc, true);
    let t = start(port, "tester", "x", &d.0.join("known.txt"), |_| {});
    t.until("the certificate question", |t| t.asking().is_some());
    let fp = t.asking().unwrap().fingerprint;
    t.s.close();
    assert!(!t.s.answer_certificate(&fp, Answer::Always));
    t.until("the thread to end", |t| t.s.log().iter().any(|l| l == "disconnected"));
    assert!(!d.0.join("known.txt").exists());
    assert_eq!(Arc::strong_count(&t.app), 1, "the callbacks are let go");
}

#[test]
fn an_unreasonable_screen_size_ends_the_session() {
    let d = temp_dir();
    let cert = make_cert(&d.0, "a");
    let (password, port, pc) = (random(), free_port(), Pc::default());
    *lock(&pc.size) = (16000, 300);
    let _server = TestServer::start(port, &cert, &password, &pc, true);
    let t = start(port, "tester", &password, &d.0.join("known.txt"), |o| o.certificate = CertCheck::AcceptAny);
    let f = t.failure();
    assert!(f.message.contains("unreasonable screen size (16000 x 300)"), "{f:?}");
    assert!(t.s.take_frame(|_| ()).is_none());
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
    let d = temp_dir();
    let t = start(port, "tester", "secret-for-test", &d.0.join("known.txt"), |o| o.certificate = CertCheck::AcceptAny);
    let f = t.failure();
    let (offered, after) = server.join().unwrap();
    assert_eq!(offered & 0x0b, 0x0a, "NLA only, no plain TLS");
    assert!(after.is_empty(), "nothing is sent after a choice that wasn't offered: {after:?}");
    assert!(f.kind == FailureKind::NoNla && f.message.contains("Network Level Authentication"), "{f:?}");
}

#[test]
fn a_tls_only_server_is_refused_unless_allowed() {
    let d = temp_dir();
    let known = d.0.join("known.txt");
    let cert = make_cert(&d.0, "a");
    let (password, port, pc) = (random(), free_port(), Pc::default());
    let _server = TestServer::start(port, &cert, &password, &pc, false);
    let t = start(port, "tester", &password, &known, |o| o.certificate = CertCheck::AcceptAny);
    assert_eq!(t.failure().kind, FailureKind::NoNla);
    let t = start(port, "tester", &password, &known, |o| {
        o.certificate = CertCheck::AcceptAny;
        o.allow_no_nla = true;
    });
    t.connected();
}

/// Accepts one TLS connection, after an X.224 answer choosing NLA if `rdp`.
/// Returns whether the handshake was completed, and what came through it.
fn tls_listener(cert: &Cert, rdp: bool) -> (u16, std::thread::JoinHandle<(bool, Vec<u8>)>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let cert = cert.clone();
    let thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            use tokio::io::AsyncWriteExt;
            listener.set_nonblocking(true).unwrap();
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let acceptor = TlsIdentityCtx::init_from_paths(&cert.0, &cert.1).unwrap().make_acceptor().unwrap();
            let (mut s, _) = listener.accept().await.unwrap();
            if rdp {
                let mut head = [0u8; 4];
                s.read_exact(&mut head).await.unwrap();
                let mut rest = vec![0u8; u16::from_be_bytes([head[2], head[3]]) as usize - 4];
                s.read_exact(&mut rest).await.unwrap();
                s.write_all(&[3, 0, 0, 19, 14, 0xd0, 0, 0, 0x12, 0x34, 0, 2, 0, 8, 0, 2, 0, 0, 0]).await.unwrap();
            }
            match acceptor.accept(s).await {
                Err(_) => (false, Vec::new()),
                Ok(mut tls) => {
                    let mut got = Vec::new();
                    let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut got)).await;
                    (true, got)
                }
            }
        })
    });
    (port, thread)
}

#[test]
fn nothing_is_sent_to_a_pc_that_was_not_accepted() {
    let d = temp_dir();
    let (port, pc) = tls_listener(&make_cert(&d.0, "a"), true);
    let t = start(port, "tester", "secret-for-test", &d.0.join("known.txt"), |_| {});
    t.until("the certificate question", |t| t.asking().is_some());
    std::thread::sleep(Duration::from_millis(500));
    assert!(!pc.is_finished(), "still waiting for the answer");
    t.answer(Answer::No);
    assert_eq!(t.failure().kind, FailureKind::Certificate);
    assert_eq!(pc.join().unwrap(), (false, vec![]));
}

/// Whatever the session says about the PC's certificate, a gateway's must be valid.
#[test]
fn a_gateway_needs_a_valid_certificate() {
    let d = temp_dir();
    let cert = make_cert(&d.0, "a");
    for check in [CertCheck::Ask, CertCheck::AcceptAny, CertCheck::ValidOnly] {
        let (port, gateway) = tls_listener(&cert, false);
        let t = start(1, "tester", "secret-for-test", &d.0.join("known.txt"), |o| {
            o.gateway = format!("127.0.0.1:{port}");
            o.certificate = check;
        });
        let f = t.failure();
        assert!(f.kind == FailureKind::Certificate, "{check:?}: {f:?}");
        assert_eq!(*lock(&t.app.asked), 0, "{check:?}: no way around it");
        assert_eq!(gateway.join().unwrap(), (false, vec![]), "{check:?}: it got nothing");
    }
}

// ------------------------------------------------- the app's interface --

mod app {
    use super::*;
    use rustremote::ffi::*;
    use serde_json::{json, Value};
    use std::ffi::c_void;

    const NONE: RrStr = RrStr { data: std::ptr::null(), len: 0 };
    fn s(t: &str) -> RrStr {
        RrStr { data: t.as_ptr(), len: t.len() }
    }
    fn take(r: RrReply) -> (i32, String) {
        let body = if r.body.len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(r.body.data, r.body.len) }.to_vec() };
        unsafe { rr_bytes_free(r.body) };
        (r.status, String::from_utf8(body).unwrap())
    }
    fn ok(r: RrReply) -> Value {
        let (status, body) = take(r);
        assert_eq!(status, RR_OK, "{body}");
        serde_json::from_str(&body).unwrap_or_default()
    }
    fn until(what: &str, mut f: impl FnMut() -> bool) {
        let began = Instant::now();
        while !f() {
            assert!(began.elapsed() < Duration::from_secs(20), "waited for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    extern "C" fn no_wake(_: *mut c_void, _: i32) {}
    extern "C" fn size(v: *mut c_void, w: usize, h: usize) {
        unsafe { (*v.cast::<(usize, usize, u32)>()).0 = w };
        unsafe { (*v.cast::<(usize, usize, u32)>()).1 = h };
    }
    extern "C" fn rect(v: *mut c_void, _: usize, _: usize, w: usize, h: usize, px: *const u32, stride: usize) {
        unsafe { (*v.cast::<(usize, usize, u32)>()).2 = *px.add((h - 1) * stride + w - 1) };
    }

    #[test]
    fn a_saved_session_asks_connects_and_works() {
        let d = temp_dir();
        std::env::set_var("RUSTREMOTE_DATA_DIR", d.0.join("data"));
        let cert = make_cert(&d.0, "a");
        let (password, port, pc) = (random(), free_port(), Pc::default());
        let _server = TestServer::start(port, &cert, &password, &pc, true);
        ok(unsafe { rr_vault_create(s("only for this test")) });
        let session = json!({ "protocol": "Rdp", "host": "127.0.0.1", "port": port, "username": "tester", "rdp": { "sound": false } }).to_string();
        let id = ok(unsafe { rr_session_save(s(&session), NONE) })["id"].as_str().unwrap().to_string();

        let open = json!({ "id": id, "view": { "width": 1280, "height": 768, "scale": 200 } }).to_string();
        let open = |name: RrStr, pw: RrStr, remember| unsafe { rr_screen_open(s(&open), name, pw, remember, no_wake, std::ptr::null_mut()) };
        let (status, ask) = take(open(NONE, NONE, false));
        assert!(status == RR_NEEDS_LOGIN && ask.contains("tester"), "{ask}");

        // A wrong password, and its certificate accepted once only.
        let state = |n: u64| ok(rr_screen_state(n));
        let answer = |n: u64, a: i32| {
            until("the question", || !state(n)["question"].is_null());
            let q = state(n)["question"].clone();
            assert!(q["type"] == "certificate" && q["changed"] == false && q["fingerprint"].as_str().unwrap().len() == 95, "{q}");
            let number = q["id"].as_u64().unwrap();
            assert!(!unsafe { rr_screen_answer(n, number + 1, a, NONE) });
            assert!(unsafe { rr_screen_answer(n, number, a, NONE) });
            assert!(!unsafe { rr_screen_answer(n, number, a, NONE) }, "answered already");
        };
        let n = ok(open(s("tester"), s("wrong"), false))["screen"].as_u64().unwrap();
        answer(n, 1);
        until("the end", || state(n)["status"] == "closed");
        assert_eq!(state(n)["login_refused"], true);
        rr_screen_close(n);

        let n = ok(open(s("tester"), s(&password), true))["screen"].as_u64().unwrap();
        answer(n, 2);
        until("connecting", || state(n)["status"] == "connected");
        let mut seen = (0usize, 0usize, 0u32);
        until("the picture", || {
            rr_screen_frame(n, (&mut seen as *mut (usize, usize, u32)).cast(), size, rect);
            seen.0 > 0 && seen.2 != 0
        });
        assert!(seen.2.to_be_bytes().iter().zip(0xFF22_66CCu32.to_be_bytes()).all(|(a, b)| a.abs_diff(b) < 10), "{:x}", seen.2);
        rr_screen_pointer(n, 0, 30, 40);
        rr_screen_pointer(n, 4, 30, 40);
        rr_screen_pointer(n, 0, 30, 40);
        unsafe { rr_screen_press(n, 0x04, true, 0, s("a"), s("a")) };
        unsafe { rr_screen_press(n, 0x04, false, 0, NONE, NONE) };
        unsafe { rr_screen_text(n, s("é")) };
        until("the input", || ["x: 30, y: 40", "Right, pressed: true", "Right, pressed: false", "Pressed { code: 30", "233"].iter().all(|w| pc.saw(w)));
        rr_screen_resize(n, 1024, 768, 100, 0, 0);
        until("the new size", || pc.saw("layout 1024x768"));
        pc.copy();
        until("the PC's text", || state(n)["has_clipboard"] == true);
        assert_eq!(ok(rr_sessions())["sessions"][0]["has_password"], true);
        rr_screen_close(n);

        // Password and certificate are both remembered now.
        let n = ok(open(NONE, NONE, false))["screen"].as_u64().unwrap();
        until("connecting", || state(n)["status"] == "connected");
        rr_screen_close(n);
        rr_vault_lock();
    }

    /// For trying the app in the simulator: name "tester", password "test-login".
    #[test]
    #[ignore = "runs until it is stopped"]
    fn stand_in() {
        let d = temp_dir();
        let cert = make_cert(&d.0, "a");
        let _server = TestServer::start(3399, &cert, "test-login", &Pc::default(), true);
        loop {
            std::thread::park();
        }
    }
}
