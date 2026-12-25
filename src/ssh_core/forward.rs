//! Port forwards, written as on the desktop, one per line:
//! "L 8080:localhost:80", "R 9000:localhost:9000", "D 1080".

use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{ChannelOpenHandle, Handle, Msg};
use russh::{Channel, ChannelOpenFailure};
use tokio::io::{copy_bidirectional, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Semaphore};
use tokio::task::JoinSet;

use super::login::Client;
use super::{lock, Shared};

/// Connections through all forwards of a session at the same time.
const MAX_CONNECTIONS: usize = 200;
const SHORT_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub host: String,
    pub port: u16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Forward {
    /// Listen at the server instead of on this device.
    pub remote: bool,
    /// The address to listen on; None = only the machine itself, "" = all.
    pub bind: Option<String>,
    pub port: u16,
    /// Where it leads. None = the program that connects says so (SOCKS).
    pub to: Option<Place>,
}

/// Reads the forwards. None if ssh would not accept one of the lines.
pub fn parse(lines: &str) -> Option<Vec<Forward>> {
    lines.lines().map(str::trim).filter(|l| !l.is_empty()).map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Forward> {
    let (kind, spec) = line.split_once(char::is_whitespace).unwrap_or(("L", line));
    let kind = kind.to_ascii_uppercase();
    let mut parts = split(spec.trim())?;
    let number = |s: String| s.parse::<u16>().ok();
    let to = match (kind.as_str(), parts.len()) {
        ("D" | "R", 1 | 2) => None,
        ("D", _) => return None,
        (_, 3 | 4) => {
            let port = number(parts.pop()?).filter(|p| *p != 0)?;
            let host = parts.pop().filter(|h| !h.is_empty())?;
            Some(Place { host, port })
        }
        _ => return None,
    };
    let port = number(parts.pop()?)?;
    let bind = parts.pop().map(|b| if b == "*" { String::new() } else { b });
    let remote = kind == "R";
    // Only the server can pick a free port itself.
    (port != 0 || remote).then_some(Forward { remote, bind, port, to })
}

/// Splits at colons, except inside [ ], which hold an IPv6 address.
fn split(spec: &str) -> Option<Vec<String>> {
    if spec.contains(|c: char| c == '/' || c.is_whitespace()) {
        return None; // socket files aren't supported
    }
    let mut parts = Vec::new();
    let mut rest = spec;
    loop {
        let (part, after) = match rest.strip_prefix('[') {
            Some(r) => r.split_once(']')?,
            None => rest.split_at(rest.find(':').unwrap_or(rest.len())),
        };
        parts.push(part.to_string());
        if after.is_empty() {
            return Some(parts);
        }
        rest = after.strip_prefix(':')?;
    }
}

/// A connection the server passes on from one of its own ports.
pub struct Incoming {
    pub channel: Channel<Msg>,
    pub reply: ChannelOpenHandle,
    pub to: Option<Place>,
}

/// The ports this session asked the server to listen on. A server can't open
/// connections to this device through any other.
#[derive(Clone, Default)]
pub struct RemotePorts(Arc<Mutex<Vec<Forward>>>);

impl RemotePorts {
    /// The forward a connection to `address`:`port` at the server belongs to.
    pub fn find(&self, address: &str, port: u32) -> Option<Forward> {
        let list = lock(&self.0);
        let mut on_port = list.iter().filter(|f| u32::from(f.port) == port);
        let first = on_port.clone().next();
        on_port.find(|f| f.bind.as_deref().unwrap_or("localhost") == address).or(first).cloned()
    }
}

/// Starts the forwards. As with ssh, one that fails doesn't end the session.
pub async fn start(sh: &Arc<Shared>, h: &Arc<Handle<Client>>, list: Vec<Forward>, ports: &RemotePorts, incoming: mpsc::Receiver<Incoming>, tasks: &mut JoinSet<()>) {
    let room = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    if list.iter().any(|f| f.remote) {
        tasks.spawn(serve_remote(incoming, room.clone()));
    }
    for f in list {
        if f.remote {
            let bind = f.bind.clone().unwrap_or_else(|| "localhost".into());
            let asked = f.port;
            // Listed first: a connection may come right after the answer.
            if asked != 0 {
                lock(&ports.0).push(f.clone());
            }
            match h.tcpip_forward(bind, asked.into()).await {
                Ok(port) if asked == 0 => {
                    let port = u16::try_from(port).unwrap_or(0);
                    lock(&ports.0).push(Forward { port, ..f });
                    sh.notice(&format!("The server chose port {port} for the forward."));
                }
                Ok(_) => {}
                Err(_) => {
                    lock(&ports.0).retain(|x| *x != f);
                    sh.notice(&format!("The server didn't allow the forward of its port {asked}."));
                }
            }
        } else {
            match listen(&f).await {
                Ok(listeners) => {
                    for l in listeners {
                        tasks.spawn(serve_local(l, h.clone(), f.to.clone(), room.clone()));
                    }
                }
                Err(e) => sh.notice(&match e.kind() {
                    ErrorKind::AddrInUse => format!("Port {} is already in use on this device, so its forward is off.", f.port),
                    ErrorKind::PermissionDenied => format!("Port {} isn't allowed on this device, so its forward is off. Use one above 1023.", f.port),
                    _ => format!("Port {} couldn't be opened on this device, so its forward is off.", f.port),
                }),
            }
        }
    }
}

/// Listens on every address the forward names; one that works is enough.
async fn listen(f: &Forward) -> io::Result<Vec<TcpListener>> {
    let addresses: Vec<SocketAddr> = match f.bind.as_deref() {
        None | Some("localhost") => vec![([127, 0, 0, 1], f.port).into(), ([0, 0, 0, 0, 0, 0, 0, 1], f.port).into()],
        Some("") => vec![([0, 0, 0, 0], f.port).into(), ([0u16; 8], f.port).into()],
        Some(host) => tokio::net::lookup_host((host, f.port)).await?.collect(),
    };
    let (mut open, mut problem) = (Vec::new(), io::Error::from(ErrorKind::AddrNotAvailable));
    for (i, a) in addresses.into_iter().enumerate() {
        match TcpListener::bind(a).await {
            Ok(l) => open.push(l),
            Err(e) if i == 0 => problem = e,
            Err(_) => {}
        }
    }
    if open.is_empty() {
        Err(problem)
    } else {
        Ok(open)
    }
}

async fn serve_local(listener: TcpListener, h: Arc<Handle<Client>>, to: Option<Place>, room: Arc<Semaphore>) {
    let mut open = JoinSet::new(); // ends with this task
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((sock, from)) => {
                    // Too many at once: this one is closed again.
                    if let Ok(place) = room.clone().try_acquire_owned() {
                        let (h, to) = (h.clone(), to.clone());
                        open.spawn(async move {
                            let _ = local(sock, from, &h, to).await;
                            drop(place);
                        });
                    }
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            },
            Some(_) = open.join_next() => {}
        }
    }
}

