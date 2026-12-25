//! The connection part of Remote Desktop (IronRDP): connecting, the
//! certificate question, reconnecting, and a copy of the remote screen.
//! Knows nothing about windows or drawing, so other apps can use it too:
//! `run_session` runs on a thread of its own and calls `Shared::wake` when
//! there is something new to look at.
//!
//! Left out on purpose, as of IronRDP 0.19:
//! - UDP: only the reliable kind, which waits for lost packets as TCP does, so
//!   it gains little; and the session ends when the UDP side drops.
//! - Several monitors: the library can ask for them, but the app would need a
//!   full screen window on each one.
//! - The picture cache kept on disk: it would store parts of the remote screen
//!   unencrypted.

use crate::audit;
use crate::store::{RdpNetwork, RdpOptions};
use crate::tabs::TabStatus;
use anyhow::{anyhow, Result};
use ironrdp::client::config::{ClipboardType, Config, ConfigBuilder, Destination, TransportKind};
use ironrdp::client::h264::H264DecoderFactory;
use ironrdp::client::output_channel::{output_channel, OutputEventReceiver};
use ironrdp::client::rdp::{AutoReconnectDecision, RdpClient, RdpInputSender, RdpOutputEvent};
use ironrdp::connector::{ConnectorError, ConnectorErrorKind};
use ironrdp::pdu::gcc::ConnectionType;
use ironrdp::pdu::rdp::capability_sets::{InputFlags, MajorPlatformType};
use ironrdp::pdu::rdp::client_info::PerformanceFlags;
use ironrdp::session::GracefulDisconnectReason;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

#[cfg(target_vendor = "apple")]
#[path = "rdp_h264.rs"]
pub mod h264;

const MAX_LOG: usize = 200;
/// Time for one connection attempt, not counting a question to the user.
pub const CONNECT_LIMIT: Duration = Duration::from_secs(45);
/// An unanswered certificate question counts as "no" after this.
const ASK_LIMIT: Duration = Duration::from_secs(120);
const MAX_RECONNECTS: u32 = 20;
/// When pictures keep failing for this long, simpler ones are asked for.
const FAILING_LIMIT: Duration = Duration::from_secs(3);
/// A session that ends this soon may not get on with the kind of picture.
const EARLY: Duration = Duration::from_secs(20);

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------- known PCs --

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// How a PC is written in the list: salted and hashed (like ssh's
/// HashKnownHosts), so the file doesn't give away which PCs you use.
pub fn hidden_name(salt: &str, endpoint: &str) -> String {
    hex(&Sha256::digest(format!("{salt}|{}", endpoint.to_lowercase())))
}

/// Is this "salt name fingerprint" line about that PC? Then its fingerprint.
fn line_for<'a>(line: &'a str, endpoint: &str) -> Option<&'a str> {
    let mut f = line.split(' ');
    let (salt, name, fp) = (f.next()?, f.next()?, f.next()?);
    (name == hidden_name(salt, endpoint)).then_some(fp)
}

/// The certificate the user chose to trust for this PC, if any.
pub fn known_fingerprint(file: &Path, endpoint: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().find_map(|l| line_for(l, endpoint)).map(String::from)
}

pub fn remember_fingerprint(file: &Path, endpoint: &str, fp: &str) -> Result<()> {
    use rand::RngCore;
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let salt = hex(&salt);
    let old = std::fs::read_to_string(file).unwrap_or_default();
    let mut text: String = old.lines().filter(|l| line_for(l, endpoint).is_none()).map(|l| format!("{l}\n")).collect();
    text.push_str(&format!("{salt} {} {fp}\n", hidden_name(&salt, endpoint)));
    let tmp = file.with_extension("tmp");
    crate::winsec::write_private(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, file)?;
    Ok(())
}

/// Forgets the certificate of a PC. False: none was remembered.
pub fn forget_fingerprint(file: &Path, endpoint: &str) -> Result<bool> {
    let old = std::fs::read_to_string(file).unwrap_or_default();
    let text: String = old.lines().filter(|l| line_for(l, endpoint).is_none()).map(|l| format!("{l}\n")).collect();
    if text.lines().count() == old.lines().count() {
        return Ok(false);
    }
    let tmp = file.with_extension("tmp");
    crate::winsec::write_private(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, file)?;
    Ok(true)
}

fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Answer {
    No,
    Once,
    Always,
}

/// The question shown while a connection waits for the user's decision.
pub struct CertAsk {
    pub endpoint: String,
    pub fingerprint: String,
    /// This PC was trusted before with another certificate.
    pub changed: bool,
    pub reply: mpsc::Sender<Answer>,
}

// --------------------------------------------------------------- shared --

/// Changed areas remembered between two looks at the screen.
const MAX_DAMAGE: usize = 16;

/// Left, top, right, bottom; the last two are just outside.
pub type Area = (usize, usize, usize, usize);

fn join(a: Area, b: Area) -> Area {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}
fn pixels(a: Area) -> usize {
    (a.2 - a.0) * (a.3 - a.1)
}

#[derive(Default)]
pub struct Screen {
    pub w: usize,
    pub h: usize,
    /// Red, green, blue, 255: row by row, as graphics cards take it.
    pub px: Vec<[u8; 4]>,
    /// What changed since the last look.
    damage: Vec<Area>,
    /// Pictures received so far.
    pub pictures: u64,
}

impl Screen {
    /// Takes over an area of the server's screen, which is `w` x `h`; `px` is 0x00RRGGBB.
    #[allow(clippy::too_many_arguments)]
    pub fn update(&mut self, w: usize, h: usize, x: usize, y: usize, rw: usize, rh: usize, px: &[u32]) {
        // The size is the server's: don't let it use up the memory.
        if rustremote::decode::check_size(w, h).is_err() || rw == 0 || rh == 0 || x + rw > w || y + rh > h || px.len() < rw * rh {
            return;
        }
        if (w, h) != (self.w, self.h) {
            (self.w, self.h) = (w, h);
            self.px.clear();
            self.px.resize(w * h, [0, 0, 0, 255]);
            self.damage = vec![(0, 0, w, h)];
        }
        for (row, line) in px.chunks_exact(rw).take(rh).enumerate() {
            let at = (y + row) * w + x;
            for (to, p) in self.px[at..at + rw].iter_mut().zip(line) {
                let [_, r, g, b] = p.to_be_bytes();
                *to = [r, g, b, 255];
            }
        }
        self.changed((x, y, x + rw, y + rh));
    }

    /// Notes a changed area. Areas are joined only where that adds little, so
    /// two small changes in opposite corners don't redraw the whole screen.
    fn changed(&mut self, mut new: Area) {
        let mut i = 0;
        while i < self.damage.len() {
            let old = self.damage[i];
            let both = join(old, new);
            if pixels(both) <= (pixels(old) + pixels(new)) / 4 * 5 {
                new = both;
                self.damage.swap_remove(i);
                i = 0;
            } else {
                i += 1;
            }
        }
        if self.damage.len() >= MAX_DAMAGE {
            let extra = |old: &Area| pixels(join(*old, new)) - pixels(*old);
            if let Some(nearest) = (0..self.damage.len()).min_by_key(|i| extra(&self.damage[*i])) {
                new = join(self.damage.swap_remove(nearest), new);
            }
        }
        self.damage.push(new);
    }

    /// The areas that changed since this was last called.
    pub fn take_damage(&mut self) -> Vec<Area> {
        std::mem::take(&mut self.damage)
    }

    fn apply(&mut self, ev: RdpOutputEvent) -> Option<RdpOutputEvent> {
        match ev {
            RdpOutputEvent::Image { buffer, width, height } => {
                let (w, h) = (width.get() as usize, height.get() as usize);
                self.update(w, h, 0, 0, w, h, &buffer);
            }
            RdpOutputEvent::DesktopUpdate(u) => {
                let (px, w, h, r) = u.into_parts();
                let (rw, rh) = (r.right.saturating_sub(r.left) as usize + 1, r.bottom.saturating_sub(r.top) as usize + 1);
                self.update(w.get() as usize, h.get() as usize, r.left as usize, r.top as usize, rw, rh, &px);
            }
            other => return Some(other),
        }
        None
    }
}

#[derive(Clone, Default)]
pub enum Pointer {
    #[default]
    Arrow,
    Hidden,
    Image(Arc<ironrdp::graphics::pointer::DecodedPointer>),
}

