//! The VNC viewer window. Networking and reconnects live in `session`; this
//! module draws the screen and maps keyboard/mouse input.

use std::cell::RefCell;
use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use minifb::{InputCallback, Key, KeyRepeat, MouseButton, MouseMode, ScaleMode, Window, WindowOptions};

use crate::decode::Cursor;
use crate::keys;
use crate::login::Limit;
use crate::net::Shared;
use crate::rfb;
use crate::session::{Event, Session};
use crate::Refused;

pub struct ViewerOptions {
    /// Map Windows Ctrl to Mac Command and the Windows key to Control.
    pub swap: bool,
    /// Keep both clipboards in step.
    pub clipboard: bool,
    pub view_only: bool,
    pub title: String,
}

/// "host" -> 5900, "host:1" -> 5901, "host:5905" -> 5905, "host::5900" -> 5900,
/// "[v6addr]:1" also accepted.
pub fn parse_target(s: &str) -> Result<(String, u16)> {
    if let Some((h, p)) = s.split_once("::") {
        return Ok((h.to_string(), p.parse().context("bad port")?));
    }
    let (host, rest) = if let Some(stripped) = s.strip_prefix('[') {
        let (h, r) = stripped.split_once(']').context("bad IPv6 address")?;
        (h.to_string(), r.strip_prefix(':'))
    } else if s.matches(':').count() == 1 {
        let (h, r) = s.split_once(':').unwrap();
        (h.to_string(), Some(r))
    } else {
        (s.to_string(), None)
    };
    let port = match rest {
        None | Some("") => 5900,
        Some(n) => {
            let n: u16 = n.parse().context("bad display/port number")?;
            if n < 100 { 5900 + n } else { n }
        }
    };
    Ok((host, port))
}

pub fn connect(host: &str, port: u16) -> Result<TcpStream> {
    connect_within(host, port, &Limit::new(Default::default()))
}

