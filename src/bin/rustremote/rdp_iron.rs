//! RDP in a tab for macOS (and other systems without Microsoft's control),
//! using IronRDP. Same interface as the Windows version in rdp_embed.rs.
//!
//! A background thread owns the connection and keeps a copy of the remote
//! screen; the tab draws it and sends input.

use crate::audit;
use crate::launch::{split_user, ResolvedCreds};
use crate::store::{RdpNetwork, RdpOptions, Session};
use crate::tabs::{TabHost, TabSession, TabStatus, Wake};
use crate::vnc_tab::{fit_rect, map_pointer, rect_image, shrunk_image, texture_step};
use anyhow::{anyhow, Result};
use eframe::egui::{
    self, Align2, Color32, ColorImage, Context, CursorIcon, Event, EventFilter, FontId, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2,
    Rect, RichText, Sense, TextureHandle, TextureOptions, Vec2,
};
use ironrdp::client::config::{ClipboardType, Config, ConfigBuilder, Destination, TransportKind};
use ironrdp::client::output_channel::{output_channel, OutputEventReceiver};
use ironrdp::client::rdp::{AutoReconnectDecision, RdpClient, RdpInputEvent, RdpInputSender, RdpOutputEvent};
use ironrdp::connector::{ConnectorError, ConnectorErrorKind};
use ironrdp::input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp::pdu::gcc::ConnectionType;
use ironrdp::pdu::input::fast_path::FastPathInputEvent;
use ironrdp::pdu::rdp::capability_sets::MajorPlatformType;
use ironrdp::pdu::rdp::client_info::PerformanceFlags;
use ironrdp::session::GracefulDisconnectReason;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const MAX_LOG: usize = 200;
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(400);
/// Time for one connection attempt, not counting a question to the user.
const CONNECT_LIMIT: Duration = Duration::from_secs(45);
/// An unanswered certificate question counts as "no" after this.
const ASK_LIMIT: Duration = Duration::from_secs(120);
const MAX_RECONNECTS: u32 = 20;
/// Largest pointer picture drawn; Remote Desktop's own limit is 384 x 384.
const MAX_POINTER: usize = 512;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------- known PCs --

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// How a PC is written in the list: salted and hashed (like ssh's
/// HashKnownHosts), so the file doesn't give away which PCs you use.
fn hidden_name(salt: &str, endpoint: &str) -> String {
    hex(&Sha256::digest(format!("{salt}|{}", endpoint.to_lowercase())))
}

/// Is this "salt name fingerprint" line about that PC? Then its fingerprint.
fn line_for<'a>(line: &'a str, endpoint: &str) -> Option<&'a str> {
    let mut f = line.split(' ');
    let (salt, name, fp) = (f.next()?, f.next()?, f.next()?);
    (name == hidden_name(salt, endpoint)).then_some(fp)
}

/// The certificate the user chose to trust for this PC, if any.
fn known_fingerprint(file: &Path, endpoint: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().find_map(|l| line_for(l, endpoint)).map(String::from)
}