async fn local(mut sock: TcpStream, from: SocketAddr, h: &Handle<Client>, to: Option<Place>) -> io::Result<()> {
    let _ = sock.set_nodelay(true);
    let (place, socks) = match to {
        Some(p) => (p, None),
        None => {
            let (p, version) = tokio::time::timeout(SHORT_WAIT, socks_request(&mut sock)).await??;
            (p, Some(version))
        }
    };
    let channel = h.channel_open_direct_tcpip(place.host, place.port.into(), from.ip().to_string(), from.port().into()).await;
    if let Some(version) = socks {
        sock.write_all(socks_answer(version, channel.is_ok())).await?;
    }
    let mut stream = channel.map_err(io::Error::other)?.into_stream();
    copy_bidirectional(&mut sock, &mut stream).await?;
    Ok(())
}

async fn serve_remote(mut incoming: mpsc::Receiver<Incoming>, room: Arc<Semaphore>) {
    let mut open = JoinSet::new();
    loop {
        tokio::select! {
            r = incoming.recv() => {
                let Some(i) = r else { return };
                // Dropping it turns it down.
                if let Ok(place) = room.clone().try_acquire_owned() {
                    open.spawn(async move {
                        let _ = remote(i).await;
                        drop(place);
                    });
                }
            }
            Some(_) = open.join_next() => {}
        }
    }
}