/// `connect`, which ends when `limit` says so: a name can have any number of
/// addresses that don't answer.
pub fn connect_within(host: &str, port: u16, limit: &Limit) -> Result<TcpStream> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("could not resolve {host}"))?
        .collect();
    // Generous timeout: cellular links can take a while to wake up. Try each
    // address (IPv6/IPv4) in turn.
    let mut last_err = None;
    for addr in addrs {
        if let Err(e) = limit.check() {
            last_err.get_or_insert(e);
            break;
        }
        match TcpStream::connect_timeout(&addr, limit.left().clamp(Duration::from_millis(1), Duration::from_secs(30))) {
            Ok(stream) => {
                stream.set_nodelay(true)?;
                // Cleared once the handshake is done (rfb::handshake). Reading
                // has a limit of its own (login::Timed).
                stream.set_write_timeout(Some(Duration::from_secs(60)))?;
                tune_socket(&stream);
                return Ok(stream);
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(match last_err {
        Some(e) => anyhow!(e).context(format!("could not connect to {host}:{port}")),
        None => anyhow!("no address found for {host}"),
    })
}

/// VNC doesn't encrypt the screen or keystrokes, so it is only allowed to
/// this PC, private networks and VPNs (Tailscale's range included) unless the
/// user opted in for this session. Checked on the address actually reached,
/// before any login is sent.
pub fn check_peer(stream: &TcpStream, allow_public: bool) -> Result<()> {
    check_addresses(stream.peer_addr()?.ip(), stream.local_addr()?.ip(), allow_public)
}

fn check_addresses(ip: std::net::IpAddr, local: std::net::IpAddr, allow_public: bool) -> Result<()> {
    if allow_public {
        return Ok(());
    }
    // Internet and mobile providers use these numbers too. They only mean
    // Tailscale when the connection actually leaves from a Tailscale address.
    if let Some(range) = tailscale_range(ip) {
        if tailscale_range(local) != Some(range) {
            bail!(Refused(format!(
                "Tailscale is off. {ip} is a Tailscale address, but this connection would go over \
                 the ordinary network, where someone else can answer for it. Turn Tailscale on. To override, turn \
                 on \"Allow unencrypted VNC over the internet\" for this session"
            )));
        }
        return Ok(());
    }
    if is_private(ip) || same_ipv6_network(ip, local) {
        return Ok(());
    }
    bail!(Refused(format!(
        "{ip} is a public internet address, and VNC doesn't encrypt your screen or keystrokes. \
         Connect through a VPN such as Tailscale, or an SSH session with a port forward. To override, turn on \
         \"Allow unencrypted VNC over the internet\" for this session"
    )))
}

/// Which of Tailscale's two ranges an address is in: 100.64.0.0/10 or
/// fd7a:115c:a1e0::/48.
fn tailscale_range(ip: std::net::IpAddr) -> Option<u8> {
    match ip.to_canonical() {
        std::net::IpAddr::V4(a) => {
            let [first, second, ..] = a.octets();
            (first == 100 && (64..128).contains(&second)).then_some(4)
        }
        std::net::IpAddr::V6(a) => (a.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0]).then_some(6),
    }
}

/// IPv6 hands out public addresses on home networks, so a Mac in the same
/// room can have one. The same /64 means the same local network.
fn same_ipv6_network(a: std::net::IpAddr, b: std::net::IpAddr) -> bool {
    match (a.to_canonical(), b.to_canonical()) {
        (std::net::IpAddr::V6(a), std::net::IpAddr::V6(b)) => a.segments()[..4] == b.segments()[..4],
        _ => false,
    }
}

pub fn is_private(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(a) => {
            let o = a.octets();
            a.is_loopback() || a.is_private() || a.is_link_local() || (o[0] == 100 && (64..128).contains(&o[1]))
        }
        std::net::IpAddr::V6(a) => {
            let s = a.segments()[0];
            a.is_loopback() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod peer_tests {
    #[test]
    fn tailscale_addresses_need_tailscale() {
        let check = |peer: &str, local: &str, allow: bool| super::check_addresses(peer.parse().unwrap(), local.parse().unwrap(), allow);
        for (peer, local) in [("100.64.0.5", "192.168.1.9"), ("100.127.255.254", "10.0.0.2"), ("::ffff:100.64.0.5", "192.168.1.9"), ("fd7a:115c:a1e0::5", "fd00::9"), ("fd7a:115c:a1e0:ab12::5", "fd7a:115c:a1e1::9")] {
            let e = check(peer, local, false).unwrap_err();
            assert!(crate::refused(&e) && e.to_string().starts_with("Tailscale is off"), "{peer} from {local}: {e}");
            assert!(check(peer, local, true).is_ok());
        }
        for (peer, local) in [("100.64.0.5", "100.64.0.2"), ("::ffff:100.64.0.5", "100.100.1.1"), ("fd7a:115c:a1e0:ab12::5", "fd7a:115c:a1e0::9"), ("192.168.1.5", "192.168.1.9"), ("127.0.0.1", "127.0.0.1")] {
            assert!(check(peer, local, false).is_ok(), "{peer} from {local}");
        }
        assert!(check("8.8.8.8", "192.168.1.9", false).is_err());
    }

    #[test]
    fn only_private_addresses_count_as_private() {
        let p = |s: &str| super::is_private(s.parse().unwrap());
        for ok in ["127.0.0.1", "10.1.2.3", "172.16.0.1", "192.168.1.5", "169.254.1.1", "100.100.1.1", "::1", "fd7a:115c:a1e0::1", "fe80::1", "::ffff:192.168.1.5"] {
            assert!(p(ok), "{ok}");
        }
        for bad in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "2606:4700::1111", "::ffff:8.8.8.8"] {
            assert!(!p(bad), "{bad}");
        }
        let same = |a: &str, b: &str| super::same_ipv6_network(a.parse().unwrap(), b.parse().unwrap());
        assert!(same("2600:1:2:3::5", "2600:1:2:3:aaaa::1"));
        assert!(!same("2600:1:2:3::5", "2600:1:2:4::5"));
        assert!(!same("8.8.8.8", "8.8.8.9"));
    }
}

/// Make a dead link (tower handoff, Wi-Fi <-> cellular switch) show up as an
/// error within ~20 s instead of minutes, so auto-reconnect kicks in fast.
fn tune_socket(stream: &TcpStream) {
    let sock = socket2::SockRef::from(stream);
    // Idle connection: probe after 10 s, then every 2 s (Windows gives up
    // after 10 misses, so ~30 s). This also keeps carrier NAT mappings alive.
    let ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(2));
    let _ = sock.set_tcp_keepalive(&ka);
    // Big receive buffer so a high-latency link can keep enough data in flight.
    let _ = sock.set_recv_buffer_size(4 << 20);
    let _ = sock.set_send_buffer_size(256 << 10);
    #[cfg(target_os = "macos")]
    {
        // Busy connection (unacknowledged data): give up after 20 s.
        use std::os::fd::AsRawFd;
        const TCP_RXT_CONNDROPTIME: libc::c_int = 0x80;
        let secs: libc::c_int = 20;
        // SAFETY: the option takes one int.
        unsafe {
            libc::setsockopt(stream.as_raw_fd(), libc::IPPROTO_TCP, TCP_RXT_CONNDROPTIME, (&secs as *const libc::c_int).cast(), 4);
        }
    }
    #[cfg(windows)]
    {
        // Busy connection (unacknowledged data): give up retransmitting after
        // 20 s. Windows' default can take well over a minute.
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{setsockopt, IPPROTO_TCP, TCP_MAXRT};
        let secs: u32 = 20;
        unsafe {
            setsockopt(stream.as_raw_socket() as _, IPPROTO_TCP, TCP_MAXRT, &secs as *const u32 as *const u8, 4);
        }
        // Confirm every packet at once. Windows otherwise waits up to 40 ms,
        // and a server may hold back the end of a picture until then.
        use windows_sys::Win32::Networking::WinSock::WSAIoctl;
        const SIO_TCP_SET_ACK_FREQUENCY: u32 = 0x9800_0017;
        let (every, mut len) = (1u32, 0u32);
        // SAFETY: passes one u32 in and nothing out.
        unsafe {
            WSAIoctl(stream.as_raw_socket() as _, SIO_TCP_SET_ACK_FREQUENCY, (&every as *const u32).cast(), 4, std::ptr::null_mut(), 0, &mut len, std::ptr::null_mut(), None);
        }
    }
}

/// The connection's current round trip, as measured by the system from the
/// traffic itself.
#[cfg(windows)]
pub fn link_rtt(s: &TcpStream) -> Option<Duration> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{WSAIoctl, SIO_TCP_INFO, TCP_INFO_v0};
    // SAFETY: the call fills a plain-data struct of the size given.
    unsafe {
        let (version, mut info, mut len) = (0u32, std::mem::zeroed::<TCP_INFO_v0>(), 0u32);
        let out = (&mut info as *mut TCP_INFO_v0).cast();
        let r = WSAIoctl(s.as_raw_socket() as _, SIO_TCP_INFO, (&version as *const u32).cast(), 4, out, std::mem::size_of_val(&info) as u32, &mut len, std::ptr::null_mut(), None);
        (r == 0).then(|| Duration::from_micros(info.RttUs as u64))
    }
}
#[cfg(target_os = "macos")]
pub fn link_rtt(s: &TcpStream) -> Option<Duration> {
    use std::os::fd::AsRawFd;
    const TCP_CONNECTION_INFO: libc::c_int = 0x106;
    // struct tcp_connection_info: 4 bytes, then 32-bit fields; the 11th is
    // tcpi_srtt, in milliseconds.
    let mut info = [0u32; 64];
    let mut len = std::mem::size_of_val(&info) as libc::socklen_t;
    // SAFETY: the call fills at most `len` bytes.
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::IPPROTO_TCP, TCP_CONNECTION_INFO, info.as_mut_ptr().cast(), &mut len) };
    (r == 0 && len >= 48).then(|| Duration::from_millis(info[11] as u64))
}
#[cfg(not(any(windows, target_os = "macos")))]
pub fn link_rtt(_: &TcpStream) -> Option<Duration> {
    None
}

