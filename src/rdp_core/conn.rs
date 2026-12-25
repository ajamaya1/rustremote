//! The connection itself: settings, the certificate question, the event loop
//! and reconnecting.

use super::known::{fingerprint, known_fingerprint, remember_fingerprint};
use super::screen::{size_ok, Rect};
use super::{clip, lock, Answer, CertCheck, CertificateAsk, Failure, FailureKind, Network, Options, Pointer, PointerImage, Shared, Status, RESIZE_DEBOUNCE};
use ironrdp::client::config::{ClipboardType, Config, ConfigBuilder, Destination, TransportKind};
use ironrdp::client::output_channel::{output_channel, OutputEventReceiver};
use ironrdp::client::rdp::{AutoReconnectDecision, RdpClient, RdpInputEvent, RdpOutputEvent};
use ironrdp::connector::{ConnectorError, ConnectorErrorKind};
use ironrdp::graphics::pointer::DecodedPointer;
use ironrdp::pdu::gcc::ConnectionType;
use ironrdp::pdu::nego::FailureCode;
use ironrdp::pdu::rdp::capability_sets::MajorPlatformType;
use ironrdp::pdu::rdp::client_info::PerformanceFlags;
use ironrdp::session::GracefulDisconnectReason;
use ironrdp_tls::CertificateValidation;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Time for one connection attempt, not counting a question to the user.
pub const CONNECT_LIMIT: Duration = Duration::from_secs(45);
/// An unanswered certificate question counts as "no" after this.
const ASK_LIMIT: Duration = Duration::from_secs(120);
/// Time for saying goodbye to the PC.
const CLOSE_LIMIT: Duration = Duration::from_millis(250);
const MAX_RECONNECTS: u32 = 20;
/// Largest pointer picture drawn; Remote Desktop's own limit is 384 x 384.
const MAX_POINTER: usize = 512;

// --------------------------------------------------------- certificates --

impl Shared {
    /// Runs on the connection's thread during the TLS handshake, before any
    /// login data is sent. Only called if the normal certificate check failed.
    fn check_certificate(&self, known: &Path, der: &[u8], endpoint: &str) -> bool {
        let fp = fingerprint(der);
        let trusted = known_fingerprint(known, endpoint);
        if trusted.as_deref() == Some(fp.as_str()) || lock(&self.st).trusted_once.as_deref() == Some(fp.as_str()) {
            return true;
        }
        let changed = trusted.is_some();
        self.log(format!("{endpoint}: {} certificate, SHA-256 {fp}", if changed { "CHANGED" } else { "unknown" }));
        let (tx, rx) = mpsc::channel();
        let asked = Instant::now();
        lock(&self.st).ask = Some((fp.clone(), tx));
        // Closed just before that: close() won't take the question away again.
        let answer = if self.stopped() {
            Answer::No
        } else {
            self.tell(|cb| cb.certificate(CertificateAsk { endpoint: endpoint.to_string(), fingerprint: fp.clone(), changed }));
            loop {
                match rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(a) => break a,
                    Err(RecvTimeoutError::Timeout) if !self.stopped() && asked.elapsed() < ASK_LIMIT => {}
                    Err(_) => break Answer::No,
                }
            }
        };
        {
            let mut st = lock(&self.st);
            st.ask = None;
            st.deadline += asked.elapsed();
            match answer {
                Answer::No => st.refused = true,
                _ => st.trusted_once = Some(fp.clone()),
            }
        }
        self.tell(|cb| cb.certificate_done());
        let what = match answer {
            Answer::No => "refused",
            Answer::Once => "accepted once",
            Answer::Always => "trusted from now on",
        };
        self.log(format!("certificate {what}"));
        self.tell(|cb| cb.security_event("rdp.certificate", &format!("changed={changed} decision={}", what.replace(' ', "-"))));
        if answer == Answer::Always {
            if let Err(e) = remember_fingerprint(known, endpoint, &fp) {
                self.log(format!("could not remember the certificate: {e:#}"));
            }
        }
        answer != Answer::No
    }
}

