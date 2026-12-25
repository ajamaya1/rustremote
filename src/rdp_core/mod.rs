//! Remote Desktop to a Windows PC without any screen code, using IronRDP.
//! Made for the iPad app; the Mac app can move to it later.
//!
//! [`connect`] starts a thread that owns the connection and keeps a copy of the
//! remote screen. News comes through [`Callbacks`], on that thread; the app
//! draws what [`Session::take_frame`] hands it and sends input back.
//!
//! The rules are the Mac app's:
//! - Network Level Authentication is required unless the session allows less.
//! - An unknown certificate is shown and confirmed before the password is sent.
//! - A remembered certificate that changed is refused until it is confirmed.
//! - An RD Gateway always needs a valid certificate.
//! - Sizes from the server are limited, and our copy of the password is wiped.

mod clip;
mod conn;
mod input;
mod known;
mod screen;

pub use input::{scan_code, Button, KeyEvent, Mods, Scan, COMBOS};
pub use screen::{Frame, Rect, MAX_SIDE};

use input::Input;
use screen::Screen;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use zeroize::Zeroizing;

const MAX_LOG: usize = 200;
/// The size must stay the same this long before the PC is asked to change.
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(400);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// -------------------------------------------------------------- options --

/// What to do with a certificate that can't be verified, as most PCs have.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CertCheck {
    /// Ask the first time and whenever it changes.
    #[default]
    Ask,
    /// Only connect if the certificate is valid.
    ValidOnly,
    /// Accept any certificate from the PC (never from a gateway).
    AcceptAny,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Network {
    #[default]
    Auto,
    Lan,
    Broadband,
    Cellular,
    VerySlow,
}

impl Network {
    /// Worth saving data on.
    pub fn slow(self) -> bool {
        matches!(self, Network::Cellular | Network::VerySlow)
    }
}

/// Size of the remote screen in pixels, and its scale in percent. Always one
/// that Remote Desktop accepts.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Size {
    width: u16,
    height: u16,
    scale: u32,
}

impl Size {
    pub fn new(width: u32, height: u32, scale_percent: u32) -> Self {
        const VALID: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
        let px = |v: u32| v.clamp(200, MAX_SIDE as u32) as u16 & !1;
        let scale = VALID.into_iter().min_by_key(|v| v.abs_diff(scale_percent)).unwrap_or(100);
        Self { width: px(width), height: px(height), scale }
    }

    /// For an area of `width` x `height` points with `pixels_per_point` pixels
    /// each. On a slow network the picture has one pixel per point instead.
    pub fn for_view(width: f32, height: f32, pixels_per_point: f32, network: Network) -> Self {
        let ppp = if network.slow() { 1.0 } else { pixels_per_point };
        // Float to integer: too large becomes the maximum, not-a-number becomes 0.
        Self::new((width * ppp).round() as u32, (height * ppp).round() as u32, (ppp * 100.0).round() as u32)
    }

    pub fn width(self) -> u16 {
        self.width
    }
    pub fn height(self) -> u16 {
        self.height
    }
    pub fn scale_percent(self) -> u32 {
        self.scale
    }
}

/// Everything needed to connect. Not printable: it holds the password.
pub struct Options {
    pub host: String,
    pub port: u16,
    /// As typed: "name", "name@company.com", "PC\name" or ".\name".
    pub user: String,
    /// May be empty.
    pub domain: String,
    /// Wiped when the session ends.
    pub password: Zeroizing<String>,
    /// RD Gateway, "name" or "name:port"; empty for none. It gets the same login.
    pub gateway: String,
    pub certificate: CertCheck,
    /// Also accept TLS without Network Level Authentication, which hands the
    /// password to the PC before the PC has proved anything.
    pub allow_no_nla: bool,
    /// The PC's administrative session.
    pub admin: bool,
    pub clipboard: bool,
    pub sound: bool,
    pub auto_reconnect: bool,
    pub network: Network,
    pub size: Size,
    /// File with the certificates the user chose to trust. Same format as the
    /// Mac app's "rdp-known-pcs.txt".
    pub known_pcs: PathBuf,
}