struct CharSink(Rc<RefCell<Vec<u32>>>);
impl InputCallback for CharSink {
    fn add_char(&mut self, uni_char: u32) {
        self.0.borrow_mut().push(uni_char);
    }
}

#[cfg(windows)]
fn screen_size() -> (usize, usize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXFULLSCREEN, SM_CYFULLSCREEN};
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXFULLSCREEN), GetSystemMetrics(SM_CYFULLSCREEN)) };
    if w > 0 && h > 0 { (w as usize, h as usize) } else { (1600, 900) }
}
#[cfg(not(windows))]
fn screen_size() -> (usize, usize) {
    (1600, 900)
}

/// Initial window size: the remote screen, shrunk (keeping aspect) to fit ours.
fn initial_window_size(fw: usize, fh: usize) -> (usize, usize) {
    let (sw, sh) = screen_size();
    let (maxw, maxh) = (sw as f64 * 0.95, sh as f64 * 0.95);
    let s = (maxw / fw as f64).min(maxh / fh as f64).min(1.0);
    (((fw as f64 * s) as usize).max(320), ((fh as f64 * s) as usize).max(200))
}

/// Mouse position in remote-screen coordinates.
#[derive(Clone, Copy, PartialEq)]
struct Ptr {
    x: u16,
    y: u16,
    inside: bool,
}

