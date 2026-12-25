//! Connections through the small Tailscale device inside the iPad app
//! (ios/Tailscale), for when the Tailscale app isn't on. On a computer there is
//! no such device, and nothing here does anything.
//!
//! The rest of the code keeps working with ordinary sockets: it gets one end of
//! a pair on this device, and the other end is handed to the Tailscale device,
//! which passes everything on. Nothing stays open for others to connect to.

use std::ffi::{c_char, CStr, CString};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// What the Tailscale device can do (ios/Core/tailnode.h describes it).
/// A socket passed in is taken over, also when the call fails.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RrNode {
    /// Connects, and writes the address reached to `address` (64 bytes).
    pub dial: extern "C" fn(host: *const c_char, port: u16, milliseconds: i32, socket: i32, address: *mut c_char) -> i32,
    /// Passes datagrams on. Gives a number for `udp_end`, or 0.
    pub udp: extern "C" fn(host: *const c_char, own: u16, port: u16, socket: i32) -> i32,
    pub udp_end: extern "C" fn(number: i32),
    /// Round trip in microseconds, 0 if not known.
    pub rtt: extern "C" fn(host: *const c_char) -> i64,
}

const DONE: i32 = 0;
const NOT_RUNNING: i32 = 1;
const STRANGER: i32 = 2;
const REFUSED: i32 = 3;
const TIMED_OUT: i32 = 4;
const ADDRESS: usize = 64;

#[derive(Default)]
struct Ways {
    node: Option<RrNode>,
    /// Also when this device has a Tailscale of its own.
    always: bool,
    /// Pairs in use: our port, the other end's, and who is behind it.
    pairs: Vec<(u16, u16, IpAddr)>,
}

/// More than there are connections at a time.
const MAX_PAIRS: usize = 256;

static WAYS: Mutex<Ways> = Mutex::new(Ways { node: None, always: false, pairs: Vec::new() });

fn ways() -> MutexGuard<'static, Ways> {
    WAYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// From now on, connect through `node`, or no longer.
pub fn set(node: Option<RrNode>, always: bool) {
    let mut w = ways();
    (w.node, w.always) = (node, always);
}

/// The device to use for `host`, if this is a case for it: a Tailscale address
/// or full name, and no Tailscale app that is on. `any_name`: also for a short
/// name, once nobody else knows it.
fn node_for(host: &str, any_name: bool) -> Option<(RrNode, CString)> {
    let (node, always) = {
        let w = ways();
        (w.node?, w.always)
    };
    let host = host.trim().trim_matches(['[', ']']);
    let fits = match host.parse::<IpAddr>() {
        Ok(ip) => crate::connect::tailscale_range(ip).is_some(),
        Err(_) => host.trim_end_matches('.').to_ascii_lowercase().ends_with(".ts.net") || any_name && !host.contains('.'),
    };
    if !fits || !always && system_has_tailscale() {
        return None;
    }
    Some((node, CString::new(host).ok()?))
}

/// Would this device itself send to Tailscale's own address through Tailscale?
/// Asked with the address no one else hands out (mobile networks use 100.x
/// numbers too). Nothing is sent.
fn system_has_tailscale() -> bool {
    let probe = || -> io::Result<IpAddr> {
        let s = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))?;
        s.connect((Ipv6Addr::new(0xfd7a, 0x115c, 0xa1e0, 0, 0, 0, 0, 0x53), 53))?;
        Ok(s.local_addr()?.ip())
    };
    probe().is_ok_and(|ip| crate::connect::tailscale_range(ip) == Some(6))
}

/// Two connected sockets on this device. The door in between is open for a
/// moment only, and lets in nobody but us.
fn pair() -> io::Result<(TcpStream, TcpStream)> {
    let door = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let ours = TcpStream::connect(door.local_addr()?)?;
    let me = ours.local_addr()?;
    for _ in 0..16 {
        let (theirs, from) = door.accept()?;
        if from == me {
            ours.set_nodelay(true)?;
            theirs.set_nodelay(true)?;
            return Ok((ours, theirs));
        }
    }
    Err(ErrorKind::ConnectionAborted.into())
}