async fn connect(p: &Place) -> io::Result<TcpStream> {
    let sock = tokio::time::timeout(SHORT_WAIT, TcpStream::connect((p.host.as_str(), p.port))).await??;
    let _ = sock.set_nodelay(true);
    Ok(sock)
}

async fn remote(i: Incoming) -> io::Result<()> {
    let (mut stream, mut sock);
    match i.to {
        Some(p) => {
            sock = match connect(&p).await {
                Ok(s) => s,
                Err(e) => {
                    i.reply.reject(ChannelOpenFailure::ConnectFailed).await;
                    return Err(e);
                }
            };
            i.reply.accept().await;
            stream = i.channel.into_stream();
        }
        None => {
            i.reply.accept().await;
            stream = i.channel.into_stream();
            let (p, version) = tokio::time::timeout(SHORT_WAIT, socks_request(&mut stream)).await??;
            let r = connect(&p).await;
            stream.write_all(socks_answer(version, r.is_ok())).await?;
            sock = r?;
        }
    }
    copy_bidirectional(&mut sock, &mut stream).await?;
    Ok(())
}

/// Reads where a SOCKS 4, 4a or 5 program wants to go, and the version it
/// speaks. As with ssh there is no login: only connecting is offered.
async fn socks_request<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S) -> io::Result<(Place, u8)> {
    let bad = || io::Error::from(ErrorKind::InvalidData);
    let version = s.read_u8().await?;
    let host = match version {
        5 => {
            let mut methods = vec![0; s.read_u8().await?.into()];
            s.read_exact(&mut methods).await?;
            if !methods.contains(&0) {
                s.write_all(&[5, 0xff]).await?;
                return Err(bad());
            }
            s.write_all(&[5, 0]).await?;
            let mut head = [0; 4];
            s.read_exact(&mut head).await?;
            if head[0] != 5 || head[1] != 1 {
                s.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                return Err(bad());
            }
            match head[3] {
                1 => std::net::Ipv4Addr::from(s.read_u32().await?).to_string(),
                4 => std::net::Ipv6Addr::from(s.read_u128().await?).to_string(),
                3 => {
                    let mut name = vec![0; s.read_u8().await?.into()];
                    s.read_exact(&mut name).await?;
                    String::from_utf8(name).map_err(|_| bad())?
                }
                _ => return Err(bad()),
            }
        }
        4 => {
            if s.read_u8().await? != 1 {
                s.write_all(socks_answer(4, false)).await?;
                return Err(bad());
            }
            let port = s.read_u16().await?;
            let ip = s.read_u32().await?;
            zero_ended(s).await?; // a user name
            // 0.0.0.x: the name follows (4a).
            let host = if (1..256).contains(&ip) {
                String::from_utf8(zero_ended(s).await?).map_err(|_| bad())?
            } else {
                std::net::Ipv4Addr::from(ip).to_string()
            };
            return Ok((Place { host, port }, 4));
        }
        _ => return Err(bad()),
    };
    Ok((Place { host, port: s.read_u16().await? }, 5))
}

async fn zero_ended<S: AsyncRead + Unpin>(s: &mut S) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    loop {
        match s.read_u8().await? {
            0 => return Ok(v),
            _ if v.len() == 255 => return Err(ErrorKind::InvalidData.into()),
            b => v.push(b),
        }
    }
}