impl Options {
    pub fn new(host: &str, user: &str, password: Zeroizing<String>, size: Size, known_pcs: PathBuf) -> Self {
        Self {
            host: host.into(),
            port: 3389,
            user: user.into(),
            domain: String::new(),
            password,
            gateway: String::new(),
            certificate: CertCheck::Ask,
            allow_no_nla: false,
            admin: false,
            clipboard: true,
            sound: true,
            auto_reconnect: true,
            network: Network::Auto,
            size,
            known_pcs,
        }
    }
}

// ------------------------------------------------------------ callbacks --

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Status {
    Connecting,
    Connected,
    Reconnecting { attempt: u32, of: u32 },
    /// The end. `None`: closed on purpose, here or on the PC.
    Closed(Option<Failure>),
}

/// Why a session ended, for the app's choice of buttons.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FailureKind {
    /// Username or password missing: ask for them.
    NeedLogin,
    /// The PC did not accept the login: ask again.
    Login,
    /// The certificate was refused, by the user or by the rules.
    Certificate,
    /// The PC doesn't do Network Level Authentication.
    NoNla,
    /// The PC refused this kind of connection.
    Refused,
    /// No connection.
    Unreachable,
    /// A running session broke off.
    Lost,
    /// The PC ended the session and said why.
    EndedByPc,
    /// Something else; see the message.
    Other,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Failure {
    pub kind: FailureKind,
    /// A sentence for the user.
    pub message: String,
}

impl Failure {
    fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

/// The question whether to trust a PC. Nothing secret has been sent yet, and
/// nothing will be until [`Session::answer_certificate`] says so.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CertificateAsk {
    /// "host:port"
    pub endpoint: String,
    /// SHA-256, like "AB:CD:…"
    pub fingerprint: String,
    /// This PC was trusted before with another certificate: warn.
    pub changed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    No,
    Once,
    Always,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub enum Pointer {
    #[default]
    Arrow,
    Hidden,
    Image(PointerImage),
}

/// Four bytes per pixel: red, green, blue, opacity (not premultiplied).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PointerImage {
    pub width: u16,
    pub height: u16,
    pub hot_x: u16,
    pub hot_y: u16,
    pub rgba: Vec<u8>,
}

/// News from a session. Called on the connection's thread and must return
/// quickly: hand the work to the app's own thread. After [`Session::close`] no
/// new call starts, but one that is already running may still finish.
pub trait Callbacks: Send + Sync + 'static {
    fn status(&self, status: Status);
    /// Show the question and answer with [`Session::answer_certificate`]. No
    /// answer within two minutes counts as "no".
    fn certificate(&self, ask: CertificateAsk);
    /// The question is over (answered, timed out or closed): take it away.
    fn certificate_done(&self) {}
    /// There is something to draw. Not called again until
    /// [`Session::take_frame`] has fetched it.
    fn frame(&self);
    fn pointer(&self, _pointer: Pointer) {}
    /// Text was copied on the PC.
    fn clipboard(&self, _text: String) {}
    /// For the app's security log. Never holds a name, address or password.
    fn security_event(&self, _what: &str, _detail: &str) {}
}

// -------------------------------------------------------------- session --

struct State {
    status: Status,
    log: Vec<String>,
    /// The fingerprint asked about, and where the answer goes.
    ask: Option<(String, mpsc::Sender<Answer>)>,
    /// The remote size asked for last: also used when reconnecting.
    size: Size,
    /// A new size, and since when it is wanted.
    resize: Option<(Size, Instant)>,
    /// When the current connection attempt is given up.
    deadline: Instant,
    /// Certificate accepted for this session only.
    trusted_once: Option<String>,
    refused: bool,
}