fn map_pointer(window: &Window, fbw: usize, fbh: usize) -> Option<Ptr> {
    let (mx, my) = window.get_unscaled_mouse_pos(MouseMode::Pass)?;
    let (ww, wh) = window.get_size();
    if ww == 0 || wh == 0 || fbw == 0 || fbh == 0 {
        return None;
    }
    // Undo the aspect-ratio letterboxing.
    let s = (ww as f32 / fbw as f32).min(wh as f32 / fbh as f32);
    let ox = (ww as f32 - fbw as f32 * s) / 2.0;
    let oy = (wh as f32 - fbh as f32 * s) / 2.0;
    let fx = (mx - ox) / s;
    let fy = (my - oy) / s;
    Some(Ptr {
        x: fx.clamp(0.0, (fbw - 1) as f32) as u16,
        y: fy.clamp(0.0, (fbh - 1) as f32) as u16,
        inside: fx >= 0.0 && fy >= 0.0 && fx < fbw as f32 && fy < fbh as f32,
    })
}

/// Pixels under the locally drawn cursor, so it can be erased cheaply.
struct Saved {
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    px: Vec<u32>,
}

fn draw_cursor(buf: &mut [u32], fbw: usize, fbh: usize, c: &Cursor, px: i64, py: i64) -> Option<Saved> {
    if c.w == 0 || c.h == 0 {
        return None;
    }
    let left = px - c.hot_x as i64;
    let top = py - c.hot_y as i64;
    let x0 = left.max(0) as usize;
    let y0 = top.max(0) as usize;
    let x1 = (left + c.w as i64).clamp(0, fbw as i64) as usize;
    let y1 = (top + c.h as i64).clamp(0, fbh as i64) as usize;
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let mut saved = Vec::with_capacity(w * h);
    for y in y0..y1 {
        saved.extend_from_slice(&buf[y * fbw + x0..y * fbw + x1]);
        let cy = (y as i64 - top) as usize;
        for x in x0..x1 {
            let i = cy * c.w + (x as i64 - left) as usize;
            if c.mask[i] {
                buf[y * fbw + x] = c.pixels[i];
            }
        }
    }
    Some(Saved { x0, y0, w, h, px: saved })
}

fn restore(buf: &mut [u32], fbw: usize, s: &Saved) {
    for row in 0..s.h {
        let d = (s.y0 + row) * fbw + s.x0;
        buf[d..d + s.w].copy_from_slice(&s.px[row * s.w..(row + 1) * s.w]);
    }
}

struct PointerState {
    last: Option<(u8, u16, u16)>,
    last_time: Instant,
}