/// Microsoft's own program never accepts a bad certificate from an RD
/// Gateway, whatever the session says about the PC's own: neither do we.
/// `gateway` is the address as given to the connection.
fn is_gateway(gateway: Option<&str>, endpoint: &str) -> bool {
    gateway.is_some_and(|g| g.eq_ignore_ascii_case(endpoint))
}

// ------------------------------------------------------------- settings --

/// Wallpaper, full-window drag, menu animations, themes, cursor shadow off.
const SLOW_FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x20;
/// Smooth fonts and desktop composition.
const NICE_FLAGS: u32 = 0x80 | 0x100;

/// Splits "DOMAIN\user". ".\user" means an account of that PC itself: no domain.
fn split_user(user: &str, domain: &str) -> (String, String) {
    let (user, domain) = (user.trim(), domain.trim());
    match user.split_once('\\') {
        Some((".", u)) => (u.into(), domain.into()),
        Some((d, u)) if domain.is_empty() && !u.is_empty() => (u.into(), d.into()),
        _ => (user.into(), domain.into()),
    }
}

/// The gateway's address with its port, if there is one.
fn gateway_address(gateway: &str) -> Option<String> {
    let gw = gateway.trim();
    (!gw.is_empty()).then(|| if gw.contains(':') { gw.to_string() } else { format!("{gw}:443") })
}

/// `door`: a port of this device that leads to the PC, if there is one. The PC
/// still has to prove that it is the one asked for.
fn build_config(o: &Options, sh: &Arc<Shared>, door: Option<u16>) -> Result<Config, String> {
    let size = lock(&sh.st).size;
    let (user, domain) = split_user(&o.user, &o.domain);
    let (conn, flags, depth) = match o.network {
        Network::Auto => (ConnectionType::Autodetect, NICE_FLAGS, 32),
        Network::Lan => (ConnectionType::Lan, NICE_FLAGS, 32),
        Network::Broadband => (ConnectionType::BroadbandHigh, NICE_FLAGS, 32),
        Network::Cellular => (ConnectionType::BroadbandLow, SLOW_FLAGS, 32),
        Network::VerySlow => (ConnectionType::Modem, SLOW_FLAGS, 16),
    };
    let mut b = ConfigBuilder::new()
        .with_destination(Destination::from_parts(o.host.trim().to_string(), o.port))
        .with_username(user.clone())
        .with_password(o.password.as_str())
        .with_client_build(0)
        .with_client_dir("C:\\Windows\\System32\\mstscax.dll")
        .with_client_name(crate::NAME)
        .with_platform(MajorPlatformType::MACINTOSH)
        .with_keyboard_layout(0x409) // see input.rs: characters a US keyboard lacks are sent as text
        .with_desktop_width(size.width())
        .with_desktop_height(size.height())
        .with_desktop_scale_factor(size.scale_percent())
        .with_color_depth(depth)
        .with_connection_type(conn)
        .with_performance_flags(PerformanceFlags::from_bits_truncate(flags))
        .with_compression(true)
        // Plain TLS is not offered: the server picks, and would get the
        // password as it is. With NLA it must first prove it knows it.
        .with_tls(o.allow_no_nla)
        .with_credssp(true)
        .with_autologon(true)
        .with_administrative_session(o.admin)
        .with_server_pointer(true)
        .with_pointer_software_rendering(false)
        .with_sound(o.sound)
        .with_audio_capture(false)
        .with_clipboard(if o.clipboard { ClipboardType::Enable } else { ClipboardType::Disable })
        .with_tcp_connect_attempt_timeout(Duration::from_secs(20))
        .with_connection_timeout(CONNECT_LIMIT + ASK_LIMIT)
        .with_input_keepalive_interval(Duration::from_secs(15));
    if !domain.is_empty() {
        b = b.with_domain(domain.clone());
    }
    if let Some(door) = door {
        b = b.with_initial_tcp_destination(Destination::from_parts("127.0.0.1".to_string(), door));
    }
    let gateway = gateway_address(&o.gateway);
    b = match o.certificate {
        // The callback is only asked when a certificate fails the normal check.
        CertCheck::AcceptAny if gateway.is_some() => {
            let gateway = gateway.clone();
            b.with_certificate_validation(CertificateValidation::Strict)
                .with_certificate_validation_callback(Arc::new(move |_, endpoint, _why| !is_gateway(gateway.as_deref(), endpoint)))
        }
        CertCheck::AcceptAny => b.with_certificate_validation(CertificateValidation::DangerouslyAcceptInvalidCertificate),
        CertCheck::ValidOnly => b.with_certificate_validation(CertificateValidation::Strict),
        CertCheck::Ask => {
            let (sh, known, gateway) = (sh.clone(), o.known_pcs.clone(), gateway.clone());
            b.with_certificate_validation(CertificateValidation::Strict).with_certificate_validation_callback(Arc::new(
                move |der, endpoint, _why| !is_gateway(gateway.as_deref(), endpoint) && sh.check_certificate(&known, der, endpoint),
            ))
        }
    };
    if let Some(endpoint) = gateway {
        let user = if domain.is_empty() { user } else { format!("{domain}\\{user}") };
        b = b
            .with_transport(TransportKind::Gateway { endpoint, prefer_direct: false })
            .with_gateway_username(user)
            .with_gateway_password(o.password.as_str());
    }
    b.build().map_err(|e| e.to_string())
}