struct Shared {
    st: Mutex<State>,
    screen: Mutex<Screen>,
    input: Mutex<Input>,
    clip: Mutex<clip::Clip>,
    stop: AtomicBool,
    hurry: AtomicBool,
    /// Wakes the connection's thread.
    kick: Notify,
    callbacks: Mutex<Option<Arc<dyn Callbacks>>>,
}

impl Shared {
    fn log(&self, line: impl Into<String>) {
        let mut st = lock(&self.st);
        st.log.push(line.into());
        let excess = st.log.len().saturating_sub(MAX_LOG);
        st.log.drain(..excess);
    }

    /// Calls the app, unless the session was closed. Holds no lock meanwhile.
    fn tell(&self, f: impl FnOnce(&dyn Callbacks)) {
        let cb = lock(&self.callbacks).clone();
        if let Some(cb) = cb {
            f(&*cb);
        }
    }

    fn set(&self, s: Status) {
        {
            let mut st = lock(&self.st);
            if matches!(st.status, Status::Closed(_)) {
                return;
            }
            st.status = s.clone();
        }
        self.tell(|cb| cb.status(s));
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
}

/// A running session. Dropping it closes the connection.
pub struct Session {
    sh: Arc<Shared>,
}

/// Starts connecting and returns at once; the outcome comes through `callbacks`.
pub fn connect(options: Options, callbacks: Arc<dyn Callbacks>) -> Session {
    let sh = Arc::new(Shared {
        st: Mutex::new(State {
            status: Status::Connecting,
            log: Vec::new(),
            ask: None,
            size: options.size,
            resize: None,
            deadline: Instant::now() + conn::CONNECT_LIMIT,
            trusted_once: None,
            refused: false,
        }),
        screen: Mutex::new(Screen::default()),
        input: Mutex::new(Input::new(options.network.slow())),
        clip: Mutex::new(clip::Clip::new(options.clipboard)),
        stop: AtomicBool::new(false),
        hurry: AtomicBool::new(false),
        kick: Notify::new(),
        callbacks: Mutex::new(Some(callbacks)),
    });
    let started = std::thread::Builder::new().name("rdp".into()).stack_size(8 << 20).spawn({
        let sh = sh.clone();
        move || conn::run_session(options, sh)
    });
    if let Err(e) = started {
        sh.set(Status::Closed(Some(Failure::new(FailureKind::Other, format!("Could not start: {e}")))));
    }
    Session { sh }
}

impl Session {
    pub fn status(&self) -> Status {
        lock(&self.sh.st).status.clone()
    }

    /// What happened so far, for a details view. Never holds the password.
    pub fn log(&self) -> Vec<String> {
        lock(&self.sh.st).log.clone()
    }

    /// Answers the question about the certificate with this fingerprint. An
    /// answer to an older question is ignored; returns whether it counted.
    pub fn answer_certificate(&self, fingerprint: &str, answer: Answer) -> bool {
        match &lock(&self.sh.st).ask {
            Some((fp, reply)) if fp == fingerprint => reply.send(answer).is_ok(),
            _ => false,
        }
    }