#[cfg(unix)]
fn into_number(s: impl std::os::fd::IntoRawFd) -> i32 {
    s.into_raw_fd()
}
#[cfg(not(unix))]
fn into_number<T>(_closes: T) -> i32 {
    -1
}

fn hand_over(node: RrNode, host: &CStr, port: u16, limit: Duration, socket: TcpStream) -> io::Result<Option<IpAddr>> {
    let mut address = [0 as c_char; ADDRESS];
    let ms = limit.as_millis().clamp(1, i32::MAX as u128) as i32;
    let code = (node.dial)(host.as_ptr(), port, ms, into_number(socket), address.as_mut_ptr());
    address[ADDRESS - 1] = 0;
    let failed = |kind, text: &str| Err(io::Error::new(kind, text));
    match code {
        DONE => {
            // SAFETY: ends with a 0, see above.
            let text = unsafe { CStr::from_ptr(address.as_ptr()) }.to_string_lossy();
            text.parse().map(Some).map_err(|_| ErrorKind::InvalidData.into())
        }
        NOT_RUNNING | STRANGER => Ok(None),
        REFUSED => failed(ErrorKind::ConnectionRefused, "the computer refused the connection"),
        TIMED_OUT => failed(ErrorKind::TimedOut, "no answer from the computer (through Tailscale)"),
        _ => failed(ErrorKind::HostUnreachable, "the computer can't be reached through Tailscale"),
    }
}

/// Connects through the Tailscale device. `None`: not a case for it, use the
/// ordinary network. Waits; see `node_for` for `any_name`.
pub fn connect(host: &str, port: u16, limit: Duration, any_name: bool) -> Option<io::Result<TcpStream>> {
    let (node, host) = node_for(host, any_name)?;
    let go = || -> io::Result<Option<TcpStream>> {
        let (ours, theirs) = pair()?;
        let ends = (ours.local_addr()?.port(), theirs.local_addr()?.port());
        let Some(ip) = hand_over(node, &host, port, limit, theirs)? else { return Ok(None) };
        let mut w = ways();
        w.pairs.retain(|p| (p.0, p.1) != ends);
        let too_many = (w.pairs.len() + 1).saturating_sub(MAX_PAIRS);
        w.pairs.drain(..too_many);
        w.pairs.push((ends.0, ends.1, ip));
        Ok(Some(ours))
    };
    go().transpose()
}

/// The computer behind a socket that `connect` gave.
pub fn peer(s: &TcpStream) -> Option<IpAddr> {
    let w = ways();
    if w.pairs.is_empty() {
        return None;
    }
    let (us, them) = (s.local_addr().ok()?, s.peer_addr().ok()?);
    (us.ip().is_loopback() && them.ip().is_loopback()).then_some(())?;
    w.pairs.iter().find(|p| (p.0, p.1) == (us.port(), them.port())).map(|p| p.2)
}

/// The last measured round trip to a computer.
pub fn rtt(ip: IpAddr) -> Option<Duration> {
    let node = ways().node?;
    let us = (node.rtt)(CString::new(ip.to_string()).ok()?.as_ptr());
    (us > 0).then(|| Duration::from_micros(us as u64))
}

/// Datagrams to and from one computer, on a socket of this device.
pub struct Datagrams {
    /// Where to send what is meant for the computer; what comes from it comes
    /// from there.
    pub to: SocketAddr,
    node: RrNode,
    number: i32,
}

impl Drop for Datagrams {
    fn drop(&mut self) {
        (self.node.udp_end)(self.number);
    }
}

/// Sends what arrives for port `own` of this device in the Tailscale network,
/// and comes from `ip`, to `socket`; and back, to port `port`.
pub fn datagrams(ip: IpAddr, own: u16, port: u16, socket: &UdpSocket) -> io::Result<Datagrams> {
    let node = ways().node.ok_or(ErrorKind::NotConnected)?;
    let theirs = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
    theirs.connect(socket.local_addr()?)?;
    let _ = socket2::SockRef::from(&theirs).set_recv_buffer_size(1 << 20);
    let to = theirs.local_addr()?;
    let host = CString::new(ip.to_string())?;
    match (node.udp)(host.as_ptr(), own, port, into_number(theirs)) {
        0 => Err(io::Error::new(ErrorKind::AddrInUse, format!("UDP port {port} can't be used through Tailscale, probably because of another live session"))),
        number => Ok(Datagrams { to, node, number }),
    }
}