pub struct State {
    pub status: TabStatus,
    pub log: Vec<String>,
    pub ask: Option<CertAsk>,
    pub input: Option<RdpInputSender>,
    /// Wanted remote size (width, height, scale %): also used when reconnecting.
    pub size: (u16, u16, u32),
    pub pointer: Pointer,
    pub pointer_changed: bool,
    /// When the current connection attempt is given up.
    pub deadline: Instant,
    /// Certificate accepted for this tab only.
    pub trusted_once: Option<String>,
    pub refused: bool,
    /// Counts connections, so a login picked for one isn't typed into the next.
    pub link: u64,
    /// The PC takes characters as such, whatever keyboard it has.
    pub takes_text: bool,
}

pub struct Shared {
    pub st: Mutex<State>,
    pub screen: Mutex<Screen>,
    pub stop: AtomicBool,
    /// Called, from any thread, when there is something new to look at.
    pub wake: Box<dyn Fn() + Send + Sync>,
}

impl Shared {
    pub fn log(&self, line: impl Into<String>) {
        let mut st = lock(&self.st);
        st.log.push(line.into());
        let excess = st.log.len().saturating_sub(MAX_LOG);
        st.log.drain(..excess);
    }

    pub fn set(&self, s: TabStatus) {
        let mut st = lock(&self.st);
        if !matches!(st.status, TabStatus::Closed(_)) {
            st.status = s;
        }
        drop(st);
        (self.wake)();
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    /// Runs on the connection's thread during the TLS handshake, before any
    /// login data is sent. Only called if the normal certificate check failed.
    fn check_certificate(&self, known: &Path, der: &[u8], endpoint: &str) -> bool {
        let fp = fingerprint(der);
        let trusted = known_fingerprint(known, endpoint);
        if trusted.as_deref() == Some(fp.as_str()) || lock(&self.st).trusted_once.as_deref() == Some(fp.as_str()) {
            return true;
        }
        let changed = trusted.is_some();
        self.log(format!(
            "{endpoint}: {} certificate, SHA-256 {fp}",
            if changed { "CHANGED" } else { "unknown" }
        ));
        let (tx, rx) = mpsc::channel();
        let asked = Instant::now();
        lock(&self.st).ask = Some(CertAsk { endpoint: endpoint.to_string(), fingerprint: fp.clone(), changed, reply: tx });
        (self.wake)();
        let answer = loop {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(a) => break a,
                Err(RecvTimeoutError::Timeout) if !self.stopped() && asked.elapsed() < ASK_LIMIT => {}
                Err(_) => break Answer::No,
            }
        };
        let mut st = lock(&self.st);
        st.ask = None;
        st.deadline += asked.elapsed();
        match answer {
            Answer::No => st.refused = true,
            _ => st.trusted_once = Some(fp.clone()),
        }
        drop(st);
        let what = match answer {
            Answer::No => "refused",
            Answer::Once => "accepted once",
            Answer::Always => "trusted from now on",
        };
        self.log(format!("certificate {what}"));
        // The list of known PCs is in the data folder, where the log belongs.
        if let Some(dir) = known.parent() {
            audit::log_in(dir, "rdp.certificate", &format!("changed={changed} decision={}", what.replace(' ', "-")));
        }
        if answer == Answer::Always {
            if let Err(e) = remember_fingerprint(known, endpoint, &fp) {
                self.log(format!("could not remember the certificate: {e:#}"));
            }
        }
        answer != Answer::No
    }
}

/// Mstsc and the Windows tab never accept a bad certificate from an RD
/// Gateway, whatever the session says about the PC's own: neither do we.
/// `gateway` is the address as given to the connection.
pub fn is_gateway(gateway: Option<&str>, endpoint: &str) -> bool {
    gateway.is_some_and(|g| g.eq_ignore_ascii_case(endpoint))
}

// ----------------------------------------------------------- connection --

/// Everything needed to connect, also again after a dropped link. The password
/// is wiped when the session ends.
pub struct Params {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub domain: String,
    pub password: Zeroizing<String>,
    pub opts: RdpOptions,
    /// Also accept TLS without Network Level Authentication, which hands the
    /// password to the PC before the PC has proved anything.
    pub allow_no_nla: bool,
    pub known: PathBuf,
}

/// Wallpaper, full-window drag, menu animations, themes, cursor shadow off.
const SLOW_FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x20;
/// Smooth fonts and desktop composition.
const NICE_FLAGS: u32 = 0x80 | 0x100;

