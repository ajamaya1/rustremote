//! Computers on the local network that announce themselves with Bonjour: Macs
//! with Screen Sharing or Remote Login turned on, and Linux computers set up
//! to. Windows PCs don't announce Remote Desktop, so they aren't found.
//!
//! One question to the local network and three seconds of listening; nothing
//! runs afterwards. Anyone on the network can answer with any name, so a
//! name found here must never decide which saved login is used.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::tailnet::{shown, Kind};

const SERVICES: [(&str, Kind); 3] = [("_rfb._tcp.local", Kind::Vnc), ("_rdp._tcp.local", Kind::Rdp), ("_ssh._tcp.local", Kind::Ssh)];
const GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
const LISTEN: Duration = Duration::from_secs(3);
const MAX_FOUND: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub name: String,
    pub ip: Ipv4Addr,
    pub port: u16,
    pub kind: Kind,
}

/// Takes three seconds. The first time, a Mac asks the user for permission.
pub fn find() -> std::io::Result<Vec<Found>> {
    // The way out to the internet is the network the user means, not a virtual
    // one. "Connecting" only picks it; nothing is sent.
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let local = match probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).and_then(|_| probe.local_addr()) {
        Ok(SocketAddr::V4(a)) => *a.ip(),
        _ => Ipv4Addr::UNSPECIFIED,
    };
    let s = UdpSocket::bind((local, 0))?;
    let s2 = socket2::SockRef::from(&s);
    s2.set_multicast_if_v4(&local)?;
    s2.set_multicast_ttl_v4(255)?;
    ask(&s, GROUP.into(), LISTEN)
}

fn ask(s: &UdpSocket, to: SocketAddr, listen: Duration) -> std::io::Result<Vec<Found>> {
    let id: u16 = rand::random();
    let question = question(id);
    s.send_to(&question, to)?;
    let start = Instant::now();
    let mut again = Some(listen / 3);
    let mut found: Vec<Found> = Vec::new();
    let mut buf = [0u8; 9000];
    while let Some(left) = listen.checked_sub(start.elapsed()).filter(|l| !l.is_zero()) {
        // Wi-Fi drops these easily: ask once more.
        if again.is_some_and(|t| start.elapsed() >= t) {
            again = None;
            let _ = s.send_to(&question, to);
        }
        s.set_read_timeout(Some(left.min(Duration::from_millis(200))))?;
        let Ok((n, from)) = s.recv_from(&mut buf) else { continue };
        let IpAddr::V4(ip) = from.ip() else { continue };
        if from.port() != to.port() || !nearby(ip) {
            continue;
        }
        for f in answer(&buf[..n], id, ip).unwrap_or_default() {
            if found.len() < MAX_FOUND && !found.iter().any(|o| (o.ip, o.port, o.kind) == (f.ip, f.port, f.kind)) {
                found.push(f);
            }
        }
    }
    found.sort_by_cached_key(|f| (f.name.to_lowercase(), f.ip, f.port));
    Ok(found)
}

fn nearby(ip: Ipv4Addr) -> bool {
    // The simulator's computers are made up, on this same Mac.
    ip.is_private() || ip.is_link_local() || cfg!(any(test, target_abi = "sim")) && ip.is_loopback()
}

/// One service as Apple's Bonjour reports it. An iPad app has to go through
/// that; what it says is as untrusted as the answers read here.
#[derive(serde::Deserialize)]
pub struct Heard {
    pub name: String,
    /// "_rfb._tcp"
    pub service: String,
    /// "studio.local."
    pub host: String,
    pub ips: Vec<String>,
    pub port: u16,
}

/// A computer nearby, with everything it offers, the screen first.
#[derive(Debug, PartialEq)]
pub struct Computer {
    pub name: String,
    pub ip: Ipv4Addr,
    /// Its own name for itself ("studio.local"), if that is a plain one. Its
    /// address can change, so this is what to keep.
    pub host: Option<String>,
    pub ways: Vec<(Kind, u16)>,
}

