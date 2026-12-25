//! How long a login may take, and whether anybody still wants it.

use std::cell::Cell;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;

use crate::rfb::Credentials;

/// Set to end a login, wherever it is.
pub type Stop = Arc<AtomicBool>;

/// The whole login, however busy the server keeps us. Far more than a slow
/// mobile connection needs; the time somebody spends typing doesn't count.
pub const LOGIN_WITHIN: Duration = Duration::from_secs(90);
/// How often a silent connection is given a look.
const LOOK_EVERY: Duration = Duration::from_millis(250);

pub struct Limit {
    until: Cell<Instant>,
    stop: Stop,
}

impl Limit {
    pub fn new(stop: Stop) -> Self {
        Self::of(LOGIN_WITHIN, stop)
    }

    pub fn of(time: Duration, stop: Stop) -> Self {
        Self { until: Cell::new(Instant::now() + time), stop }
    }

    pub fn left(&self) -> Duration {
        self.until.get().saturating_duration_since(Instant::now())
    }

    /// Does something whose time doesn't count.
    fn pause<R>(&self, f: impl FnOnce() -> R) -> R {
        let began = Instant::now();
        let r = f();
        self.until.set(self.until.get() + began.elapsed());
        r
    }

    /// An error once the login should end.
    pub fn check(&self) -> io::Result<()> {
        if self.stop.load(Ordering::Acquire) {
            return Err(io::Error::new(ErrorKind::ConnectionAborted, "closed"));
        }
        if self.left().is_zero() {
            return Err(io::Error::new(ErrorKind::TimedOut, "the login took too long, so it was stopped"));
        }
        Ok(())
    }
}

/// A connection while logging in. A server that keeps sending a byte now and
/// then would never run into a timeout of the socket's own.
pub struct Timed<'a> {
    stream: &'a TcpStream,
    limit: &'a Limit,
}

impl<'a> Timed<'a> {
    pub fn new(stream: &'a TcpStream, limit: &'a Limit) -> io::Result<Self> {
        stream.set_read_timeout(Some(LOOK_EVERY))?;
        Ok(Self { stream, limit })
    }
}

impl Read for Timed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            self.limit.check()?;
            match self.stream.read(buf) {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                r => return r,
            }
        }
    }
}

impl Write for Timed<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.limit.check()?;
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Credentials that also pass on when to stop, and take as long as they need.
pub struct Limited<'a> {
    pub inner: &'a mut dyn Credentials,
    pub limit: &'a Limit,
}

impl Credentials for Limited<'_> {
    fn mac_username(&mut self, vnc_password_offered: bool) -> Result<Option<String>> {
        self.limit.pause(|| self.inner.mac_username(vnc_password_offered))
    }
    fn password(&mut self, prompt: &str) -> Result<String> {
        self.limit.pause(|| self.inner.password(prompt))
    }
    fn expects_password(&self) -> bool {
        self.inner.expects_password()
    }
    fn expects_account(&self) -> bool {
        self.inner.expects_account()
    }
    fn check(&self) -> io::Result<()> {
        self.limit.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rfb::{self, FixedCredentials};
    use crate::tuning::Quality;
    use std::net::TcpListener;

    /// Greets like a Mac, then sends an endless refusal, one byte at a time.
    /// Ends when the viewer hangs up; returns how long that took.
    fn trickle(greeting: &'static [u8]) -> (std::net::SocketAddr, std::thread::JoinHandle<Duration>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || {
            let mut s = l.accept().unwrap().0;
            let began = Instant::now();
            s.write_all(greeting).unwrap();
            while began.elapsed() < Duration::from_secs(20) && s.write_all(b"x").is_ok() {
                std::thread::sleep(Duration::from_millis(20));
            }
            began.elapsed()
        });
        (addr, t)
    }

    const CLASSIC: &[u8] = b"RFB 003.889\n\0\0\0\xff\xff";
    const LIVE: &[u8] = b"RFB 003.889\n\x01\x21\0\0\xff\xff";

    fn log_in(addr: std::net::SocketAddr, live: bool, limit: &Limit) -> String {
        let mut s = TcpStream::connect(addr).unwrap();
        let e = if live {
            crate::hp::connect_within(s, "someone", "test-only", "trickle".into(), crate::hp::decoder, limit).err()
        } else {
            let mut creds = FixedCredentials { username: String::new(), password: String::new() };
            rfb::handshake_within(&mut s, &mut creds, Quality::Lan, false, limit).err()
        };
        format!("{:#}", e.expect("a login that never ends"))
    }

    #[test]
    fn a_server_that_trickles_bytes_cannot_hold_on_for_ever() {
        for (greeting, live) in [(CLASSIC, false), (LIVE, true)] {
            let (addr, server) = trickle(greeting);
            let why = log_in(addr, live, &Limit::of(Duration::from_secs(1), Stop::default()));
            assert!(why.contains("took too long"), "{why}");
            let held = server.join().unwrap();
            assert!(held < Duration::from_secs(10), "{held:?}");
        }
    }

    #[test]
    fn closing_the_tab_ends_a_login() {
        for (greeting, live) in [(CLASSIC, false), (LIVE, true)] {
            let (addr, server) = trickle(greeting);
            let stop = Stop::default();
            let s = stop.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                s.store(true, Ordering::Release);
            });
            let why = log_in(addr, live, &Limit::new(stop));
            assert!(why.contains("closed"), "{why}");
            assert!(server.join().unwrap() < Duration::from_secs(10));
        }
    }

    #[test]
    fn time_spent_typing_does_not_count() {
        struct Slow;
        impl Credentials for Slow {
            fn mac_username(&mut self, _: bool) -> Result<Option<String>> {
                Ok(None)
            }
            fn password(&mut self, _: &str) -> Result<String> {
                std::thread::sleep(Duration::from_millis(400));
                Ok(String::new())
            }
        }
        let limit = Limit::of(Duration::from_millis(300), Stop::default());
        let mut c = Limited { inner: &mut Slow, limit: &limit };
        c.password("").unwrap();
        assert!(c.check().is_ok());
        std::thread::sleep(Duration::from_millis(400));
        assert!(c.check().is_err());
    }
}