/// A door on this device for a library that only connects by itself: what comes
/// in goes to the computer. It opens for this app alone, and closes when dropped.
pub struct Door {
    at: SocketAddr,
    stop: Arc<AtomicBool>,
    problem: Arc<Mutex<Option<String>>>,
}

pub fn door(host: &str, port: u16) -> Option<Door> {
    let (node, host) = node_for(host, false)?;
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
    let d = Door { at: l.local_addr().ok()?, stop: Arc::default(), problem: Arc::default() };
    let (stop, problem) = (d.stop.clone(), d.problem.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let Ok(s) = s else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            if !s.peer_addr().is_ok_and(|from| is_ours(from.port(), s.local_addr().map_or(0, |a| a.port()))) {
                continue;
            }
            let _ = s.set_nodelay(true);
            let said = match hand_over(node, &host, port, Duration::from_secs(20), s) {
                Ok(Some(_)) => None,
                Ok(None) => Some("the computer isn't in your Tailscale network, or you are signed out of Tailscale".to_string()),
                Err(e) => Some(e.to_string()),
            };
            *problem.lock().unwrap_or_else(|e| e.into_inner()) = said;
        }
    });
    Some(d)
}

impl Door {
    pub fn port(&self) -> u16 {
        self.at.port()
    }

    /// Why the last connection failed, if the reason lies behind the door.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect_timeout(&self.at, Duration::from_secs(1)); // wakes the thread
    }
}