/// By the same rules as `find`, and each computer once. `known`: hosts that are
/// in the list already, lower case.
pub fn computers(heard: &[Heard], known: &std::collections::HashSet<String>) -> Vec<Computer> {
    let mut all: Vec<Computer> = Vec::new();
    for h in heard.iter().take(MAX_FOUND * SERVICES.len()) {
        let service = format!("{}.local", h.service.trim_end_matches('.').to_ascii_lowercase());
        let Some((_, kind)) = SERVICES.iter().find(|(s, _)| *s == service).filter(|_| h.port != 0) else { continue };
        let Some(ip) = h.ips.iter().filter_map(|i| i.parse().ok()).find(|i| nearby(*i)) else { continue };
        let host = Some(h.host.trim_end_matches('.').to_ascii_lowercase()).filter(|n| {
            let plain = n.len() <= 80 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.');
            plain && n.strip_suffix(".local").is_some_and(|short| !short.is_empty() && !short.contains('.') && !short.starts_with('-'))
        });
        let mut names = [Some(ip.to_string()), host.clone(), host.as_ref().map(|h| h.trim_end_matches(".local").to_string())].into_iter().flatten();
        if names.any(|n| known.contains(&n)) {
            continue;
        }
        let name = Some(shown(&h.name)).filter(|n| !n.is_empty()).unwrap_or_else(|| ip.to_string());
        match all.iter().position(|c| c.ip == ip) {
            Some(at) => {
                let c = &mut all[at];
                // Named as in Screen Sharing, where it has that.
                if c.ways.iter().all(|(k, _)| *kind as u8 <= *k as u8) {
                    c.name = name;
                }
                if !c.ways.contains(&(*kind, h.port)) && c.ways.len() < 8 {
                    c.ways.push((*kind, h.port));
                }
                c.host = c.host.take().or(host);
            }
            None if all.len() < MAX_FOUND => all.push(Computer { name, ip, host, ways: vec![(*kind, h.port)] }),
            None => {}
        }
    }
    for c in &mut all {
        c.ways.sort_by_key(|(k, port)| (*k as u8, *port));
    }
    all.sort_by_cached_key(|c| (c.name.to_lowercase(), c.ip));
    all
}

fn question(id: u16) -> Vec<u8> {
    let mut q = Vec::new();
    for n in [id, 0, SERVICES.len() as u16, 0, 0, 0] {
        q.extend(n.to_be_bytes());
    }
    for (service, _) in SERVICES {
        for label in service.split('.') {
            q.push(label.len() as u8);
            q.extend(label.as_bytes());
        }
        // PTR, "answer only me", internet.
        q.extend([0, 0, 12, 0x80, 1]);
    }
    q
}

struct Reader<'a> {
    all: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let b = self.all.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(b)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    /// A name's parts. A part may point back to an earlier name, but only ever
    /// further back, so it always ends.
    fn name(&mut self) -> Option<Vec<&'a [u8]>> {
        let (mut at, mut limit, mut after) = (self.at, self.at, None);
        let mut parts = Vec::new();
        loop {
            let n = *self.all.get(at)? as usize;
            match n {
                0 => break,
                1..=63 => parts.push(self.all.get(at + 1..at + 1 + n)?),
                0xc0.. => {
                    let to = (n & 0x3f) << 8 | *self.all.get(at + 1)? as usize;
                    if to >= limit {
                        return None;
                    }
                    after.get_or_insert(at + 2);
                    (at, limit) = (to, to);
                    continue;
                }
                _ => return None,
            }
            if parts.len() > 32 {
                return None;
            }
            at += 1 + n;
        }
        self.at = after.unwrap_or(at + 1);
        Some(parts)
    }
}

