//! Connection supervisor: runs the network threads for a VNC connection and
//! transparently reconnects when the link drops, independent of any UI.

use std::net::TcpStream;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::connect;
use crate::hp;
use crate::login::{Limit, Stop};
use crate::net::{self, NetEvent, Shared};
use crate::rfb::{self, FixedCredentials, ServerInfo};
use crate::tuning::Quality;

/// Why a connection ended, in words for people.
pub fn why(e: &anyhow::Error) -> String {
    format!("{e:#}").replace("failed to fill whole buffer", "the computer closed the connection")
}

/// Re-establishes the connection (connect + handshake) after a drop.
pub type Connector = Arc<dyn Fn() -> Result<(Link, ServerInfo)> + Send + Sync>;

/// A connection that is logged in.
pub enum Link {
    Classic(TcpStream),
    /// Live video from a Mac.
    Live(Box<hp::Connection>),
}

impl From<TcpStream> for Link {
    fn from(s: TcpStream) -> Self {
        Link::Classic(s)
    }
}

pub enum Event {
    Bell,
    Clipboard(String),
    /// The link dropped; reconnecting in the background.
    Reconnecting(String),
    /// Back online. The string describes the profile now in use.
    Reconnected(String),
    /// Gave up (or no reconnect configured).
    Closed(Option<String>),
}

pub struct Session {
    pub shared: Arc<Shared>,
    pub events: Receiver<Event>,
}

/// Live video logs in with a Mac account.
pub const NEEDS_USER: &str = "live video needs your Mac user name: add it to the session (Edit), or turn off Live video";

/// Trying again won't change that.
const CANT_RUN: &str = if cfg!(target_os = "ios") { "can't run on this iPad" } else { "can't run on this computer" };

/// How long to keep retrying after a drop before giving up.
pub const RETRY_FOR: Duration = Duration::from_secs(600);

/// A connector that reconnects with fixed credentials. `live`: only live
/// video (Macs with Apple silicon), never the classic mode.
pub fn connector(host: String, port: u16, username: String, password: String, quality: Quality, allow_public: bool, live: bool) -> Connector {
    connector_with(host, port, username, password, quality, allow_public, live, false, Stop::default())
}

/// `connector`, where `allow_old_login` is passed on to `rfb::handshake_with`.
/// Live video always uses the login that proves the Mac. Setting `stop` ends a
/// login that is under way, and fails every later one.
#[allow(clippy::too_many_arguments)]
pub fn connector_with(host: String, port: u16, username: String, password: String, quality: Quality, allow_public: bool, live: bool, allow_old_login: bool, stop: Stop) -> Connector {
    let password = zeroize::Zeroizing::new(password);
    Arc::new(move || {
        let s = connect::connect_within(&host, port, &Limit::new(stop.clone()))?;
        let limit = Limit::new(stop.clone());
        connect::check_peer(&s, allow_public)?;
        if live {
            anyhow::ensure!(!username.is_empty(), "{NEEDS_USER}");
            let make = hp::usable().map_err(|why| anyhow::anyhow!("live video {CANT_RUN}: {why}"))?;
            let c = hp::connect_within(s, &username, &password, format!("{host}:{port}"), make, &limit)?;
            let (quality, tuning) = Quality::Lan.resolve(c.rtt);
            let info = ServerInfo { width: c.size.0, height: c.size.1, name: c.name.clone(), rtt: c.rtt, quality, tuning, live: true, note: None };
            return Ok((Link::Live(Box::new(c)), info));
        }
        let mut s = s;
        let mut creds = FixedCredentials { username: username.clone(), password: password.to_string() };
        let info = rfb::handshake_within(&mut s, &mut creds, quality, allow_old_login, &limit)?;
        Ok((s.into(), info))
    })
}

pub fn describe(info: &ServerInfo) -> String {
    let mode = if info.live { "Live video" } else { info.quality.label() };
    let note = info.note.as_ref().map(|n| format!("; {n}")).unwrap_or_default();
    format!("{mode} ({} ms round trip){note}", info.rtt.as_millis())
}

pub fn start(link: impl Into<Link>, info: ServerInfo, reconnect: Option<Connector>) -> Result<Session> {
    start_with(link, info, reconnect, false)
}

/// `direct`: live video's pictures come from `Shared::stage`, uncopied.
pub fn start_with(link: impl Into<Link>, info: ServerInfo, reconnect: Option<Connector>, direct: bool) -> Result<Session> {
    let link = link.into();
    let direct = direct && info.live;
    let shared = Arc::new(Shared::detached(info.width as usize, info.height as usize));
    if direct {
        shared.stage.set_direct();
    }
    attach(&shared, &link)?;
    let (tx, rx) = mpsc::channel();
    let sh = shared.clone();
    std::thread::spawn(move || supervise(link, info, sh, tx, reconnect));
    Ok(Session { shared, events: rx })
}