    /// Hands over the screen and what changed since the last call, if
    /// anything did. The connection waits meanwhile, so only copy.
    pub fn take_frame<R>(&self, f: impl FnOnce(Frame<'_>) -> R) -> Option<R> {
        lock(&self.sh.screen).take(f)
    }

    /// The next [`Session::take_frame`] hands over the whole screen again.
    pub fn redraw(&self) {
        let news = lock(&self.sh.screen).damage_all();
        if news {
            self.sh.tell(|cb| cb.frame());
        }
    }

    /// Asks the PC for another screen size, once it stayed the same for a moment.
    pub fn resize(&self, size: Size) {
        {
            let mut st = lock(&self.sh.st);
            if size == st.size {
                st.resize = None;
            } else if st.resize.is_none_or(|(s, _)| s != size) {
                st.resize = Some((size, Instant::now()));
            }
        }
        self.sh.kick.notify_one();
    }

    fn input(&self, f: impl FnOnce(&mut Input)) {
        let mut i = lock(&self.sh.input);
        f(&mut i);
        i.flush();
        let waiting = i.next_flush().is_some();
        drop(i);
        if waiting {
            self.sh.kick.notify_one();
        }
    }

    /// Moves the pointer to this pixel of the remote screen.
    pub fn mouse_move(&self, x: u16, y: u16) {
        self.input(|i| i.mouse_move(x, y));
    }

    /// Presses or releases a button where the pointer is.
    pub fn mouse_button(&self, button: Button, down: bool) {
        self.input(|i| i.button(button, down));
    }

    /// Scrolls at the pointer, in points. Positive moves the content right and
    /// down, which is towards the start of a page.
    pub fn scroll(&self, x: f32, y: f32) {
        self.input(|i| i.scroll(x, y));
    }

    /// A key, pressed (again, if it repeats) or released.
    pub fn key(&self, event: &KeyEvent<'_>) {
        self.input(|i| i.key(event));
    }

    /// Types text, as from the on-screen keyboard, with `mods` held down. For
    /// long text use the clipboard: returns false, having typed nothing, if it
    /// is too much at once.
    #[must_use]
    pub fn text(&self, text: &str, mods: Mods) -> bool {
        let mut typed = false;
        self.input(|i| typed = i.text(text, mods));
        typed
    }

    /// Presses keys together, e.g. one of [`COMBOS`].
    pub fn combo(&self, keys: &[Scan]) {
        self.input(|i| i.combo(keys));
    }

    /// Lets go of every key and button, e.g. when the app loses the keyboard.
    pub fn release_all(&self) {
        self.input(Input::release_all);
    }

    /// Offers this text to the PC, which fetches it when it wants to. Returns
    /// false if it is too long or the clipboard isn't shared. Text that just came from the PC is not sent back.
    pub fn offer_clipboard(&self, text: &str) -> bool {
        clip::offer(&self.sh, text)
    }

    /// Tries again right now if the session is waiting to reconnect, e.g.
    /// because the app is back in front or the network changed.
    pub fn reconnect_now(&self) {
        if matches!(self.status(), Status::Reconnecting { .. }) {
            self.sh.hurry.store(true, Ordering::Release);
            self.sh.kick.notify_one();
        }
    }

    /// Ends the session. Can be called more than once.
    pub fn close(&self) {
        self.sh.stop.store(true, Ordering::Release);
        {
            let mut st = lock(&self.sh.st);
            if !matches!(st.status, Status::Closed(_)) {
                st.status = Status::Closed(None);
            }
            st.ask = None; // an open question ends as "no"
        }
        lock(&self.sh.input).close();
        lock(&self.sh.clip).forget();
        let callbacks = lock(&self.sh.callbacks).take();
        self.sh.kick.notify_one();
        drop(callbacks); // not while holding the lock: this may run the app's code
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_ones_remote_desktop_accepts() {
        let of = |s: Size| (s.width(), s.height(), s.scale_percent());
        assert_eq!(of(Size::for_view(1376.0, 1032.0, 2.0, Network::Auto)), (2752, 2064, 200)); // iPad Pro 13"
        assert_eq!(of(Size::for_view(801.0, 601.0, 2.0, Network::Cellular)), (800, 600, 100));
        assert_eq!(of(Size::for_view(10.0, 99999.0, 1.0, Network::Auto)), (200, 8192, 100));
        assert_eq!(of(Size::for_view(f32::NAN, f32::INFINITY, 1.3, Network::Auto)), (200, 8192, 125));
        assert_eq!(of(Size::new(0, u32::MAX, u32::MAX)), (200, 8192, 500));
    }
}