/// The kinds of picture to ask the PC for.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pictures {
    /// The graphics pipeline with H.264, as Windows' own client uses. The PC picks.
    Best,
    /// RemoteFX and plain bitmaps, if the above didn't work out.
    Simple,
}

/// Pictures the decoder couldn't show, one after another.
type Failures = Arc<AtomicU32>;

#[cfg(target_vendor = "apple")]
fn h264_decoder(failures: &Failures) -> Option<H264DecoderFactory> {
    let failures = failures.clone();
    Some(H264DecoderFactory::new(move || Some(Box::new(h264::AppleH264::new(failures.clone())))))
}
#[cfg(not(target_vendor = "apple"))]
fn h264_decoder(_: &Failures) -> Option<H264DecoderFactory> {
    None
}

fn build_config(p: &Params, sh: &Arc<Shared>, clipboard: bool, pictures: Pictures, failures: &Failures) -> Result<Config> {
    let o = &p.opts;
    let (w, h, scale) = lock(&sh.st).size;
    let (conn, flags, depth) = match o.network {
        RdpNetwork::Auto => (ConnectionType::Autodetect, NICE_FLAGS, 32),
        RdpNetwork::Lan => (ConnectionType::Lan, NICE_FLAGS, 32),
        RdpNetwork::Broadband => (ConnectionType::BroadbandHigh, NICE_FLAGS, 32),
        RdpNetwork::Cellular => (ConnectionType::BroadbandLow, SLOW_FLAGS, 32),
        RdpNetwork::VerySlow => (ConnectionType::Modem, SLOW_FLAGS, 16),
    };
    let mut b = ConfigBuilder::new()
        .with_destination(Destination::from_parts(p.host.clone(), p.port))
        .with_username(p.user.clone())
        .with_password(p.password.as_str())
        .with_client_build(0)
        .with_client_dir("C:\\Windows\\System32\\mstscax.dll")
        .with_client_name(rustremote::NAME)
        .with_platform(MajorPlatformType::MACINTOSH)
        .with_keyboard_layout(0x409) // see Keys: characters a US keyboard lacks are sent as text
        .with_desktop_width(w)
        .with_desktop_height(h)
        .with_desktop_scale_factor(scale)
        .with_device_scale_factor(match scale {
            0..140 => 100,
            140..180 => 140,
            _ => 180,
        })
        .with_color_depth(depth)
        .with_connection_type(conn)
        .with_performance_flags(PerformanceFlags::from_bits_truncate(flags))
        .with_compression(true)
        // With a decoder, the graphics pipeline is offered too.
        .with_h264_decoder(if pictures == Pictures::Best { h264_decoder(failures) } else { None })
        // Plain TLS is not offered: the server picks, and would get the
        // password as it is. With NLA it must first prove it knows it.
        .with_tls(p.allow_no_nla)
        .with_credssp(true)
        .with_autologon(true)
        .with_administrative_session(o.admin)
        .with_server_pointer(true)
        .with_pointer_software_rendering(false)
        .with_sound(o.sound)
        .with_audio_capture(false)
        .with_clipboard(if clipboard { ClipboardType::Enable } else { ClipboardType::Disable })
        .with_tcp_connect_attempt_timeout(Duration::from_secs(20))
        .with_connection_timeout(CONNECT_LIMIT + ASK_LIMIT)
        .with_input_keepalive_interval(Duration::from_secs(15));
    if !p.domain.is_empty() {
        b = b.with_domain(p.domain.clone());
    }
    let gw = o.gateway.trim();
    let gateway = (!gw.is_empty()).then(|| if gw.contains(':') { gw.to_string() } else { format!("{gw}:443") });
    b = match o.auth_level() {
        // The callback is only asked when a certificate fails the normal check.
        0 if gateway.is_some() => {
            let gateway = gateway.clone();
            b.with_certificate_validation(ironrdp_tls::CertificateValidation::Strict)
                .with_certificate_validation_callback(Arc::new(move |_, endpoint, _why| !is_gateway(gateway.as_deref(), endpoint)))
        }
        0 => b.with_certificate_validation(ironrdp_tls::CertificateValidation::DangerouslyAcceptInvalidCertificate),
        1 => b.with_certificate_validation(ironrdp_tls::CertificateValidation::Strict),
        _ => {
            let (sh, known, gateway) = (sh.clone(), p.known.clone(), gateway.clone());
            b.with_certificate_validation(ironrdp_tls::CertificateValidation::Strict).with_certificate_validation_callback(Arc::new(
                move |der, endpoint, _why| !is_gateway(gateway.as_deref(), endpoint) && sh.check_certificate(&known, der, endpoint),
            ))
        }
    };
    if let Some(endpoint) = gateway {
        let user = if p.domain.is_empty() { p.user.clone() } else { format!("{}\\{}", p.domain, p.user) };
        b = b
            .with_transport(TransportKind::Gateway { endpoint, prefer_direct: false })
            .with_gateway_username(user)
            .with_gateway_password(p.password.as_str());
    }
    b.build().map_err(|e| anyhow!("{e}"))
}