/// Is the socket at `port`, connected to our `door`, one of this app's own?
#[cfg(unix)]
fn is_ours(port: u16, door: u16) -> bool {
    use std::os::fd::BorrowedFd;
    (3..4096).any(|fd| {
        // SAFETY: only asked for its two addresses; a number that isn't an open
        // socket gives an error.
        let s = unsafe { BorrowedFd::borrow_raw(fd) };
        let s = socket2::SockRef::from(&s);
        let at = |a: io::Result<socket2::SockAddr>| a.ok().and_then(|a| a.as_socket()).filter(|a| a.ip().is_loopback()).map(|a| a.port());
        at(s.local_addr()) == Some(port) && at(s.peer_addr()) == Some(door)
    })
}
#[cfg(not(unix))]
fn is_ours(_: u16, _: u16) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    use std::sync::atomic::AtomicI32;

    static ENDED: AtomicI32 = AtomicI32::new(0);

    /// Knows 100.64.0.5, whose port 7 sends everything back.
    extern "C" fn dial(host: *const c_char, port: u16, _: i32, socket: i32, address: *mut c_char) -> i32 {
        let mut s = unsafe { TcpStream::from_raw_fd(socket) };
        let host = unsafe { CStr::from_ptr(host) }.to_str().unwrap();
        if !["100.64.0.5", "studio.tail1.ts.net", "studio"].contains(&host) {
            return if host == "100.64.0.6" { NOT_RUNNING } else { STRANGER };
        }
        if port != 7 {
            return if port == 8 { REFUSED } else { TIMED_OUT };
        }
        for (i, b) in b"100.64.0.5\0".iter().enumerate() {
            unsafe { *address.add(i) = *b as c_char };
        }
        std::thread::spawn(move || {
            let mut b = [0; 100];
            while let Ok(n @ 1..) = s.read(&mut b) {
                s.write_all(&b[..n]).unwrap();
            }
        });
        DONE
    }
    extern "C" fn udp(_: *const c_char, own: u16, port: u16, socket: i32) -> i32 {
        let s = unsafe { UdpSocket::from_raw_fd(socket) };
        if own != port {
            return 0;
        }
        std::thread::spawn(move || {
            let mut b = [0; 100];
            let n = s.recv(&mut b).unwrap();
            s.send(&b[..n]).unwrap();
        });
        5
    }
    extern "C" fn udp_end(n: i32) {
        ENDED.store(n, Ordering::Release);
    }
    extern "C" fn rtt(_: *const c_char) -> i64 {
        12_000
    }

    // One test: the device is there once for the whole program.
    #[test]
    fn goes_through_the_device_only_when_it_should() {
        const T: Duration = Duration::from_secs(5);
        assert!(connect("100.64.0.5", 7, T, true).is_none(), "there is no device");
        set(Some(RrNode { dial, udp, udp_end, rtt }), true);

        let echo = |s: &mut TcpStream| {
            s.write_all(b"hello").unwrap();
            let mut b = [0; 5];
            s.read_exact(&mut b).unwrap();
            assert_eq!(&b, b"hello");
        };
        for host in ["100.64.0.5", "studio.tail1.ts.net", "[100.64.0.5]"] {
            let mut s = connect(host, 7, T, false).unwrap().unwrap();
            echo(&mut s);
            assert_eq!(peer(&s), "100.64.0.5".parse().ok());
            // It counts as Tailscale, and is as far away as that computer.
            assert!(crate::connect::check_peer(&s, false).is_ok());
            assert_eq!(crate::connect::link_rtt(&s), Some(Duration::from_millis(12)));
        }
        // The one place every connection goes through.
        let mut s = crate::connect::connect("100.64.0.5", 7).unwrap();
        echo(&mut s);

        // Everything else stays on the ordinary network.
        for host in ["192.168.1.5", "127.0.0.1", "example.com", "studio", "8.8.8.8", "ts.net", "x.ts.net.example.com", ""] {
            assert!(connect(host, 7, T, false).is_none(), "{host}");
        }
        assert!(connect("studio", 7, T, true).unwrap().is_ok(), "a short name nobody else knows");
        assert!(connect("studio.local", 7, T, true).is_none());
        assert!(connect("100.64.0.6", 7, T, false).is_none() && connect("100.64.0.7", 7, T, false).is_none());
        assert_eq!(connect("100.64.0.5", 8, T, false).unwrap().unwrap_err().kind(), ErrorKind::ConnectionRefused);
        assert_eq!(connect("100.64.0.5", 9, T, false).unwrap().unwrap_err().kind(), ErrorKind::TimedOut);

        // An ordinary connection on this device isn't mistaken for one.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        assert_eq!(peer(&TcpStream::connect(l.local_addr().unwrap()).unwrap()), None);

        let ip = "100.64.0.5".parse().unwrap();
        let u = UdpSocket::bind("127.0.0.1:0").unwrap();
        u.set_read_timeout(Some(T)).unwrap();
        assert!(datagrams(ip, 1, 2, &u).is_err());
        let d = datagrams(ip, 5901, 5901, &u).unwrap();
        u.send_to(b"video", d.to).unwrap();
        let mut b = [0; 100];
        assert_eq!(u.recv_from(&mut b).unwrap(), (5, d.to));
        drop(d);
        assert_eq!(ENDED.load(Ordering::Acquire), 5);

        // The door: for us, and for nobody else.
        assert!(door("192.168.1.5", 7).is_none());
        let d = door("100.64.0.5", 7).unwrap();
        echo(&mut TcpStream::connect(d.at).unwrap());
        assert_eq!(d.problem(), None);
        let out = std::process::Command::new("/bin/sh").args(["-c", &format!("(echo hello; sleep 1) | /usr/bin/nc -w 2 127.0.0.1 {}", d.port())]).output();
        if let Ok(out) = out {
            assert!(out.stdout.is_empty(), "another program got through");
        }
        let at = d.at;
        drop(d);
        std::thread::sleep(Duration::from_millis(300));
        assert!(TcpStream::connect(at).is_err(), "still open");
        let d = door("100.64.0.5", 8).unwrap();
        let _ = TcpStream::connect(d.at).unwrap().read(&mut b);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(d.problem().unwrap(), "the computer refused the connection");
        set(None, false);
        assert!(connect("100.64.0.5", 7, T, false).is_none());
    }
}