// -------------------------------------------------------------- the end --

/// How a connection ended.
#[derive(Debug)]
enum End {
    /// Closed on purpose: by us (None) or by the PC.
    Closed(Option<Failure>),
    /// An established session broke off.
    Lost(String),
    /// Could not connect. `again`: worth another try if a session is being resumed.
    Failed { failure: Failure, again: bool },
}

impl End {
    fn failed(kind: FailureKind, message: impl Into<String>, again: bool) -> Self {
        End::Failed { failure: Failure::new(kind, message), again }
    }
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

const LOGIN_TIP: &str = "For a local account on that PC use .\\user or PCNAME\\user; for a Microsoft account use the full email.";

/// The server would not, or could not, do Network Level Authentication.
fn wants_no_nla(e: &ConnectorError) -> bool {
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
/// iOS answers "no route" when the user didn't allow the local network.
fn local_network() -> String {
    format!(" If this PC is on your own network, check that {} is allowed under Settings > Privacy & Security > Local Network.", crate::NAME)
}

fn explain_failure(e: &ConnectorError, refused: bool, o: &Options) -> End {
    let text = causes(e);
    if refused {
        return End::failed(FailureKind::Certificate, "The PC's certificate was not accepted.", false);
    }
    if !o.allow_no_nla && wants_no_nla(e) {
        return End::failed(FailureKind::NoNla, format!("{NO_NLA} ({text})"), false);
    }
    let low = text.to_lowercase();
    if low.contains("certificate") || low.contains("unknownissuer") {
        let strict = o.certificate == CertCheck::ValidOnly;
        let tip = if strict { " This session only accepts valid certificates (see its settings)." } else { "" };
        return End::failed(FailureKind::Certificate, format!("The PC's certificate can't be verified.{tip} ({text})"), false);
    }
    match e.kind() {
        ConnectorErrorKind::Credssp(_) | ConnectorErrorKind::AccessDenied => {
            // A plain wrong password needs no details; an expired one or a locked account does.
            let details = if low.contains("0xc000006d") { String::new() } else { format!(" ({text})") };
            End::failed(FailureKind::Login, format!("The PC did not accept the login. {LOGIN_TIP}{details}"), false)
        }
        ConnectorErrorKind::Negotiation(_) | ConnectorErrorKind::EntraAuth(_) | ConnectorErrorKind::Rdstls(_) => {
            End::failed(FailureKind::Refused, format!("The PC refused this kind of connection. ({text})"), false)
        }
        _ => {
            let blocked = cfg!(target_os = "ios") && text.contains("(os error 65)");
            let tip = if blocked { local_network() } else { String::new() };
            End::failed(FailureKind::Unreachable, format!("Could not connect: {text}.{tip}"), true)
        }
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
            #[cfg(target_vendor = "apple")]
            set(libc::IPPROTO_TCP, libc::TCP_KEEPALIVE, 10);
            #[cfg(not(target_vendor = "apple"))]
            set(libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, 10);
            set(libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, 2);
            set(libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 5);
            #[cfg(target_vendor = "apple")]
            set(libc::IPPROTO_TCP, 0x80, 20); // TCP_RXT_CONNDROPTIME: unacknowledged data
        }
    }
    #[cfg(not(unix))]
    let _ = port;
}

// ----------------------------------------------------------- event loop --

/// Sends what is waiting. Returns when to look again.
fn tick(sh: &Shared, connected: bool) -> Instant {
    let mut next = Instant::now() + CLOSE_LIMIT;
    if !connected {
        return next;
    }
    let sender = {
        let mut i = lock(&sh.input);
        i.flush();
        next = i.next_flush().map_or(next, |t| t.min(next));
        i.sender()
    };
    let mut st = lock(&sh.st);
    if let Some((size, since)) = st.resize {
        if since.elapsed() < RESIZE_DEBOUNCE {
            next = next.min(since + RESIZE_DEBOUNCE);
        } else {
            let ev = RdpInputEvent::Resize {
                width: size.width(),
                height: size.height(),
                scale_factor: size.scale_percent(),
                physical_size: None,
            };
            if sender.is_some_and(|s| s.try_send(ev).is_ok()) {
                st.size = size;
                st.resize = None;
            }
        }
    }
    next
}

fn pointer_image(p: &DecodedPointer) -> Pointer {
    let (w, h) = (p.width as usize, p.height as usize);
    if w == 0 || h == 0 {
        Pointer::Hidden
    } else if w.max(h) > MAX_POINTER || p.bitmap_data.len() != w * h * 4 {
        Pointer::Arrow
    } else {
        Pointer::Image(PointerImage {
            width: p.width,
            height: p.height,
            hot_x: p.hotspot_x,
            hot_y: p.hotspot_y,
            rgba: p.bitmap_data.clone(),
        })
    }
}

async fn one_connection(client: RdpClient, rx: &mut OutputEventReceiver, sh: &Shared, o: &Options) -> End {
    let mut run = Box::pin(client.run());
    let mut running = true;
    let mut connected = false;
    let mut end = None;
    let mut closing: Option<Instant> = None;
    loop {
        let next = tick(sh, connected && running);
        if sh.stopped() && closing.get_or_insert_with(Instant::now).elapsed() >= CLOSE_LIMIT {
            return End::Closed(None);
        }
        if !connected && Instant::now() > lock(&sh.st).deadline {
            return End::failed(FailureKind::Unreachable, "Could not connect: the PC did not answer in time.", true);
        }
        let ev = tokio::select! {
            biased;
            ev = rx.recv() => match ev {
                Some(ev) => ev,
                None => break,
            },
            _ = sh.kick.notified() => continue,
            _ = &mut run, if running => {
                running = false;
                continue;
            }
            _ = tokio::time::sleep_until(next.into()) => {
                if !running && end.is_some() {
                    break;
                }
                continue;
            }
        };
        match ev {
            // IronRDP also connects anew by itself, e.g. for a new screen size.
            RdpOutputEvent::Connected => {
                connected = true;
                tune_sockets(match gateway_address(&o.gateway) {
                    Some(gw) => gw.rsplit_once(':').and_then(|(_, n)| n.parse().ok()).unwrap_or(443),
                    None => o.port,
                });
                lock(&sh.input).connected();
                sh.log("connected");
                if lock(&sh.st).status != Status::Connected {
                    sh.set(Status::Connected);
                }
            }
            RdpOutputEvent::LoginComplete => sh.log("logged in"),
            RdpOutputEvent::DesktopSize(d) => {
                if !size_ok(d.width.into(), d.height.into()) {
                    let what = format!("The PC wanted an unreasonable screen size ({} x {}).", d.width, d.height);
                    return End::failed(FailureKind::Other, what, false);
                }
            }
            RdpOutputEvent::Image { buffer, width, height } => {
                let (w, h) = (width.get() as usize, height.get() as usize);
                draw(sh, w, h, Rect { x: 0, y: 0, width: w, height: h }, &buffer);
            }
            RdpOutputEvent::DesktopUpdate(u) => {
                let (px, w, h, r) = u.into_parts();
                let area = Rect {
                    x: r.left as usize,
                    y: r.top as usize,
                    width: r.right.saturating_sub(r.left) as usize + 1,
                    height: r.bottom.saturating_sub(r.top) as usize + 1,
                };
                draw(sh, w.get() as usize, h.get() as usize, area, &px);
            }
            RdpOutputEvent::PointerDefault => sh.tell(|cb| cb.pointer(Pointer::Arrow)),
            RdpOutputEvent::PointerHidden => sh.tell(|cb| cb.pointer(Pointer::Hidden)),
            RdpOutputEvent::PointerBitmap(b) => sh.tell(|cb| cb.pointer(pointer_image(&b))),
            RdpOutputEvent::AutoReconnecting { response, .. } => {
                let _ = response.send(AutoReconnectDecision::Stop); // we reconnect ourselves
            }
            RdpOutputEvent::DisplayResizeFallback(_) => sh.log("this PC can't change the size of a running session; reconnecting"),
            RdpOutputEvent::ServerRedirected { target } => sh.log(format!("sent on to {target}")),
            RdpOutputEvent::LogonError(e) => sh.log(format!("login message from the PC: {e:?}")),
            RdpOutputEvent::ConnectionFailure(e) => {
                let refused = std::mem::take(&mut lock(&sh.st).refused);
                end = Some(explain_failure(&e, refused, o));
            }
            RdpOutputEvent::Terminated(r) => {
                end = Some(match r {
                    Ok(GracefulDisconnectReason::UserInitiated) | Ok(GracefulDisconnectReason::ServerInitiated) => End::Closed(None),
                    Ok(GracefulDisconnectReason::Other(why)) => End::Closed(Some(Failure::new(FailureKind::EndedByPc, why))),
                    Err(e) => End::Lost(causes(&e)),
                });
            }
            _ => {}
        }
    }
    end.unwrap_or_else(|| End::Lost("the connection ended".into()))
}

fn draw(sh: &Shared, w: usize, h: usize, area: Rect, px: &[u32]) {
    let news = lock(&sh.screen).update(w, h, area, px);
    if news {
        sh.tell(|cb| cb.frame());
    }
}

/// Waits before the next attempt, unless the app is closing or in a hurry.
/// Returns whether it was in a hurry.
async fn pause(sh: &Shared, time: Duration) -> bool {
    let until = Instant::now() + time;
    loop {
        if sh.hurry.swap(false, Ordering::AcqRel) {
            return true;
        }
        if sh.stopped() || Instant::now() >= until {
            return false;
        }
        tokio::select! {
            _ = sh.kick.notified() => {}
            _ = tokio::time::sleep_until(until.into()) => {}
        }
    }
}

pub fn run_session(o: Options, sh: Arc<Shared>) {
    if o.user.trim().is_empty() || o.password.is_empty() {
        return sh.set(Status::Closed(Some(Failure::new(FailureKind::NeedLogin, "A user name and password are needed."))));
    }
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return sh.set(Status::Closed(Some(Failure::new(FailureKind::Other, format!("Could not start: {e}"))))),
    };
    let s = o.size;
    sh.log(format!("connecting to {}:{}, {}x{} at {}%", o.host, o.port, s.width(), s.height(), s.scale_percent()));
    let mut had_session = false;
    let mut attempt = 0u32;
    let failure = loop {
        if sh.stopped() {
            break None;
        }
        {
            let mut st = lock(&sh.st);
            if let Some((size, _)) = st.resize.take() {
                st.size = size;
            }
            st.deadline = Instant::now() + CONNECT_LIMIT;
            st.refused = false;
        }
        // Through the Tailscale device inside the iPad app, if this is a case
        // for it. A gateway has its own way to the PC.
        let door = if o.gateway.trim().is_empty() { crate::via::door(&o.host, o.port) } else { None };
        let cfg = match build_config(&o, &sh, door.as_ref().map(|d| d.port())) {
            Ok(c) => c,
            Err(e) => break Some(Failure::new(FailureKind::Other, e)),
        };
        let (tx, mut rx) = output_channel(256);
        let mut client = RdpClient::new(cfg, tx).with_desktop_updates();
        if o.clipboard {
            client = client.with_cliprdr_backend_factory(Box::new(clip::Factory(sh.clone())));
        }
        lock(&sh.input).set_sender(Some(client.input_sender()));
        let began = Instant::now();
        let mut end = rt.block_on(one_connection(client, &mut rx, &sh, &o));
        if let (End::Failed { failure, .. }, Some(why)) = (&mut end, door.and_then(|d| d.problem())) {
            *failure = Failure::new(FailureKind::Unreachable, format!("Could not connect: {why}."));
        }
        lock(&sh.input).set_sender(None);
        let was_up = lock(&sh.st).status == Status::Connected;
        had_session |= was_up;
        if was_up && began.elapsed() > Duration::from_secs(30) {
            attempt = 0;
        }
        let why = match end {
            End::Closed(why) => break why,
            End::Failed { failure, again } if !had_session || !again => break Some(failure),
            End::Lost(why) => why,
            End::Failed { failure, .. } => failure.message,
        };
        attempt += 1;
        sh.log(format!("connection lost: {why}"));
        if !o.auto_reconnect || attempt > MAX_RECONNECTS {
            break Some(Failure::new(FailureKind::Lost, format!("The connection was lost: {why}")));
        }
        sh.hurry.store(false, Ordering::Release);
        sh.set(Status::Reconnecting { attempt, of: MAX_RECONNECTS });
        let wait = Duration::from_secs([1, 2, 3, 5][(attempt as usize - 1).min(3)]);
        if rt.block_on(pause(&sh, wait)) {
            attempt = 0;
        }
    };
    let failure = failure.filter(|_| !sh.stopped()); // closed by the user: whatever came of it is no failure
    drop(o); // wipes the password before the app hears about the end
    match &failure {
        Some(f) => sh.log(format!("disconnected: {}", f.message)),
        None => sh.log("disconnected"),
    }
    sh.set(Status::Closed(failure));
    rt.shutdown_background();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_as_people_type_them() {
        let of = |u, d| split_user(u, d);
        let is = |u: &str, d: &str| (u.to_string(), d.to_string());
        assert_eq!(of("PC1\\sam", ""), is("sam", "PC1"));
        assert_eq!(of(" sam ", " CORP "), is("sam", "CORP"));
        assert_eq!(of(".\\sam", ""), is("sam", ""));
        assert_eq!(of("sam@example.com", ""), is("sam@example.com", ""));
        assert_eq!(of("PC1\\", ""), is("PC1\\", ""));
    }

    #[test]
    fn only_the_gateway_address_counts_as_the_gateway() {
        assert_eq!(gateway_address(" gw.example "), Some("gw.example:443".into()));
        assert_eq!(gateway_address("gw.example:8443"), Some("gw.example:8443".into()));
        assert_eq!(gateway_address(" "), None);
        assert!(is_gateway(Some("Gw.example:443"), "gw.example:443"));
        assert!(!is_gateway(Some("gw.example:443"), "pc.example:3389"));
        assert!(!is_gateway(None, "gw.example:443"));
    }

    #[test]
    fn odd_pointers_are_not_drawn() {
        let p = |width, height, bytes| DecodedPointer { width, height, hotspot_x: 1, hotspot_y: 1, bitmap_data: vec![0; bytes] };
        assert!(matches!(pointer_image(&p(2, 2, 16)), Pointer::Image(i) if i.rgba.len() == 16));
        assert_eq!(pointer_image(&p(2, 2, 15)), Pointer::Arrow);
        assert_eq!(pointer_image(&p(600, 1, 2400)), Pointer::Arrow);
        assert_eq!(pointer_image(&p(0, 0, 0)), Pointer::Hidden);
    }
}