const BAD_PICTURES: &str = "the pictures from the PC could not be shown";

/// How a connection ended.
#[derive(Debug)]
enum End {
    /// Closed on purpose: by us (None) or by the server.
    Closed(Option<String>),
    /// An established session broke off.
    Lost(String),
    /// Could not connect. `again`: worth another try if a session is being resumed.
    Failed { why: String, again: bool },
}

fn causes(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut next = e.source();
    while let Some(s) = next {
        let t = s.to_string();
        if !out.contains(&t) {
            out.push_str(": ");
            out.push_str(&t);
        }
        next = s.source();
    }
    out
}

const LOGIN_TIP: &str = "Click \"Reconnect\" to type the login again. For a local account on that PC use .\\user or PCNAME\\user; for a Microsoft account use the full email.";

/// The server would not, or could not, do Network Level Authentication.
fn wants_no_nla(e: &ConnectorError) -> bool {
    use ironrdp::pdu::nego::FailureCode;
    match e.kind() {
        ConnectorErrorKind::Negotiation(f) => {
            matches!(f.code(), FailureCode::SSL_REQUIRED_BY_SERVER | FailureCode::SSL_NOT_ALLOWED_BY_SERVER)
        }
        // It chose something that wasn't offered.
        ConnectorErrorKind::Reason(r) => r.contains("but server selected"),
        _ => false,
    }
}

const NO_NLA: &str = "The PC didn't offer Network Level Authentication (NLA), so the password was not sent. Turn on NLA in the PC's Remote Desktop settings.";

fn explain_failure(e: &ConnectorError, refused: bool, strict: bool, allow_no_nla: bool) -> End {
    let text = causes(e);
    if refused {
        return End::Failed { why: "The PC's certificate was not accepted.".into(), again: false };
    }
    if !allow_no_nla && wants_no_nla(e) {
        return End::Failed { why: format!("{NO_NLA} ({text})"), again: false };
    }
    let low = text.to_lowercase();
    if low.contains("certificate") || low.contains("unknownissuer") {
        let tip = if strict { " This session only accepts valid certificates (see its settings)." } else { "" };
        return End::Failed { why: format!("The PC's certificate can't be verified.{tip} ({text})"), again: false };
    }
    match e.kind() {
        ConnectorErrorKind::Credssp(_) | ConnectorErrorKind::AccessDenied => {
            End::Failed { why: format!("The PC did not accept the login. {LOGIN_TIP} ({text})"), again: false }
        }
        ConnectorErrorKind::Negotiation(_) | ConnectorErrorKind::EntraAuth(_) | ConnectorErrorKind::Rdstls(_) => {
            End::Failed { why: format!("The PC refused this kind of connection. ({text})"), again: false }
        }
        _ => End::Failed { why: format!("Could not connect: {text}"), again: true },
    }
}