fn socks_answer(version: u8, ok: bool) -> &'static [u8] {
    match (version, ok) {
        (4, true) => &[0, 0x5a, 0, 0, 0, 0, 0, 0],
        (4, false) => &[0, 0x5b, 0, 0, 0, 0, 0, 0],
        (_, true) => &[5, 0, 0, 1, 0, 0, 0, 0, 0, 0],
        (_, false) => &[5, 5, 0, 1, 0, 0, 0, 0, 0, 0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(l: &str) -> Option<Forward> {
        parse(l).map(|mut v| v.remove(0))
    }
    fn place(host: &str, port: u16) -> Option<Place> {
        Some(Place { host: host.into(), port })
    }

    #[test]
    fn forwards_are_read_as_ssh_does() {
        let f = |remote, bind: Option<&str>, port, to| Some(Forward { remote, bind: bind.map(Into::into), port, to });
        assert_eq!(one("L 8080:localhost:80"), f(false, None, 8080, place("localhost", 80)));
        assert_eq!(one("8080:web:80"), f(false, None, 8080, place("web", 80)));
        assert_eq!(one("l *:8080:[fe80::1]:80"), f(false, Some(""), 8080, place("fe80::1", 80)));
        assert_eq!(one("R 9000:localhost:9000"), f(true, None, 9000, place("localhost", 9000)));
        assert_eq!(one("R 0.0.0.0:0:h:1"), f(true, Some("0.0.0.0"), 0, place("h", 1)));
        assert_eq!(one("R 1080"), f(true, None, 1080, None));
        assert_eq!(one("D [::1]:1080"), f(false, Some("::1"), 1080, None));
        assert_eq!(parse(" \n").unwrap(), []);
        assert_eq!(parse("D 1\r\n\r\nL 2:a:3").unwrap().len(), 2);
        for bad in ["L 80", "L 0:a:1", "L 1:a:0", "L 1::2", "L 99999:a:1", "D a:b:1", "D x", "L 1:a:2:3:4", "L /tmp/a:/tmp/b", "L [::1:80", "R", "D 0"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_ports_that_were_asked_for() {
        let p = RemotePorts::default();
        assert!(p.find("localhost", 9000).is_none());
        lock(&p.0).extend(parse("R 9000:a:1\nR x:9000:b:2").unwrap());
        assert_eq!(p.find("x", 9000).unwrap().to, place("b", 2));
        assert_eq!(p.find("127.0.0.1", 9000).unwrap().to, place("a", 1));
        assert!(p.find("localhost", 9000 + 65536).is_none());
    }

    fn socks(input: &'static [u8]) -> (io::Result<(Place, u8)>, Vec<u8>) {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            let (mut a, mut b) = tokio::io::duplex(4096);
            a.write_all(input).await.unwrap();
            a.shutdown().await.unwrap();
            let r = socks_request(&mut b).await;
            drop(b);
            let mut said = Vec::new();
            a.read_to_end(&mut said).await.unwrap();
            (r, said)
        })
    }

    #[test]
    fn socks_requests() {
        let ok = |input, host: &str, version, said: &[u8]| {
            let (r, s) = socks(input);
            assert_eq!((r.unwrap(), s.as_slice()), ((Place { host: host.into(), port: 80 }, version), said));
        };
        ok(b"\x05\x01\x00\x05\x01\x00\x03\x03abc\x00\x50", "abc", 5, &[5, 0]);
        ok(b"\x05\x02\x02\x00\x05\x01\x00\x01\x01\x02\x03\x04\x00\x50", "1.2.3.4", 5, &[5, 0]);
        ok(b"\x04\x01\x00\x50\x01\x02\x03\x04me\x00", "1.2.3.4", 4, &[]);
        ok(b"\x04\x01\x00\x50\x00\x00\x00\x01me\x00abc\x00", "abc", 4, &[]);
        // Only programs that need no login, and only connecting.
        let (r, said) = socks(b"\x05\x01\x02");
        assert!(r.is_err() && said == [5, 0xff]);
        assert!(socks(b"\x05\x01\x00\x05\x02\x00\x01").0.is_err());
        assert!(socks(b"GET / HTTP/1.1").0.is_err());
        assert!(socks(b"\x04\x01\x00\x50\x01").0.is_err());
    }
}
