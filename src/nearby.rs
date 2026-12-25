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
    ip.is_private() || ip.is_link_local() || cfg!(test) && ip.is_loopback()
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