/// Lets the operating system notice a dead link within about 20 seconds
/// instead of minutes: applies to this program's connections to `port`.
fn tune_sockets(port: u16) {
    #[cfg(unix)]
    for fd in 3..1024 {
        // SAFETY: only socket calls on numbers that may or may not be open
        // descriptors (errors are ignored); buffers are valid for their stated size.
        unsafe {
            let mut sa: libc::sockaddr_storage = std::mem::zeroed();
            let mut n = std::mem::size_of_val(&sa) as libc::socklen_t;
            if libc::getpeername(fd, (&mut sa as *mut libc::sockaddr_storage).cast(), &mut n) != 0 {
                continue;
            }
            let peer = match sa.ss_family as libc::c_int {
                libc::AF_INET => (*(&sa as *const libc::sockaddr_storage).cast::<libc::sockaddr_in>()).sin_port,
                libc::AF_INET6 => (*(&sa as *const libc::sockaddr_storage).cast::<libc::sockaddr_in6>()).sin6_port,
                _ => continue,
            };
            if u16::from_be(peer) != port {
                continue;
            }
            let set = |level: libc::c_int, name: libc::c_int, v: libc::c_int| {
                libc::setsockopt(fd, level, name, (&v as *const libc::c_int).cast(), 4);
            };
            set(libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
            #[cfg(target_os = "macos")]
            set(libc::IPPROTO_TCP, libc::TCP_KEEPALIVE, 10);
            #[cfg(not(target_os = "macos"))]
            set(libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, 10);
            set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, 2);
            set(libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 5);
            #[cfg(target_os = "macos")]
            set(libc::IPPROTO_TCP, 0x80, 20); // TCP_RXT_CONNDROPTIME: unacknowledged data
        }
    }
    #[cfg(not(unix))]
    let _ = port;
}

/// The next event, if it is there already.
fn waiting(rx: &mut OutputEventReceiver) -> Option<RdpOutputEvent> {
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match std::pin::pin!(rx.recv()).poll(&mut cx) {
        std::task::Poll::Ready(ev) => ev,
        std::task::Poll::Pending => None,
    }
}