/// Opens the viewer window and runs until it is closed or the session ends.
pub fn run(session: Session, opts: &ViewerOptions, pointer_interval: Duration) -> Result<()> {
    let shared = session.shared.clone();
    let (mut fbw, mut fbh) = {
        let fb = shared.fb.lock().unwrap();
        (fb.width, fb.height)
    };
    let (ww, wh) = initial_window_size(fbw, fbh);
    let mut window = Window::new(
        &opts.title,
        ww,
        wh,
        WindowOptions { resize: true, scale_mode: ScaleMode::AspectRatioStretch, ..WindowOptions::default() },
    )
    .context("could not open window")?;
    window.set_target_fps(60);

    let chars = Rc::new(RefCell::new(Vec::new()));
    window.set_input_callback(Box::new(CharSink(chars.clone())));

    let mut clipboard = if opts.clipboard { arboard::Clipboard::new().ok() } else { None };
    let mut last_clip = String::new();
    let mut was_active = true;

    let mut buf: Vec<u32> = vec![0; fbw * fbh];
    let mut held: HashMap<Key, u32> = HashMap::new();
    let mut pointer = PointerState { last: None, last_time: Instant::now() };

    let mut local_cursor: Option<Cursor> = None;
    let mut saved: Option<Saved> = None;
    let mut drawn_at: Option<Ptr> = None;
    let mut os_cursor_visible = true;
    let mut reconnecting = false;
    let mut force_redraw = false;

    while window.is_open() {
        // ---- session events ----
        loop {
            match session.events.try_recv() {
                Ok(Event::Bell) => {}
                Ok(Event::Clipboard(text)) => {
                    if let Some(cb) = clipboard.as_mut() {
                        let _ = cb.set_text(text.clone());
                    }
                    last_clip = text;
                }
                Ok(Event::Reconnecting(reason)) => {
                    eprintln!("Connection lost ({reason}); reconnecting...");
                    window.set_title(&format!("{} - reconnecting...", opts.title));
                    held.clear(); // the server forgets pressed keys on disconnect
                    shared.clear_outbox();
                    reconnecting = true;
                    // Dim the last picture so it's obvious the session is paused.
                    if let Some(s) = saved.take() {
                        restore(&mut buf, fbw, &s);
                    }
                    for p in buf.iter_mut() {
                        *p = (*p >> 1) & 0x7F7F7F;
                    }
                    force_redraw = true;
                }
                Ok(Event::Reconnected(desc)) => {
                    eprintln!("Reconnected: {desc}");
                    window.set_title(&opts.title);
                    reconnecting = false;
                    pointer.last = None;
                }
                Ok(Event::Closed(err)) => {
                    return match err {
                        Some(e) => Err(anyhow!("disconnected: {e}")),
                        None => Ok(()),
                    };
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }

        // ---- input ----
        let ptr = map_pointer(&window, fbw, fbh);
        let active = window.is_active();
        if !opts.view_only && !reconnecting {
            if active && !was_active {
                // Window regained focus: push the local clipboard to the Mac.
                if let Some(text) = clipboard.as_mut().and_then(|c| c.get_text().ok()) {
                    if text != last_clip {
                        shared.queue(&rfb::cut_text(&text));
                        last_clip = text;
                    }
                }
            }
            if !active && !held.is_empty() {
                // Lost focus: release everything so no key gets stuck down.
                for (_, ks) in held.drain() {
                    shared.queue(&rfb::key_event(false, ks));
                }
            }
            if active {
                handle_keys(&window, &shared, &mut held, &chars, opts.swap);
                if let Some(p) = ptr {
                    handle_mouse(&window, &shared, p, &mut pointer, pointer_interval);
                }
            } else {
                chars.borrow_mut().clear();
            }
            shared.flush();
        } else {
            chars.borrow_mut().clear();
        }
        was_active = active;

        // ---- local cursor ----
        if shared.cursor_changed.swap(false, Ordering::AcqRel) {
            local_cursor = shared.cursor.lock().unwrap().clone();
            force_redraw = true;
        }
        let show_local = local_cursor.is_some() && ptr.is_some_and(|p| p.inside);
        if show_local == os_cursor_visible {
            // Hide the Windows arrow while we draw the Mac's cursor ourselves.
            window.set_cursor_visibility(!show_local);
            os_cursor_visible = !show_local;
        }
        let cursor_pos = if show_local { ptr } else { None };

        // ---- draw: copy only what changed ----
        let damage = if reconnecting { Vec::new() } else { shared.take_damage() };
        if !damage.is_empty() || cursor_pos != drawn_at || force_redraw {
            if let Some(s) = saved.take() {
                restore(&mut buf, fbw, &s);
            }
            if !damage.is_empty() {
                let fb = shared.fb.lock().unwrap();
                if fb.width != fbw || fb.height != fbh {
                    fbw = fb.width;
                    fbh = fb.height;
                    buf = fb.pixels.clone();
                } else {
                    for d in damage {
                        let x2 = (d.x + d.w).min(fbw);
                        let y2 = (d.y + d.h).min(fbh);
                        if d.x < x2 {
                            for y in d.y..y2 {
                                let r = y * fbw;
                                buf[r + d.x..r + x2].copy_from_slice(&fb.pixels[r + d.x..r + x2]);
                            }
                        }
                    }
                }
            }
            if let (Some(c), Some(p)) = (&local_cursor, cursor_pos) {
                saved = draw_cursor(&mut buf, fbw, fbh, c, p.x as i64, p.y as i64);
            }
            drawn_at = cursor_pos;
            force_redraw = false;
            window.update_with_buffer(&buf, fbw, fbh).context("drawing window")?;
        } else {
            window.update();
        }
    }
    Ok(())
}

fn handle_keys(
    window: &Window,
    shared: &Shared,
    held: &mut HashMap<Key, u32>,
    chars: &Rc<RefCell<Vec<u32>>>,
    swap: bool,
) {
    for k in window.get_keys_released() {
        if let Some(ks) = held.remove(&k) {
            shared.queue(&rfb::key_event(false, ks));
        }
    }

    let combo = [Key::LeftCtrl, Key::RightCtrl, Key::LeftAlt, Key::RightAlt, Key::LeftSuper, Key::RightSuper]
        .iter()
        .any(|&k| window.is_key_down(k));

    for k in window.get_keys_pressed(KeyRepeat::Yes) {
        if keys::is_modifier(k) {
            if held.contains_key(&k) {
                continue; // auto-repeat of a modifier
            }
            if let Some(ks) = keys::modifier_keysym(k, swap) {
                held.insert(k, ks);
                shared.queue(&rfb::key_event(true, ks));
            }
        } else if let Some(ks) = keys::special_keysym(k) {
            held.insert(k, ks);
            shared.queue(&rfb::key_event(true, ks));
        } else if combo {
            // Shortcut like Cmd+C: send the plain key while the modifier is held.
            if let Some(ks) = keys::printable_keysym(k) {
                held.insert(k, ks);
                shared.queue(&rfb::key_event(true, ks));
            }
        }
    }

    // Typed text (respects Shift and the Windows keyboard layout).
    let typed: Vec<u32> = chars.borrow_mut().drain(..).collect();
    if !combo {
        for c in typed {
            if let Some(ks) = keys::char_keysym(c) {
                shared.queue(&rfb::key_event(true, ks));
                shared.queue(&rfb::key_event(false, ks));
            }
        }
    }
}

fn handle_mouse(window: &Window, shared: &Shared, p: Ptr, st: &mut PointerState, interval: Duration) {
    let mut mask = 0u8;
    if window.get_mouse_down(MouseButton::Left) {
        mask |= 1;
    }
    if window.get_mouse_down(MouseButton::Middle) {
        mask |= 2;
    }
    if window.get_mouse_down(MouseButton::Right) {
        mask |= 4;
    }

    // Ignore movement outside the picture unless dragging.
    if !p.inside && mask == 0 && st.last.is_none_or(|(m, _, _)| m == 0) {
        return;
    }

    // Button changes go out immediately; plain moves are rate-limited.
    let buttons_changed = st.last.is_none_or(|(m, _, _)| m != mask);
    let moved = st.last.is_none_or(|(_, x, y)| (x, y) != (p.x, p.y));
    if buttons_changed || (moved && st.last_time.elapsed() >= interval) {
        shared.queue(&rfb::pointer_event(mask, p.x, p.y));
        st.last = Some((mask, p.x, p.y));
        st.last_time = Instant::now();
    }

    if let Some((sx, sy)) = window.get_scroll_wheel() {
        let clicks = |v: f32| -> usize {
            let a = v.abs();
            if a >= 60.0 { (a / 120.0).round().max(1.0) as usize } else { 1 }
        };
        let wheel = |bit: u8, n: usize| {
            for _ in 0..n {
                shared.queue(&rfb::pointer_event(mask | bit, p.x, p.y));
                shared.queue(&rfb::pointer_event(mask, p.x, p.y));
            }
        };
        if sy != 0.0 {
            wheel(if sy > 0.0 { 8 } else { 16 }, clicks(sy));
        }
        if sx != 0.0 {
            wheel(if sx > 0.0 { 64 } else { 32 }, clicks(sx));
        }
        st.last = Some((mask, p.x, p.y));
    }
}