fn same(a: &[&[u8]], b: &[&[u8]]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// The computers in one answer, sent by `from`.
fn answer(packet: &[u8], id: u16, from: Ipv4Addr) -> Option<Vec<Found>> {
    let mut r = Reader { all: packet, at: 0 };
    let (got, flags, questions) = (r.u16()?, r.u16()?, r.u16()?);
    // An answer to this question, without an error.
    if got != id || flags & 0x800f != 0x8000 {
        return None;
    }
    let records = r.u16()? as usize + r.u16()? as usize + r.u16()? as usize;
    for _ in 0..questions.min(16) {
        r.name()?;
        r.take(4)?;
    }
    let (mut offers, mut places, mut addresses) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..records.min(200) {
        // A cut-off answer still counts as far as it goes.
        let Some((name, kind, len)) = (|| {
            let (name, kind) = (r.name()?, r.u16()?);
            r.take(6)?; // class and lifetime
            Some((name, kind, r.u16()? as usize))
        })() else {
            break;
        };
        let end = r.at + len;
        if end > packet.len() {
            break;
        }
        let mut data = Reader { all: &packet[..end], at: r.at };
        match kind {
            12 => offers.extend(data.name().map(|n| (name, n))),
            33 => places.extend((|| {
                data.take(4)?;
                Some((name, data.u16()?, data.name()?))
            })()),
            1 => addresses.extend(data.take(4).map(|a| (name, Ipv4Addr::new(a[0], a[1], a[2], a[3])))),
            _ => {}
        }
        r.at = end;
    }
    let mut found = Vec::new();
    for (service, computer) in offers {
        let service = service.iter().map(|p| String::from_utf8_lossy(p).to_ascii_lowercase()).collect::<Vec<_>>().join(".");
        let Some((_, kind)) = SERVICES.iter().find(|(s, _)| *s == service) else { continue };
        let Some((_, port, host)) = places.iter().find(|(n, port, _)| *port != 0 && same(n, &computer)) else { continue };
        // Another computer may answer for one that sleeps, so its address is
        // the one listed; with several, the one that answered.
        let mut ips = addresses.iter().filter(|(n, ip)| same(n, host) && nearby(*ip)).map(|(_, ip)| *ip).peekable();
        let ip = match ips.peek().copied() {
            Some(first) => ips.find(|i| *i == from).unwrap_or(first),
            None => from,
        };
        let mut name = shown(&String::from_utf8_lossy(computer.first()?));
        if name.is_empty() {
            name = ip.to_string();
        }
        found.push(Found { name, ip, port: *port, kind: *kind });
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(out: &mut Vec<u8>, parts: &[&str]) {
        for p in parts {
            out.push(p.len() as u8);
            out.extend(p.as_bytes());
        }
        out.push(0);
    }

    fn record(out: &mut Vec<u8>, of: &[&str], kind: u16, data: &[u8]) {
        name(out, of);
        out.extend(kind.to_be_bytes());
        out.extend([0, 1, 0, 0, 0, 10]);
        out.extend((data.len() as u16).to_be_bytes());
        out.extend(data);
    }

    /// What a computer called `who` at `ip` answers.
    fn reply(id: u16, service: &str, who: &str, ip: [u8; 4], port: u16) -> Vec<u8> {
        let mut p = Vec::new();
        for n in [id, 0x8400, 0, 1, 0, 2] {
            p.extend(n.to_be_bytes());
        }
        let (kind, computer, host) = ([service, "_tcp", "local"], [who, service, "_tcp", "local"], ["box", "local"]);
        let mut d = Vec::new();
        name(&mut d, &computer);
        record(&mut p, &kind, 12, &d);
        let mut d = vec![0, 0, 0, 0];
        d.extend(port.to_be_bytes());
        name(&mut d, &host);
        record(&mut p, &computer, 33, &d);
        record(&mut p, &host, 1, &ip);
        p
    }

    const FROM: Ipv4Addr = Ipv4Addr::new(192, 168, 1, 9);

    #[test]
    fn reads_an_answer() {
        let one = |p: &[u8]| answer(p, 7, FROM).unwrap_or_default();
        assert_eq!(one(&reply(7, "_rfb", "Studio", [192, 168, 1, 5], 5900)), [Found { name: "Studio".into(), ip: Ipv4Addr::new(192, 168, 1, 5), port: 5900, kind: Kind::Vnc }]);
        assert_eq!(one(&reply(7, "_ssh", "a\u{202e}b", [192, 168, 1, 5], 2222))[0], Found { name: "ab".into(), ip: Ipv4Addr::new(192, 168, 1, 5), port: 2222, kind: Kind::Ssh });
        assert_eq!(one(&reply(7, "_RDP", "pc", [8, 8, 8, 8], 3389))[0].ip, FROM, "never an address out on the internet");
        assert!(one(&reply(8, "_rfb", "Studio", [192, 168, 1, 5], 5900)).is_empty(), "not an answer to this question");
        assert!(one(&reply(7, "_http", "Printer", [192, 168, 1, 5], 80)).is_empty());
        assert!(one(&reply(7, "_rfb", "Studio", [192, 168, 1, 5], 0)).is_empty());
        assert!(one(&question(7)).is_empty());
    }

    #[test]
    fn what_bonjour_reports_follows_the_same_rules() {
        let heard = |name: &str, service: &str, host: &str, ip: &str, port| Heard { name: name.into(), service: service.into(), host: host.into(), ips: vec!["fe80::1".into(), ip.into()], port };
        let known = ["100.64.0.5", "studio.local", "192.168.1.8"].map(String::from).into();
        let all = [
            heard("mini SSH", "_ssh._tcp", "Mini.local.", "192.168.1.5", 22),
            heard("Mini", "_rfb._tcp.", "Mini.local.", "192.168.1.5", 5900),
            heard("Mini", "_rfb._tcp", "Mini.local.", "192.168.1.5", 5900),
            heard("a\u{202e}b\n", "_ssh._tcp", "x y.local.", "10.0.0.2", 2222),
            heard("Studio", "_rfb._tcp", "Studio.local.", "192.168.1.6", 5900), // on Tailscale
            heard("Saved", "_rfb._tcp", "saved.local.", "192.168.1.8", 5900),
            heard("Far away", "_rfb._tcp", "far.local.", "8.8.8.8", 5900),
            heard("Printer", "_http._tcp", "printer.local.", "192.168.1.9", 80),
            heard("No port", "_rfb._tcp", "none.local.", "192.168.1.10", 0),
        ];
        let mini = Computer { name: "Mini".into(), ip: Ipv4Addr::new(192, 168, 1, 5), host: Some("mini.local".into()), ways: vec![(Kind::Vnc, 5900), (Kind::Ssh, 22)] };
        let odd = Computer { name: "ab".into(), ip: Ipv4Addr::new(10, 0, 0, 2), host: None, ways: vec![(Kind::Ssh, 2222)] };
        assert_eq!(computers(&all, &known), [odd, mini]);
        for bad in ["evil.com.", ".local", "a.b.local", "-x.local", "x\n.local"] {
            assert_eq!(computers(&[heard("x", "_rfb._tcp", bad, "10.0.0.3", 5900)], &known)[0].host, None, "{bad}");
        }
        let many: Vec<Heard> = (0..=255u8).map(|n| heard("x", "_rfb._tcp", "x.local", &format!("10.0.0.{n}"), 5900)).collect();
        assert_eq!(computers(&many, &known).len(), MAX_FOUND);
    }

    #[test]
    fn names_that_point_in_circles_end() {
        let mut p = vec![0, 7, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0];
        p.extend([0xc0, 12, 0, 12, 0, 1]);
        assert!(answer(&p, 7, FROM).is_none_or(|f| f.is_empty()));
        let mut r = Reader { all: &[1, b'a', 0, 1, b'b', 0xc0, 0, 9], at: 3 };
        assert_eq!((r.name(), r.at), (Some(vec![&b"b"[..], b"a"]), 7));
    }

    #[test]
    fn garbage_never_panics() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(3);
        let good = reply(7, "_rfb", "Studio", [192, 168, 1, 5], 5900);
        for _ in 0..50_000 {
            let mut b = good.clone();
            for _ in 0..rng.gen_range(1..8) {
                let at = rng.gen_range(2..b.len());
                b[at] = if rng.gen() { rng.gen() } else { 0xc0 };
            }
            b.truncate(rng.gen_range(2..=b.len()));
            let _ = answer(&b, 7, FROM);
        }
    }

    #[test]
    fn asks_and_collects_answers() {
        let fake = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = fake.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut b = [0u8; 1500];
            let (n, from) = fake.recv_from(&mut b).unwrap();
            let id = u16::from_be_bytes([b[0], b[1]]);
            assert_eq!(b[..n], question(id));
            // Someone else on the network, who doesn't know the question.
            UdpSocket::bind("127.0.0.1:0").unwrap().send_to(&reply(id, "_ssh", "intruder", [10, 0, 0, 9], 22), from).unwrap();
            for r in [reply(id, "_ssh", "pi", [10, 0, 0, 2], 22), reply(id, "_rfb", "Mac", [10, 0, 0, 1], 5900), reply(id, "_rfb", "Mac", [10, 0, 0, 1], 5900)] {
                fake.send_to(&r, from).unwrap();
            }
        });
        let s = UdpSocket::bind("127.0.0.1:0").unwrap();
        let got = ask(&s, to, Duration::from_millis(900)).unwrap();
        server.join().unwrap();
        assert_eq!(got.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Mac", "pi"]);
    }
}
