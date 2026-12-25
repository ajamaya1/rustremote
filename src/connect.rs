//! Reaching a computer: addresses, which of them may be used without
//! encryption, and socket settings. No screen code.

use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

use crate::login::Limit;
use crate::{via, Refused};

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
    // Through the Tailscale device inside the iPad app, where there is one.
    let through = |any_name| {
        let r = via::connect(host, port, limit.left().min(Duration::from_secs(30)), any_name)?;
        Some(r.with_context(|| format!("could not connect to {host}:{port}")))
    };
    if let Some(r) = through(false) {
        return r;
    }
    let addrs: Vec<_> = match (host, port).to_socket_addrs() {
        Ok(a) => a.collect(),
        Err(e) => return through(true).unwrap_or_else(|| Err(e).with_context(|| format!("could not resolve {host}"))),
    };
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
    if via::peer(stream).is_some() {
        return Ok(()); // inside the Tailscale network, and encrypted there
    }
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
            let fix = if cfg!(target_os = "ios") { "Sign in to Tailscale in the list" } else { "Turn Tailscale on" };
            bail!(Refused(format!(
                "Tailscale is off. {ip} is a Tailscale address, but this connection would go over \
                 the ordinary network, where someone else can answer for it. {fix}. To override, turn \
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
pub(crate) fn tailscale_range(ip: std::net::IpAddr) -> Option<u8> {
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
    #[cfg(target_vendor = "apple")]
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

/// The connection's current round trip.
pub fn link_rtt(s: &TcpStream) -> Option<Duration> {
    match via::peer(s) {
        Some(ip) => via::rtt(ip),
        None => measured_rtt(s),
    }
}

/// As measured by the system from the traffic itself.
#[cfg(windows)]
fn measured_rtt(s: &TcpStream) -> Option<Duration> {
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
#[cfg(target_vendor = "apple")]
fn measured_rtt(s: &TcpStream) -> Option<Duration> {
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
#[cfg(not(any(windows, target_vendor = "apple")))]
fn measured_rtt(_: &TcpStream) -> Option<Duration> {
    None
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