async fn one_connection(client: RdpClient, rx: &mut OutputEventReceiver, sh: &Shared, p: &Params, failures: &Failures) -> End {
    let mut run = Box::pin(client.run());
    let mut running = true;
    let mut connected = false;
    let mut end = None;
    let mut failing: Option<Instant> = None;
    loop {
        if failures.load(Ordering::Relaxed) == 0 {
            failing = None;
        } else if failing.get_or_insert_with(Instant::now).elapsed() > FAILING_LIMIT {
            return End::Lost(BAD_PICTURES.into());
        }
        let ev = tokio::select! {
            biased;
            ev = rx.recv() => match ev {
                Some(ev) => ev,
                None => break,
            },
            _ = &mut run, if running => {
                running = false;
                continue;
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {
                if sh.stopped() {
                    return End::Closed(None);
                }
                if !connected && Instant::now() > lock(&sh.st).deadline {
                    return End::Failed { why: "Could not connect: the PC did not answer in time.".into(), again: true };
                }
                if !running && end.is_some() {
                    break;
                }
                continue;
            }
        };
        // One picture often comes in pieces: take them together, so it is never
        // seen half drawn and the window isn't woken for every piece.
        let mut next = Some(ev);
        if matches!(next, Some(RdpOutputEvent::Image { .. } | RdpOutputEvent::DesktopUpdate(_))) {
            let mut screen = lock(&sh.screen);
            while let Some(ev) = next.take() {
                next = screen.apply(ev);
                if next.is_some() {
                    break;
                }
                next = waiting(rx);
            }
            screen.pictures += 1;
            drop(screen);
            (sh.wake)();
        }
        let Some(ev) = next else { continue };
        match ev {
            RdpOutputEvent::Connected => {
                connected = true;
                let gw = p.opts.gateway.trim();
                tune_sockets(if gw.is_empty() { p.port } else { gw.rsplit_once(':').and_then(|(_, n)| n.parse().ok()).unwrap_or(443) });
                sh.log("connected");
                sh.set(TabStatus::Connected);
            }
            RdpOutputEvent::ServerInputFlags(f) => lock(&sh.st).takes_text = f.contains(InputFlags::UNICODE),
            RdpOutputEvent::LoginComplete => sh.log("logged in"),
            RdpOutputEvent::PointerDefault => set_pointer(sh, Pointer::Arrow),
            RdpOutputEvent::PointerHidden => set_pointer(sh, Pointer::Hidden),
            RdpOutputEvent::PointerBitmap(b) => set_pointer(sh, Pointer::Image(b)),
            RdpOutputEvent::AutoReconnecting { response, .. } => {
                let _ = response.send(AutoReconnectDecision::Stop); // we reconnect ourselves
            }
            RdpOutputEvent::DisplayResizeFallback(_) => sh.log("the PC can't change the size of a running session; reconnecting"),
            RdpOutputEvent::ServerRedirected { target } => sh.log(format!("sent on to {target}")),
            RdpOutputEvent::LogonError(e) => sh.log(format!("login message from the PC: {e:?}")),
            RdpOutputEvent::ConnectionFailure(e) => {
                let refused = std::mem::take(&mut lock(&sh.st).refused);
                end = Some(explain_failure(&e, refused, p.opts.strict_cert, p.allow_no_nla));
            }
            RdpOutputEvent::Terminated(r) => {
                end = Some(match r {
                    Ok(GracefulDisconnectReason::UserInitiated) | Ok(GracefulDisconnectReason::ServerInitiated) => End::Closed(None),
                    Ok(GracefulDisconnectReason::Other(why)) => End::Closed(Some(why)),
                    Err(e) => End::Lost(causes(&e)),
                });
            }
            _ => {}
        }
    }
    end.unwrap_or_else(|| End::Lost("the connection ended".into()))
}

fn set_pointer(sh: &Shared, p: Pointer) {
    let mut st = lock(&sh.st);
    st.pointer = p;
    st.pointer_changed = true;
    drop(st);
    (sh.wake)();
}

pub type ClipFactory = Arc<Mutex<Box<dyn ironrdp::cliprdr::backend::CliprdrBackendFactory + Send>>>;

/// Hands the same clipboard to every connection of a tab.
struct SharedClip(ClipFactory);
impl ironrdp::cliprdr::backend::CliprdrBackendFactory for SharedClip {
    fn build_cliprdr_backend(&self) -> Box<dyn ironrdp::cliprdr::backend::CliprdrBackend> {
        lock(&self.0).build_cliprdr_backend()
    }
}

pub fn run_session(p: Params, sh: Arc<Shared>, clip: Option<ClipFactory>) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return sh.set(TabStatus::Closed(Some(format!("Could not start: {e}")))),
    };
    let mut had_session = false;
    let mut attempt = 0u32;
    let mut pictures = Pictures::Best;
    let mut early_ends = 0;
    let reason = loop {
        if sh.stopped() {
            break None;
        }
        let failures = Failures::default();
        let cfg = match build_config(&p, &sh, clip.is_some(), pictures, &failures) {
            Ok(c) => c,
            Err(e) => break Some(format!("{e:#}")),
        };
        let (tx, mut rx) = output_channel(256);
        let mut client = RdpClient::new(cfg, tx).with_desktop_updates();
        if let Some(c) = &clip {
            client = client.with_cliprdr_backend_factory(Box::new(SharedClip(c.clone())));
        }
        {
            let mut st = lock(&sh.st);
            st.input = Some(client.input_sender());
            st.deadline = Instant::now() + CONNECT_LIMIT;
            st.refused = false;
            st.link += 1;
            st.takes_text = false;
        }
        let began = Instant::now();
        let end = rt.block_on(one_connection(client, &mut rx, &sh, &p, &failures));
        let was_up = lock(&sh.st).status == TabStatus::Connected;
        lock(&sh.st).input = None;
        had_session |= was_up;
        if was_up && began.elapsed() > Duration::from_secs(30) {
            attempt = 0;
        }
        let why = match end {
            End::Closed(why) => break why,
            End::Failed { why, again } if !had_session || !again => break Some(why),
            End::Lost(why) | End::Failed { why, .. } => why,
        };
        attempt += 1;
        sh.log(format!("connection lost: {why}"));
        early_ends = if was_up && began.elapsed() < EARLY { early_ends + 1 } else { 0 };
        if pictures == Pictures::Best && (why == BAD_PICTURES || early_ends >= 2) {
            pictures = Pictures::Simple;
            sh.log("asking for simpler pictures from now on");
        }
        // Bad pictures: we hung up ourselves, so that isn't a drop.
        if (!p.opts.auto_reconnect && why != BAD_PICTURES) || attempt > MAX_RECONNECTS {
            break Some(format!("The connection was lost: {why}"));
        }
        sh.set(TabStatus::Reconnecting(format!("attempt {attempt} of {MAX_RECONNECTS}")));
        let until = Instant::now() + Duration::from_secs([1, 2, 3, 5][(attempt as usize - 1).min(3)]);
        while Instant::now() < until && !sh.stopped() {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    match &reason {
        Some(r) => sh.log(format!("disconnected: {r}")),
        None => sh.log("disconnected"),
    }
    sh.set(TabStatus::Closed(reason));
    rt.shutdown_background();
}