/// A live connection attaches itself, once its encryption is in place.
fn attach(shared: &Shared, link: &Link) -> std::io::Result<()> {
    if let Link::Classic(s) = link {
        shared.attach(s.try_clone()?);
    }
    Ok(())
}

fn supervise(link: Link, info: ServerInfo, shared: Arc<Shared>, tx: Sender<Event>, reconnect: Option<Connector>) {
    let mut current = Some((link, info));
    while let Some((link, info)) = current.take() {
        let connected = Instant::now();
        let (ntx, nrx) = mpsc::channel();
        match link {
            Link::Classic(s) => net::spawn_reader(s, shared.clone(), ntx, info.tuning, info.rtt),
            Link::Live(c) => hp::spawn(*c, shared.clone(), ntx),
        }
        let reason = loop {
            match nrx.recv() {
                Ok(NetEvent::Bell) => {
                    let _ = tx.send(Event::Bell);
                }
                Ok(NetEvent::Clipboard(t)) => {
                    let _ = tx.send(Event::Clipboard(t));
                }
                Ok(NetEvent::Closed(e)) => break e.unwrap_or_else(|| "connection closed".into()),
                Err(_) => break "connection closed".into(),
            }
        };
        if shared.is_closed() {
            let _ = tx.send(Event::Closed(shared.close_reason()));
            return;
        }
        let reason = shared.stage.take_restart().map_or(reason, Into::into);
        let Some(conn) = reconnect.as_ref() else {
            let _ = tx.send(Event::Closed(Some(reason)));
            return;
        };
        shared.stage.wait_while_paused(|| shared.is_closed());
        if tx.send(Event::Reconnecting(reason)).is_err() {
            return; // UI is gone
        }
        // A server that drops every connection at once must not make us spin
        // (and queue events without end).
        if connected.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_secs(1));
        }
        match retry(conn, &shared) {
            Ok((s, i)) => {
                if shared.is_closed() {
                    let _ = tx.send(Event::Closed(None));
                    return;
                }
                {
                    let mut fb = shared.fb.lock().unwrap();
                    if !shared.stage.is_direct() && (fb.width, fb.height) != (i.width as usize, i.height as usize) {
                        fb.resize(i.width as usize, i.height as usize);
                    }
                }
                if attach(&shared, &s).is_err() {
                    let _ = tx.send(Event::Closed(Some("could not set up the new connection".into())));
                    return;
                }
                shared.damage_all();
                let _ = tx.send(Event::Reconnected(describe(&i)));
                current = Some((s, i));
            }
            Err(e) => {
                if shared.is_closed() {
                    let _ = tx.send(Event::Closed(None));
                    return;
                }
                let _ = tx.send(Event::Closed(Some(format!("could not reconnect: {}", why(&e)))));
                return;
            }
        }
    }
}

fn retry(conn: &Connector, shared: &Shared) -> Result<(Link, ServerInfo)> {
    let start = Instant::now();
    let mut delay = Duration::from_millis(500);
    loop {
        shared.stage.wait_while_paused(|| shared.is_closed());
        if shared.is_closed() {
            anyhow::bail!("closed");
        }
        match conn() {
            Ok(v) => return Ok(v),
            Err(e) => {
                let msg = format!("{e:#}");
                // A rejected password won't fix itself.
                if msg.contains("authentication") || crate::refused(&e) || msg.contains(hp::REJECTED) || msg.contains(NEEDS_USER) || msg.contains(CANT_RUN) || start.elapsed() > RETRY_FOR {
                    return Err(e);
                }
                eprintln!("Reconnect attempt failed: {msg}");
                shared.stage.nap(delay);
                delay = (delay * 2).min(Duration::from_secs(5));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn a_closed_connection_is_said_in_plain_words() {
        let e = std::io::Read::read_exact(&mut std::io::empty(), &mut [0]).unwrap_err();
        assert_eq!(why(&anyhow::Error::from(e).context("logging in")), "logging in: the computer closed the connection");
    }

    #[test]
    fn a_server_that_asks_for_replies_and_never_reads_ends_the_session() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let mut theirs = l.accept().unwrap().0;
        let server = std::thread::spawn(move || {
            // Each of these desktop-size notices is answered with a request.
            let notice = [0u8, 0, 0, 1, 0, 0, 0, 0, 0, 4, 0, 4, 0xff, 0xff, 0xff, 0x21];
            let many = notice.repeat(4096);
            while theirs.write_all(&many).is_ok() {}
            theirs
        });
        let (quality, tuning) = Quality::Lan.resolve(Duration::from_millis(1));
        let info = ServerInfo { width: 4, height: 4, name: String::new(), rtt: Duration::from_millis(1), quality, tuning, live: false, note: None };
        let never: Connector = Arc::new(|| panic!("must not reconnect"));
        let session = start(ours, info, Some(never)).unwrap();
        match session.events.recv_timeout(Duration::from_secs(60)) {
            Ok(Event::Closed(Some(why))) => assert!(why.contains("stopped accepting data"), "{why}"),
            _ => panic!("the session didn't end with the reason"),
        }
        drop(server);
    }
}