fn remember_fingerprint(file: &Path, endpoint: &str, fp: &str) -> Result<()> {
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

fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Answer {
    No,
    Once,
    Always,
}

/// The question shown while a connection waits for the user's decision.
struct CertAsk {
    endpoint: String,
    fingerprint: String,
    /// This PC was trusted before with another certificate.
    changed: bool,
    reply: mpsc::Sender<Answer>,
}

// --------------------------------------------------------------- shared --

#[derive(Default)]
struct Screen {
    w: usize,
    h: usize,
    /// 0x00RRGGBB, row by row.
    px: Vec<u32>,
    /// Changed area (x1, y1, x2, y2), end exclusive.
    damage: Option<(usize, usize, usize, usize)>,
}

impl Screen {
    #[allow(clippy::too_many_arguments)]
    fn update(&mut self, w: usize, h: usize, x: usize, y: usize, rw: usize, rh: usize, px: &[u32]) {
        // The size is the server's: don't let it use up the memory.
        if rustremote::decode::check_size(w, h).is_err() || rw == 0 || rh == 0 || x + rw > w || y + rh > h || px.len() < rw * rh {
            return;
        }
        if (w, h) != (self.w, self.h) {
            (self.w, self.h) = (w, h);
            self.px.clear();
            self.px.resize(w * h, 0);
            self.damage = Some((0, 0, w, h));
        }
        for (row, line) in px.chunks_exact(rw).take(rh).enumerate() {
            let at = (y + row) * w + x;
            self.px[at..at + rw].copy_from_slice(line);
        }
        let new = (x, y, x + rw, y + rh);
        self.damage = Some(self.damage.map_or(new, |d| (d.0.min(new.0), d.1.min(new.1), d.2.max(new.2), d.3.max(new.3))));
    }
}

#[derive(Clone, Default)]
enum Pointer {
    #[default]
    Arrow,
    Hidden,
    Image(Arc<ironrdp::graphics::pointer::DecodedPointer>),
}

struct State {
    status: TabStatus,
    log: Vec<String>,
    ask: Option<CertAsk>,
    input: Option<RdpInputSender>,
    /// Wanted remote size (width, height, scale %): also used when reconnecting.
    size: (u16, u16, u32),
    pointer: Pointer,
    pointer_changed: bool,
    /// When the current connection attempt is given up.
    deadline: Instant,
    /// Certificate accepted for this tab only.
    trusted_once: Option<String>,
    refused: bool,
}

struct Shared {
    st: Mutex<State>,
    screen: Mutex<Screen>,
    stop: AtomicBool,
    ctx: Wake,
}

impl Shared {
    fn log(&self, line: impl Into<String>) {
        let mut st = lock(&self.st);
        st.log.push(line.into());
        let excess = st.log.len().saturating_sub(MAX_LOG);
        st.log.drain(..excess);
    }

    fn set(&self, s: TabStatus) {
        let mut st = lock(&self.st);
        if !matches!(st.status, TabStatus::Closed(_)) {
            st.status = s;
        }
        drop(st);
        self.ctx.request_repaint();
    }

    fn stopped(&self) -> bool {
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
        self.ctx.request_repaint();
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
fn is_gateway(gateway: Option<&str>, endpoint: &str) -> bool {
    gateway.is_some_and(|g| g.eq_ignore_ascii_case(endpoint))
}

// ----------------------------------------------------------- connection --

/// Everything needed to connect, also again after a dropped link. The password
/// is wiped when the session ends.
struct Params {
    host: String,
    port: u16,
    user: String,
    domain: String,
    password: Zeroizing<String>,
    opts: RdpOptions,
    /// Also accept TLS without Network Level Authentication, which hands the
    /// password to the PC before the PC has proved anything.
    allow_no_nla: bool,
    known: PathBuf,
}

/// Wallpaper, full-window drag, menu animations, themes, cursor shadow off.
const SLOW_FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x20;
/// Smooth fonts and desktop composition.
const NICE_FLAGS: u32 = 0x80 | 0x100;

fn build_config(p: &Params, sh: &Arc<Shared>, clipboard: bool) -> Result<Config> {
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
        .with_client_name("RustRemote")
        .with_platform(MajorPlatformType::MACINTOSH)
        .with_keyboard_layout(0x409) // see Keys: characters a US keyboard lacks are sent as text
        .with_desktop_width(w)
        .with_desktop_height(h)
        .with_desktop_scale_factor(scale)
        .with_color_depth(depth)
        .with_connection_type(conn)
        .with_performance_flags(PerformanceFlags::from_bits_truncate(flags))
        .with_compression(true)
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

const LOGIN_TIP: &str = "Right-click the tab > \"Reconnect as…\" to retype the login. For a local account on that PC use .\\user or PCNAME\\user; for a Microsoft account use the full email.";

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

const NO_NLA: &str = "This PC didn't offer Network Level Authentication (NLA), so the password was not sent. Turn on NLA in the PC's Remote Desktop settings.";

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

async fn one_connection(client: RdpClient, rx: &mut OutputEventReceiver, sh: &Shared, p: &Params) -> End {
    let mut run = Box::pin(client.run());
    let mut running = true;
    let mut connected = false;
    let mut end = None;
    loop {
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
        match ev {
            RdpOutputEvent::Connected => {
                connected = true;
                let gw = p.opts.gateway.trim();
                tune_sockets(if gw.is_empty() { p.port } else { gw.rsplit_once(':').and_then(|(_, n)| n.parse().ok()).unwrap_or(443) });
                sh.log("connected");
                sh.set(TabStatus::Connected);
            }
            RdpOutputEvent::LoginComplete => sh.log("logged in"),
            RdpOutputEvent::Image { buffer, width, height } => {
                let (w, h) = (width.get() as usize, height.get() as usize);
                lock(&sh.screen).update(w, h, 0, 0, w, h, &buffer);
                sh.ctx.request_repaint();
            }
            RdpOutputEvent::DesktopUpdate(u) => {
                let (px, w, h, r) = u.into_parts();
                let (rw, rh) = (r.right.saturating_sub(r.left) as usize + 1, r.bottom.saturating_sub(r.top) as usize + 1);
                lock(&sh.screen).update(w.get() as usize, h.get() as usize, r.left as usize, r.top as usize, rw, rh, &px);
                sh.ctx.request_repaint();
            }
            RdpOutputEvent::PointerDefault => set_pointer(sh, Pointer::Arrow),
            RdpOutputEvent::PointerHidden => set_pointer(sh, Pointer::Hidden),
            RdpOutputEvent::PointerBitmap(b) => set_pointer(sh, Pointer::Image(b)),
            RdpOutputEvent::AutoReconnecting { response, .. } => {
                let _ = response.send(AutoReconnectDecision::Stop); // we reconnect ourselves
            }
            RdpOutputEvent::DisplayResizeFallback(_) => sh.log("this PC can't change the size of a running session; reconnecting"),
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
    sh.ctx.request_repaint();
}

type ClipFactory = Arc<Mutex<Box<dyn ironrdp::cliprdr::backend::CliprdrBackendFactory + Send>>>;

/// Hands the same clipboard to every connection of a tab.
struct SharedClip(ClipFactory);
impl ironrdp::cliprdr::backend::CliprdrBackendFactory for SharedClip {
    fn build_cliprdr_backend(&self) -> Box<dyn ironrdp::cliprdr::backend::CliprdrBackend> {
        lock(&self.0).build_cliprdr_backend()
    }
}

fn run_session(p: Params, sh: Arc<Shared>, clip: Option<ClipFactory>) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return sh.set(TabStatus::Closed(Some(format!("Could not start: {e}")))),
    };
    let mut had_session = false;
    let mut attempt = 0u32;
    let reason = loop {
        if sh.stopped() {
            break None;
        }
        let cfg = match build_config(&p, &sh, clip.is_some()) {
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
        }
        let began = Instant::now();
        let end = rt.block_on(one_connection(client, &mut rx, &sh, &p));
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
        if !p.opts.auto_reconnect || attempt > MAX_RECONNECTS {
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

// ------------------------------------------------------------- keyboard --

/// Keys that don't type text: PC scan code (and whether it has the E0 prefix).
fn special(k: Key) -> Option<(bool, u8)> {
    use Key::*;
    Some(match k {
        Escape => (false, 0x01),
        Backspace => (false, 0x0e),
        Tab => (false, 0x0f),
        Enter => (false, 0x1c),
        Insert => (true, 0x52),
        Delete => (true, 0x53),
        Home => (true, 0x47),
        End => (true, 0x4f),
        PageUp => (true, 0x49),
        PageDown => (true, 0x51),
        ArrowUp => (true, 0x48),
        ArrowDown => (true, 0x50),
        ArrowLeft => (true, 0x4b),
        ArrowRight => (true, 0x4d),
        F1 => (false, 0x3b), F2 => (false, 0x3c), F3 => (false, 0x3d), F4 => (false, 0x3e), F5 => (false, 0x3f),
        F6 => (false, 0x40), F7 => (false, 0x41), F8 => (false, 0x42), F9 => (false, 0x43), F10 => (false, 0x44),
        F11 => (false, 0x57), F12 => (false, 0x58), F13 => (false, 0x64), F14 => (false, 0x65), F15 => (false, 0x66),
        _ => return None,
    })
}

/// Scan code of a typing key on a US keyboard, and what it types without and with Shift.
fn us_key(k: Key) -> Option<(u8, char, char)> {
    use Key::*;
    Some(match k {
        Num1 => (0x02, '1', '!'), Num2 => (0x03, '2', '@'), Num3 => (0x04, '3', '#'), Num4 => (0x05, '4', '$'),
        Num5 => (0x06, '5', '%'), Num6 => (0x07, '6', '^'), Num7 => (0x08, '7', '&'), Num8 => (0x09, '8', '*'),
        Num9 => (0x0a, '9', '('), Num0 => (0x0b, '0', ')'), Minus => (0x0c, '-', '_'), Equals => (0x0d, '=', '+'),
        Q => (0x10, 'q', 'Q'), W => (0x11, 'w', 'W'), E => (0x12, 'e', 'E'), R => (0x13, 'r', 'R'), T => (0x14, 't', 'T'),
        Y => (0x15, 'y', 'Y'), U => (0x16, 'u', 'U'), I => (0x17, 'i', 'I'), O => (0x18, 'o', 'O'), P => (0x19, 'p', 'P'),
        OpenBracket => (0x1a, '[', '{'), CloseBracket => (0x1b, ']', '}'),
        A => (0x1e, 'a', 'A'), S => (0x1f, 's', 'S'), D => (0x20, 'd', 'D'), F => (0x21, 'f', 'F'), G => (0x22, 'g', 'G'),
        H => (0x23, 'h', 'H'), J => (0x24, 'j', 'J'), K => (0x25, 'k', 'K'), L => (0x26, 'l', 'L'),
        Semicolon => (0x27, ';', ':'), Quote => (0x28, '\'', '"'), Backtick => (0x29, '`', '~'), Backslash => (0x2b, '\\', '|'),
        Z => (0x2c, 'z', 'Z'), X => (0x2d, 'x', 'X'), C => (0x2e, 'c', 'C'), V => (0x2f, 'v', 'V'), B => (0x30, 'b', 'B'),
        N => (0x31, 'n', 'N'), M => (0x32, 'm', 'M'), Comma => (0x33, ',', '<'), Period => (0x34, '.', '>'), Slash => (0x35, '/', '?'),
        Space => (0x39, ' ', ' '),
        _ => return None,
    })
}

const SHIFT: (bool, u8) = (false, 0x2a);
const CTRL: (bool, u8) = (false, 0x1d);
const ALT: (bool, u8) = (false, 0x38);
const WIN: (bool, u8) = (true, 0x5b);

/// Turns local key events into RDP input. Keys that mean the same on a US
/// keyboard go as key presses (so they work everywhere, including games and
/// login screens); any other character is sent as text, so every keyboard
/// layout types what it says. Cmd acts as Ctrl (Cmd+C copies, as on a Mac).
struct Keys {
    db: Database,
    held: HashMap<Key, (bool, u8)>,
    mods: Vec<(bool, u8)>,
    out: Vec<FastPathInputEvent>,
}

impl Keys {
    fn new() -> Self {
        Self { db: Database::new(), held: HashMap::new(), mods: Vec::new(), out: Vec::new() }
    }

    fn op(&mut self, op: Operation) {
        self.out.extend(self.db.apply([op]));
    }
    fn set(&mut self, (ext, code): (bool, u8), down: bool) {
        let sc = Scancode::from_u8(ext, code);
        self.op(if down { Operation::KeyPressed(sc) } else { Operation::KeyReleased(sc) });
    }
    fn unicode(&mut self, s: &str) {
        for c in s.chars() {
            self.op(Operation::UnicodeKeyPressed(c));
            self.op(Operation::UnicodeKeyReleased(c));
        }
    }

    /// Presses the keys together, e.g. Ctrl+Alt+Del.
    fn combo(&mut self, keys: &[(bool, u8)]) {
        self.release_keys();
        for k in keys {
            self.set(*k, true);
        }
        for k in keys.iter().rev() {
            self.set(*k, false);
        }
    }

    fn sync_mods(&mut self, m: Modifiers) {
        let want: Vec<_> =
            [(m.ctrl || m.mac_cmd, CTRL), (m.shift, SHIFT), (m.alt, ALT)].into_iter().filter(|(on, _)| *on).map(|(_, k)| k).collect();
        for k in std::mem::take(&mut self.mods) {
            if want.contains(&k) {
                self.mods.push(k);
            } else {
                self.set(k, false);
            }
        }
        for k in want {
            if !self.mods.contains(&k) {
                self.set(k, true);
                self.mods.push(k);
            }
        }
    }

    fn release_keys(&mut self) {
        for (_, k) in std::mem::take(&mut self.held) {
            self.set(k, false);
        }
        self.sync_mods(Modifiers::NONE);
    }

    /// Releases every key and mouse button.
    fn release_all(&mut self) {
        self.held.clear();
        self.mods.clear();
        self.out.extend(self.db.release_all());
    }

    /// Forgets everything: a new connection starts with nothing held.
    fn reset(&mut self) {
        *self = Self::new();
    }

    fn events(&mut self, events: &[Event], now: Modifiers) {
        let mut i = 0;
        while i < events.len() {
            let ev = &events[i];
            i += 1;
            match ev {
                Event::Key { key, physical_key, pressed: false, modifiers, .. } => {
                    if let Some(k) = self.held.remove(&physical_key.unwrap_or(*key)) {
                        self.set(k, false);
                    }
                    self.sync_mods(*modifiers);
                }
                Event::Key { key, physical_key, pressed: true, modifiers: m, .. } => {
                    // The text this key typed, if any, follows right away.
                    let text = match events.get(i) {
                        Some(Event::Text(t)) => {
                            i += 1;
                            Some(t.as_str())
                        }
                        _ => None,
                    };
                    self.sync_mods(*m);
                    self.press(*key, physical_key.unwrap_or(*key), *m, text);
                }
                Event::Text(t) => {
                    self.sync_mods(now);
                    self.typed(t);
                }
                Event::Copy => self.shortcut(0x2e, now),
                Event::Cut => self.shortcut(0x2d, now),
                Event::Paste(_) => self.shortcut(0x2f, now),
                _ => {}
            }
        }
        self.sync_mods(now);
    }

    fn shortcut(&mut self, code: u8, now: Modifiers) {
        self.sync_mods(Modifiers { ctrl: true, ..now });
        self.set((false, code), true);
        self.set((false, code), false);
    }

    /// Text that isn't a US key: Alt must not turn it into a menu shortcut.
    fn typed(&mut self, t: &str) {
        let alt = self.mods.contains(&ALT);
        if alt {
            self.set(ALT, false);
        }
        self.unicode(t);
        if alt {
            self.set(ALT, true);
        }
    }

    fn press(&mut self, key: Key, phys: Key, m: Modifiers, text: Option<&str>) {
        if let Some(k) = special(key).or_else(|| special(phys)) {
            self.held.insert(phys, k);
            return self.set(k, true);
        }
        let us = us_key(key).or_else(|| us_key(phys));
        let one = text.and_then(|t| {
            let mut c = t.chars();
            c.next().filter(|_| c.next().is_none())
        });
        let same = matches!((us, one), (Some((_, lo, up)), Some(c)) if c == if m.shift { up } else { lo });
        // Option+L is "@" on a German Mac: that is typing. Otherwise Option is Alt.
        let option_typing = m.alt && !same && one.is_some_and(|c| c.is_ascii_punctuation());
        match (us, text) {
            (Some((code, ..)), _) if m.ctrl || m.mac_cmd || same || (m.alt && !option_typing) => {
                self.set((false, code), true);
                if m.mac_cmd {
                    self.set((false, code), false); // macOS may not report the release
                } else {
                    self.held.insert(phys, (false, code));
                }
            }
            (_, Some(t)) => self.typed(t),
            _ => {}
        }
    }
}

// ------------------------------------------------------------------ tab --

struct CursorTex {
    tex: TextureHandle,
    size: Vec2,
    hot: Vec2,
}

#[cfg(target_os = "macos")]
mod clip {
    use super::*;
    use ironrdp::cliprdr::backend::{ClipboardMessage, ClipboardMessageProxy};
    use ironrdp_cliprdr_native::MacClipboard;

    struct Proxy(Arc<Shared>);
    impl std::fmt::Debug for Proxy {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("Proxy")
        }
    }
    impl ClipboardMessageProxy for Proxy {
        fn send_clipboard_message(&self, message: ClipboardMessage) {
            if let Some(i) = &lock(&self.0.st).input {
                let _ = i.send_clipboard(message);
            }
        }
    }

    /// The Mac's clipboard. Lives on the main thread.
    pub struct Clip(MacClipboard);
    impl Clip {
        pub fn new(sh: &Arc<Shared>) -> Option<(Self, ClipFactory)> {
            // SAFETY: no arguments, no side effects.
            if unsafe { libc::pthread_main_np() } == 0 {
                return None;
            }
            match MacClipboard::new(Proxy(sh.clone())) {
                Ok(c) => {
                    let f = Arc::new(Mutex::new(c.backend_factory()));
                    Some((Self(c), f))
                }
                Err(e) => {
                    sh.log(format!("clipboard sharing is not available: {e}"));
                    None
                }
            }
        }
        pub fn poll(&mut self, ctx: &Context) {
            self.0.poll();
            ctx.request_repaint_after(Duration::from_millis(if self.0.needs_poll() { 20 } else { 300 }));
        }
    }
}
#[cfg(not(target_os = "macos"))]
mod clip {
    use super::*;
    pub struct Clip;
    impl Clip {
        pub fn new(_: &Arc<Shared>) -> Option<(Self, ClipFactory)> {
            None
        }
        pub fn poll(&mut self, _: &Context) {}
    }
}

pub struct RdpTab {
    name: String,
    /// Taken when the connection starts, at the first drawing.
    params: Option<Params>,
    dynamic: bool,
    fixed: Option<(u16, u16)>,
    slow: bool,
    sh: Option<Arc<Shared>>,
    clip: Option<clip::Clip>,
    /// Set if the tab was closed before it ever connected.
    early_close: bool,

    tex: Option<(TextureHandle, [usize; 2])>,
    cursor: Option<CursorTex>,
    hide_cursor: bool,
    keys: Keys,
    unsent: Vec<FastPathInputEvent>,
    was_connected: bool,
    pending_size: Option<((u16, u16, u32), Instant)>,
    wheel: Vec2,
    last_move: Instant,
    was_focused: bool,
    focus_requested: bool,
}

/// Remote size for an area of the window; `ppp` is physical pixels per point.
fn remote_size(points: Vec2, ppp: f32, slow: bool) -> (u16, u16, u32) {
    // Four times the pixels on a Retina screen is too much for a slow link.
    let ppp = if slow { 1.0 } else { ppp };
    let px = |v: f32| ((v * ppp).round() as i32).clamp(200, 8192) as u16 & !1;
    const VALID: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
    let want = (ppp * 100.0).round() as i64;
    let scale = VALID.into_iter().min_by_key(|v| (*v as i64 - want).abs()).unwrap_or(100);
    (px(points.x), px(points.y), scale)
}

impl RdpTab {
    pub fn new(s: &Session, c: &ResolvedCreds) -> Result<Self> {
        let (user, domain) = split_user(&c.username, &c.domain);
        // ".\user" means an account of that PC itself: no domain.
        let user = user.strip_prefix(".\\").map(String::from).unwrap_or(user);
        let o = s.rdp.clone();
        let fixed = (!o.dynamic_resolution && o.width >= 200 && o.height >= 200)
            .then(|| (o.width.min(8192) as u16 & !1, o.height.min(8192) as u16));
        Ok(Self {
            name: s.host.clone(),
            dynamic: o.dynamic_resolution,
            fixed,
            slow: matches!(o.network, RdpNetwork::Cellular | RdpNetwork::VerySlow),
            params: Some(Params {
                host: s.host.clone(),
                port: s.port,
                user,
                domain,
                password: Zeroizing::new(c.password.clone()),
                allow_no_nla: o.allow_no_nla,
                opts: o,
                known: crate::store::data_dir().join("rdp-known-pcs.txt"),
            }),
            sh: None,
            clip: None,
            early_close: false,
            tex: None,
            cursor: None,
            hide_cursor: false,
            keys: Keys::new(),
            unsent: Vec::new(),
            was_connected: false,
            pending_size: None,
            wheel: Vec2::ZERO,
            last_move: Instant::now(),
            was_focused: false,
            focus_requested: false,
        })
    }

    fn start(&mut self, ctx: &Context, size: (u16, u16, u32)) {
        let Some(p) = self.params.take() else { return };
        let sh = Arc::new(Shared {
            st: Mutex::new(State {
                status: TabStatus::Connecting,
                log: Vec::new(),
                ask: None,
                input: None,
                size,
                pointer: Pointer::Arrow,
                pointer_changed: false,
                deadline: Instant::now() + CONNECT_LIMIT,
                trusted_once: None,
                refused: false,
            }),
            screen: Mutex::new(Screen::default()),
            stop: AtomicBool::new(false),
            ctx: Wake::new(ctx),
        });
        self.sh = Some(sh.clone());
        if p.user.is_empty() || p.password.is_empty() {
            sh.set(TabStatus::Closed(Some(
                "A username and password are needed. Right-click the tab > \"Reconnect as…\" to enter them.".into(),
            )));
            return;
        }
        sh.log(format!("connecting to {}:{} as \"{}\", {}x{} at {}%", p.host, p.port, p.user, size.0, size.1, size.2));
        let mut factory = None;
        if p.opts.clipboard {
            if let Some((c, f)) = clip::Clip::new(&sh) {
                self.clip = Some(c);
                factory = Some(f);
            }
        }
        let started = std::thread::Builder::new()
            .name("rdp".into())
            .stack_size(8 << 20)
            .spawn({
                let sh = sh.clone();
                move || run_session(p, sh, factory)
            });
        if let Err(e) = started {
            sh.set(TabStatus::Closed(Some(format!("Could not start: {e}"))));
        }
    }

    /// Sends what is waiting; keeps it for later if the queue is full.
    fn flush(&mut self) {
        self.unsent.append(&mut self.keys.out);
        let Some(input) = self.sh.as_ref().and_then(|s| lock(&s.st).input.clone()) else {
            self.unsent.clear();
            return;
        };
        while !self.unsent.is_empty() {
            let n = self.unsent.len().min(15);
            let part = self.unsent[..n].iter().cloned().collect();
            if input.try_send(RdpInputEvent::FastPath(part)).is_err() {
                self.unsent.truncate(2000);
                break;
            }
            self.unsent.drain(..n);
        }
    }

    fn update_texture(&mut self, ctx: &Context, sh: &Shared) -> Option<(usize, usize)> {
        let mut sc = lock(&sh.screen);
        let (w, h) = (sc.w, sc.h);
        if w == 0 || h == 0 {
            return None;
        }
        let damage = sc.damage.take();
        let opts = TextureOptions::LINEAR;
        // A screen larger than the graphics card's textures is drawn smaller.
        let step = texture_step(w, h, ctx.input(|i| i.max_texture_side));
        match &mut self.tex {
            _ if step > 1 => {
                if damage.is_some() || self.tex.is_none() {
                    let img = shrunk_image(&sc.px, w, h, step);
                    match &mut self.tex {
                        Some((tex, size)) => {
                            tex.set(img, opts);
                            *size = [w, h];
                        }
                        None => self.tex = Some((ctx.load_texture("rdp-screen", img, opts), [w, h])),
                    }
                }
            }
            Some((tex, size)) if *size == [w, h] => {
                if let Some((x1, y1, x2, y2)) = damage {
                    tex.set_partial([x1, y1], rect_image(&sc.px, w, x1, y1, x2 - x1, y2 - y1), opts);
                }
            }
            Some((tex, size)) => {
                tex.set(rect_image(&sc.px, w, 0, 0, w, h), opts);
                *size = [w, h];
            }
            None => self.tex = Some((ctx.load_texture("rdp-screen", rect_image(&sc.px, w, 0, 0, w, h), opts), [w, h])),
        }
        Some((w, h))
    }

    fn update_cursor(&mut self, ctx: &Context, sh: &Shared) {
        let pointer = {
            let mut st = lock(&sh.st);
            if !std::mem::take(&mut st.pointer_changed) {
                return;
            }
            st.pointer.clone()
        };
        self.cursor = None;
        self.hide_cursor = false;
        match pointer {
            Pointer::Arrow => {}
            Pointer::Hidden => self.hide_cursor = true,
            Pointer::Image(p) => {
                let size = [p.width as usize, p.height as usize];
                if size[0] == 0 || size[1] == 0 || size[0].max(size[1]) > MAX_POINTER || p.bitmap_data.len() != size[0] * size[1] * 4 {
                    self.hide_cursor = size[0] == 0 || size[1] == 0;
                    return;
                }
                let img = ColorImage::from_rgba_unmultiplied(size, &p.bitmap_data);
                self.cursor = Some(CursorTex {
                    tex: ctx.load_texture("rdp-cursor", img, TextureOptions::NEAREST),
                    size: Vec2::new(p.width as f32, p.height as f32),
                    hot: Vec2::new(p.hotspot_x as f32, p.hotspot_y as f32),
                });
            }
        }
    }

    fn follow_size(&mut self, ctx: &Context, sh: &Shared, want: (u16, u16, u32)) {
        if !self.dynamic || want == lock(&sh.st).size {
            self.pending_size = None;
            return;
        }
        match self.pending_size {
            Some((p, since)) if p == want => {
                if since.elapsed() < RESIZE_DEBOUNCE {
                    ctx.request_repaint_after(RESIZE_DEBOUNCE);
                    return;
                }
                let mut st = lock(&sh.st);
                let ev = RdpInputEvent::Resize { width: want.0, height: want.1, scale_factor: want.2, physical_size: None };
                if st.input.as_ref().is_some_and(|i| i.try_send(ev).is_ok()) {
                    st.size = want;
                    self.pending_size = None;
                }
            }
            _ => {
                self.pending_size = Some((want, Instant::now()));
                ctx.request_repaint_after(RESIZE_DEBOUNCE);
            }
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui, status: &TabStatus) {
        ui.horizontal(|ui| {
            if *status == TabStatus::Connected {
                ui.menu_button("Send keys", |ui| {
                    const DEL: (bool, u8) = (true, 0x53);
                    let list: [(&str, &[(bool, u8)]); 8] = [
                        ("Ctrl+Alt+Del", &[CTRL, ALT, DEL]),
                        ("Windows key", &[WIN]),
                        ("Switch window (Alt+Tab)", &[ALT, (false, 0x0f)]),
                        ("Close window (Alt+F4)", &[ALT, (false, 0x3e)]),
                        ("Show desktop (Win+D)", &[WIN, (false, 0x20)]),
                        ("Lock (Win+L)", &[WIN, (false, 0x26)]),
                        ("Task Manager (Ctrl+Shift+Esc)", &[CTRL, SHIFT, (false, 0x01)]),
                        ("Screenshot (Win+Shift+S)", &[WIN, SHIFT, (false, 0x1f)]),
                    ];
                    for (label, keys) in list {
                        if ui.button(label).clicked() {
                            self.keys.combo(keys);
                            self.focus_requested = false; // back to the session
                            ui.close_menu();
                        }
                    }
                });
                ui.separator();
            }
            ui.weak(match status {
                TabStatus::Connecting => "Connecting...".to_string(),
                TabStatus::Connected => format!("Connected - {}", self.name),
                TabStatus::Reconnecting(_) => "Reconnecting...".to_string(),
                TabStatus::Closed(_) => "Disconnected".to_string(),
            });
        });
    }

    /// Shows the waiting certificate question. Returns whether there is one.
    fn ask_certificate(&self, ui: &mut egui::Ui, rect: Rect, sh: &Shared) -> bool {
        let st = lock(&sh.st);
        let Some(ask) = &st.ask else { return false };
        let area = Rect::from_center_size(rect.center(), Vec2::new(rect.width().min(560.0), rect.height().min(300.0)));
        ui.allocate_new_ui(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::Frame::popup(ui.style()).inner_margin(16.0).show(ui, |ui| {
                if ask.changed {
                    ui.label(RichText::new("⚠ This PC's certificate has CHANGED").color(Color32::from_rgb(255, 120, 110)).strong().size(17.0));
                    ui.add_space(6.0);
                    ui.label(format!(
                        "{} showed a different certificate than the one you trusted. Windows renews it every few months, but this can \
                         also mean that someone is intercepting the connection. If you aren't sure, cancel and check on the PC.",
                        ask.endpoint
                    ));
                } else {
                    ui.label(RichText::new("Do you trust this PC?").strong().size(17.0));
                    ui.add_space(6.0);
                    ui.label(format!(
                        "The identity of {} can't be verified, which is normal for a PC that isn't managed by a company. \
                         Your password has not been sent yet.",
                        ask.endpoint
                    ));
                }
                ui.add_space(6.0);
                ui.weak("Certificate fingerprint (SHA-256):");
                ui.add(egui::Label::new(RichText::new(&ask.fingerprint).monospace().size(11.0)).wrap());
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Cancel").clicked() {
                        let _ = ask.reply.send(Answer::No);
                    }
                    if ui.button("Connect once").clicked() {
                        let _ = ask.reply.send(Answer::Once);
                    }
                    let always = if ask.changed { "Trust the new certificate" } else { "Connect and remember" };
                    if ui.button(always).clicked() {
                        let _ = ask.reply.send(Answer::Always);
                    }
                });
            });
        });
        true
    }

    fn message(ui: &egui::Ui, rect: Rect, text: &str, sub: Option<&str>) {
        let p = ui.painter_at(rect);
        let r = p.text(rect.center(), Align2::CENTER_CENTER, text, FontId::proportional(18.0), Color32::WHITE);
        if let Some(sub) = sub {
            let g = p.layout(sub.to_string(), FontId::proportional(14.0), Color32::LIGHT_GRAY, (rect.width() - 40.0).clamp(100.0, 700.0));
            p.galley(Pos2::new(rect.center().x - g.size().x / 2.0, r.bottom() + 8.0), g, Color32::LIGHT_GRAY);
        }
    }

    fn pointer_input(&mut self, ui: &egui::Ui, img: Rect, scale: f32, fb: (usize, usize), hovered: bool) {
        let (events, pos) = ui.input(|i| (i.events.clone(), i.pointer.latest_pos()));
        let at = |p: Pos2| map_pointer(p, img.min, scale, fb.0, fb.1).map(|m| MousePosition { x: m.x, y: m.y });
        for ev in &events {
            match ev {
                Event::PointerButton { pos, button, pressed, .. } => {
                    let b = match button {
                        PointerButton::Primary => MouseButton::Left,
                        PointerButton::Secondary => MouseButton::Right,
                        PointerButton::Middle => MouseButton::Middle,
                        PointerButton::Extra1 => MouseButton::X1,
                        PointerButton::Extra2 => MouseButton::X2,
                    };
                    let ok = if *pressed { hovered && img.contains(*pos) } else { self.keys.db.is_mouse_button_pressed(b) };
                    if let (true, Some(p)) = (ok, at(*pos)) {
                        self.keys.op(Operation::MouseMove(p));
                        self.keys.op(if *pressed { Operation::MouseButtonPressed(b) } else { Operation::MouseButtonReleased(b) });
                    }
                }
                Event::MouseWheel { unit, delta, .. } if hovered => {
                    // 120 units are one notch of a mouse wheel.
                    let per = if *unit == MouseWheelUnit::Point { 120.0 / 50.0 } else { 120.0 };
                    self.wheel += *delta * per;
                    if let Some(p) = pos.and_then(at) {
                        self.keys.op(Operation::MouseMove(p));
                    }
                    let (x, y) = (self.wheel.x.trunc(), self.wheel.y.trunc());
                    self.wheel -= Vec2::new(x, y);
                    if y != 0.0 {
                        self.keys.op(Operation::WheelRotations(WheelRotations { is_vertical: true, rotation_units: y.clamp(-255.0, 255.0) as i16 }));
                    }
                    if x != 0.0 {
                        self.keys.op(Operation::WheelRotations(WheelRotations { is_vertical: false, rotation_units: -x.clamp(-255.0, 255.0) as i16 }));
                    }
                }
                _ => {}
            }
        }
        if hovered || self.keys.db.mouse_buttons_state().any() {
            if let Some(p) = pos.and_then(at) {
                let every = Duration::from_millis(if self.slow { 50 } else { 12 });
                if self.last_move.elapsed() >= every {
                    if p != self.keys.db.mouse_position() {
                        self.last_move = Instant::now();
                        self.keys.op(Operation::MouseMove(p));
                    }
                } else {
                    ui.ctx().request_repaint_after(every);
                }
            }
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let status = self.status();
        if let (Some(c), false) = (&mut self.clip, matches!(status, TabStatus::Closed(_))) {
            c.poll(ctx);
        }
        let connected = status == TabStatus::Connected;
        if connected != self.was_connected {
            self.was_connected = connected;
            self.keys.reset();
            self.unsent.clear();
            if connected {
                // Both sides start with Caps Lock off and Num Lock on; capitals arrive as typed.
                self.unsent.push(ironrdp::input::synchronize_event(false, true, false, false));
            }
        }
    }
}

impl TabSession for RdpTab {
    fn ui(&mut self, ui: &mut egui::Ui, host: &TabHost) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        let status = self.status();
        self.toolbar(ui, &status);
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        ui.painter_at(rect).rect_filled(rect, 0.0, Color32::BLACK);

        let mut want = remote_size(rect.size(), host.pixels_per_point, self.slow);
        if let Some((w, h)) = self.fixed {
            (want.0, want.1) = (w, h);
        }
        if self.sh.is_none() && !self.early_close {
            self.start(&ctx, want);
        }
        let Some(sh) = self.sh.clone() else { return };
        if self.ask_certificate(ui, rect, &sh) {
            return;
        }
        let fb = self.update_texture(&ctx, &sh);
        self.update_cursor(&ctx, &sh);
        let (Some(fb), Some((tex, _))) = (fb, &self.tex) else {
            match &status {
                TabStatus::Closed(e) => Self::message(ui, rect, "Not connected", e.as_deref()),
                TabStatus::Reconnecting(why) => Self::message(ui, rect, "Reconnecting…", Some(why)),
                _ => Self::message(ui, rect, &format!("Connecting to {} ...", self.name), None),
            }
            return;
        };
        // Pixel for pixel if it fits, as it does once the remote size followed the tab.
        let ppp = host.pixels_per_point;
        let (mut img, scale) = fit_rect(rect, fb.0, fb.1, ppp, self.slow || self.fixed.is_some());
        img = img.translate((img.min.to_vec2() * ppp).round() / ppp - img.min.to_vec2());
        let full = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        ui.painter_at(rect).image(tex.id(), img, full, Color32::WHITE);

        if status != TabStatus::Connected {
            ui.painter_at(rect).rect_filled(rect, 0.0, Color32::from_black_alpha(170));
            match &status {
                TabStatus::Closed(e) => Self::message(ui, rect, "Disconnected", e.as_deref()),
                TabStatus::Reconnecting(why) => Self::message(ui, rect, "Reconnecting…", Some(why)),
                _ => {}
            }
            self.was_focused = false;
            return;
        }
        self.follow_size(&ctx, &sh, want);

        if !self.focus_requested || resp.clicked() || resp.drag_started() || resp.is_pointer_button_down_on() {
            resp.request_focus();
            self.focus_requested = true;
        }
        if resp.has_focus() {
            let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, filter));
        }
        let window_focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        let focused = resp.has_focus() && window_focused;
        if !focused && self.was_focused {
            self.keys.release_all();
        }
        self.was_focused = focused;

        let hovered = resp.hovered() && window_focused;
        self.pointer_input(ui, img, scale, fb, hovered);
        if focused {
            let (events, mods) = ui.input(|i| (i.events.clone(), i.modifiers));
            self.keys.events(&events, mods);
            ui.input_mut(|i| {
                i.events.retain(|e| !matches!(e, Event::Key { .. } | Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)))
            });
        }
        self.flush();

        if hovered {
            if let (Some(c), Some(pos)) = (&self.cursor, ui.input(|i| i.pointer.latest_pos())) {
                ctx.set_cursor_icon(CursorIcon::None);
                ui.painter_at(rect).image(c.tex.id(), Rect::from_min_size(pos - c.hot * scale, c.size * scale), full, Color32::WHITE);
            } else if self.hide_cursor {
                ctx.set_cursor_icon(CursorIcon::None);
            }
        }
    }

    fn hidden(&mut self) {
        let Some(ctx) = self.sh.as_ref().map(|s| s.ctx.ctx.clone()) else { return };
        self.poll(&ctx);
        if self.was_focused {
            self.was_focused = false;
            self.keys.release_all();
        }
        self.flush();
    }

    fn moved(&mut self, to: egui::ViewportId) {
        if let Some(sh) = &self.sh {
            sh.ctx.move_to(to);
        }
        self.focus_requested = false; // each window has a keyboard focus of its own
    }

    fn status(&self) -> TabStatus {
        match &self.sh {
            Some(s) => lock(&s.st).status.clone(),
            None if self.early_close => TabStatus::Closed(None),
            None => TabStatus::Connecting,
        }
    }

    fn disconnect(&mut self) {
        self.params = None;
        let Some(sh) = &self.sh else {
            self.early_close = true;
            return;
        };
        sh.stop.store(true, Ordering::Release);
        let input = lock(&sh.st).input.clone();
        if let Some(i) = input {
            i.request_close();
        }
        sh.set(TabStatus::Closed(None));
    }

    fn log(&self) -> Vec<String> {
        self.sh.as_ref().map(|s| lock(&s.st).log.clone()).unwrap_or_default()
    }
}

impl Drop for RdpTab {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
#[path = "rdp_iron_tests.rs"]
mod tests;
