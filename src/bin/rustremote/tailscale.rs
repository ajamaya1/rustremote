//! The computers on your Tailscale network, for the side panel. Asks the
//! Tailscale program that is already installed and signed in; nothing is
//! stored, and no account or key is needed. Which computers are listed, and
//! how, is decided in `rustremote::tailnet`, shared with the iPad app.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use rustremote::sync::service::Around;
use rustremote::tailnet::{self, Computer, Facts};
use serde::Deserialize;

use crate::store::{Protocol, Session};

const REFRESH: Duration = Duration::from_secs(20);
/// It normally answers at once.
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// "up" itself gives up after 20 seconds.
const TURN_ON_WITHIN: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub name: String,
    /// Addresses and names that mean this computer, lower case. Only those
    /// Tailscale itself hands out, not the name a computer gives itself.
    pub known_as: Vec<String>,
    pub ip: String,
    pub protocol: Protocol,
    pub online: bool,
    /// Belongs to the same Tailscale user, not shared by someone else.
    pub mine: bool,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub enum State {
    /// Not asked yet, or Tailscale isn't installed.
    #[default]
    Absent,
    Off,
    NeedsLogin,
    /// The program was started, but didn't finish in time.
    Stuck,
    On(Vec<Device>),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Status {
    #[serde(default)]
    backend_state: String,
    #[serde(default, deserialize_with = "tailnet::readable")]
    peer: Vec<Peer>,
    #[serde(rename = "Self", default)]
    this: Peer,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", default)]
#[derive(Default)]
struct Peer {
    host_name: String,
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "OS")]
    os: String,
    #[serde(rename = "TailscaleIPs")]
    ips: Option<Vec<std::net::IpAddr>>,
    online: bool,
    #[serde(rename = "UserID")]
    user: i64,
}

fn parse(json: &[u8]) -> Option<State> {
    let s: Status = serde_json::from_slice(json).ok()?;
    match s.backend_state.as_str() {
        "Running" => {}
        "NeedsLogin" | "NeedsMachineAuth" => return Some(State::NeedsLogin),
        _ => return Some(State::Off),
    }
    let me = s.this.user;
    let facts = s.peer.into_iter().map(|p| p.facts(me));
    Some(State::On(tailnet::computers(facts).into_iter().map(Device::from).collect()))
}

/// This computer's own addresses, and the list for the owner's iPad. Nothing
/// while Tailscale is off. Takes up to `ANSWER_WITHIN`: not on the main thread.
pub fn around() -> Around {
    around_from(&run(command(&["status", "--json"]), ANSWER_WITHIN).unwrap_or_default())
}

fn around_from(json: &[u8]) -> Around {
    let Some(s) = serde_json::from_slice::<Status>(json).ok().filter(|s| s.backend_state == "Running") else { return Around::default() };
    let addresses = s.this.ips.clone().unwrap_or_default();
    let me = s.this.user;
    let all = s.peer.into_iter().chain([Peer { online: true, ..s.this }]);
    Around { addresses, computers: Some(all.map(|p| p.facts(me)).collect()) }
}

impl Peer {
    fn facts(self, me: i64) -> Facts {
        Facts { host_name: self.host_name, dns_name: self.dns_name, os: self.os, ips: self.ips.unwrap_or_default(), online: self.online, mine: me != 0 && self.user == me }
    }
}

impl From<Computer> for Device {
    fn from(c: Computer) -> Self {
        Device { name: c.name, known_as: c.known_as, ip: c.ip, protocol: c.kind.into(), online: c.online, mine: c.mine }
    }
}

impl Device {
    /// A saved session for this computer, whose login can be reused.
    pub fn saved<'a>(&self, sessions: &'a [Session]) -> Option<&'a Session> {
        sessions.iter().filter(|_| self.mine).find(|s| s.protocol == self.protocol && self.known_as.contains(&s.host.trim().to_lowercase()))
    }

    pub fn session(&self) -> Session {
        Session { name: self.name.clone(), host: self.ip.clone(), port: self.protocol.default_port(), protocol: self.protocol, ..Session::default() }
    }
}

/// Only from where the installer puts it, never from the current folder or PATH.
fn program() -> Option<PathBuf> {
    #[cfg(windows)]
    let places = [PathBuf::from(std::env::var_os("ProgramFiles")?).join("Tailscale").join("tailscale.exe")];
    #[cfg(not(windows))]
    let places = ["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale", "/usr/bin/tailscale"].map(PathBuf::from);
    places.into_iter().find(|p| p.is_file())
}

#[derive(Debug, PartialEq)]
enum Failed {
    /// Not installed, or it can't be started.
    Absent,
    TooSlow,
}

fn command(args: &[&str]) -> Option<Command> {
    let mut c = Command::new(program()?);
    c.args(args);
    Some(c)
}

/// What a program prints. One that takes longer than `limit` is ended.
fn run(c: Option<Command>, limit: Duration) -> Result<Vec<u8>, Failed> {
    let mut c = c.ok_or(Failed::Absent)?;
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    let mut child = c.spawn().map_err(|_| Failed::Absent)?;
    let mut out = child.stdout.take().ok_or(Failed::Absent)?;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let r = out.read_to_end(&mut all).map(|_| all);
        let _ = tx.send(r);
    });
    let answer = rx.recv_timeout(limit);
    if matches!(answer, Err(RecvTimeoutError::Timeout)) {
        let _ = child.kill();
    }
    // Not waited for here: one that can't be ended must not hold up the list.
    std::thread::spawn(move || child.wait());
    match answer {
        Ok(r) => r.map_err(|_| Failed::Absent),
        Err(RecvTimeoutError::Timeout) => Err(Failed::TooSlow),
        Err(RecvTimeoutError::Disconnected) => Err(Failed::Absent),
    }
}

fn state_from(answer: Result<Vec<u8>, Failed>) -> State {
    match answer {
        Ok(o) => parse(&o).unwrap_or_default(),
        Err(Failed::Absent) => State::Absent,
        Err(Failed::TooSlow) => State::Stuck,
    }
}

#[derive(Default)]
struct Inner {
    state: State,
    busy: bool,
    asked: Option<Instant>,
    /// "Turn on" was clicked and hasn't finished.
    starting: bool,
}

#[derive(Default, Clone)]
pub struct Tailscale(Arc<Mutex<Inner>>);

impl Tailscale {
    /// The latest answer; asks again in the background when it gets old.
    /// Called only while the list is on screen.
    pub fn state(&self, ctx: &egui::Context) -> (State, bool) {
        self.state_with(ctx, || command(&["status", "--json"]), ANSWER_WITHIN)
    }

    fn state_with(&self, ctx: &egui::Context, ask: fn() -> Option<Command>, limit: Duration) -> (State, bool) {
        let mut i = self.0.lock().unwrap();
        if !i.busy && i.asked.is_none_or(|t| t.elapsed() >= REFRESH) {
            i.busy = true;
            let (me, ctx) = (self.0.clone(), ctx.clone());
            std::thread::spawn(move || {
                let state = state_from(run(ask(), limit));
                let mut i = me.lock().unwrap();
                (i.state, i.busy, i.asked) = (state, false, Some(Instant::now()));
                ctx.request_repaint();
                ctx.request_repaint_after(REFRESH);
            });
        }
        (i.state.clone(), i.starting)
    }

    /// The user clicked "Turn on".
    pub fn turn_on(&self, ctx: &egui::Context) {
        self.0.lock().unwrap().starting = true;
        let (me, ctx) = (self.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = run(command(&["up", "--timeout=20s"]), TURN_ON_WITHIN);
            let mut i = me.lock().unwrap();
            (i.starting, i.asked) = (false, None);
            if r == Err(Failed::TooSlow) {
                // Said until the list is asked for again.
                (i.state, i.asked) = (State::Stuck, Some(Instant::now()));
            }
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"BackendState":"Running","Self":{"HostName":"me","UserID":7},"Peer":{
        "a":{"UserID":7,"HostName":"Studio","DNSName":"studio.tail1.ts.net.","OS":"macOS","TailscaleIPs":["fd7a::5","100.64.0.5"],"Online":true},
        "b":{"HostName":"localhost","DNSName":"iphone.tail1.ts.net.","OS":"iOS","TailscaleIPs":["100.64.0.6"],"Online":true},
        "c":{"HostName":"Lab","DNSName":"lab.tail1.ts.net.","OS":"windows","TailscaleIPs":["100.64.0.7"],"Online":false},
        "d":{"HostName":"pi\u0007","DNSName":"pi.tail1.ts.net.","OS":"linux","TailscaleIPs":["100.64.0.8"],"Online":true},
        "e":{"HostName":"odd","OS":"macOS","TailscaleIPs":null,"Online":true}}}"#;

    #[test]
    fn one_odd_computer_does_not_hide_the_others() {
        let said = br#"{"BackendState":"Running","Self":{"UserID":7},"Peer":{
            "a":{"HostName":"","DNSName":"","OS":"","TailscaleIPs":[],"UserID":-1267035689129677961},
            "b":{"HostName":"broken","OS":"macOS","TailscaleIPs":["no address"],"UserID":7},
            "c":{"HostName":3},
            "d":{"HostName":"studio","DNSName":"studio.x.ts.net.","OS":"macOS","TailscaleIPs":["100.64.0.2"],"Online":true,"UserID":7}}}"#;
        assert!(matches!(parse(said), Some(State::On(all)) if all.len() == 1 && all[0].name == "studio" && all[0].mine));
    }

    #[test]
    fn lists_computers_online_first() {
        let Some(State::On(d)) = parse(JSON.as_bytes()) else { panic!() };
        let got: Vec<_> = d.iter().map(|d| (d.name.as_str(), d.ip.as_str(), d.protocol, d.online)).collect();
        assert_eq!(got, [("pi", "100.64.0.8", Protocol::Ssh, true), ("Studio", "100.64.0.5", Protocol::Vnc, true), ("Lab", "100.64.0.7", Protocol::Rdp, false)]);
        let mac = &d[1];
        let at = |host: &str, protocol| Session { host: host.into(), protocol, ..Session::default() };
        for host in ["studio.local", "STUDIO", "100.64.0.5", "studio.tail1.ts.net"] {
            assert!(mac.saved(&[at(host, Protocol::Vnc)]).is_some(), "{host}");
        }
        assert!(mac.saved(&[at("studio", Protocol::Ssh), at("other", Protocol::Vnc), at("", Protocol::Vnc)]).is_none());
        // Someone else's computer must not get a saved login because of its name.
        let pi = &d[0];
        assert!(!pi.mine && pi.saved(&[at("pi", Protocol::Ssh)]).is_none());
        assert_eq!((mac.session().host.as_str(), mac.session().port), ("100.64.0.5", 5900));
    }

    #[test]
    fn hostile_names_are_shown_safely() {
        let one = |name: &str| {
            let j = serde_json::json!({"BackendState":"Running","Self":{"UserID":1},"Peer":{"a":{
                "HostName": name, "DNSName": "box.t.ts.net.", "OS": "linux", "TailscaleIPs": ["100.64.0.9"], "UserID": 1}}});
            let Some(State::On(mut d)) = parse(j.to_string().as_bytes()) else { panic!() };
            d.remove(0)
        };
        assert_eq!(one("a\r\nb\u{202e}c\u{200b}").name, "abc");
        assert_eq!(one("\u{202e}\n ").name, "box", "nothing left to show");
        assert_eq!(one(&"x".repeat(10_000)).name.len(), 60);
        // The name never decides which saved login is used.
        let d = one("bank.example.com");
        assert!(!d.known_as.iter().any(|k| k.contains("bank")));
        assert_eq!(d.session().host, "100.64.0.9");
    }

    #[test]
    fn garbage_from_the_program_never_panics() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        for _ in 0..5000 {
            let mut b = JSON.as_bytes().to_vec();
            for _ in 0..rng.gen_range(1..6) {
                let at = rng.gen_range(0..b.len());
                match rng.gen_range(0..3) {
                    0 => b[at] = rng.gen(),
                    1 => b.truncate(at.max(1)),
                    _ => b.insert(at, b"{}[]\",:0\\"[rng.gen_range(0..9)]),
                }
            }
            let _ = parse(&b);
        }
    }

    /// A stand-in for a program that hangs.
    fn hangs() -> Option<Command> {
        #[cfg(windows)]
        let c = {
            let mut c = Command::new(crate::winsec::system32().join("ping.exe"));
            c.args(["-n", "30", "127.0.0.1"]);
            c
        };
        #[cfg(not(windows))]
        let c = {
            let mut c = Command::new("/bin/sleep");
            c.arg("30");
            c
        };
        Some(c)
    }

    #[test]
    fn a_program_that_hangs_does_not_stop_the_list() {
        let (t, ctx) = (Tailscale::default(), egui::Context::default());
        let began = Instant::now();
        let ask = |ask: fn() -> Option<Command>| {
            t.0.lock().unwrap().asked = None; // time for the next look
            t.state_with(&ctx, ask, Duration::from_millis(300));
            while t.0.lock().unwrap().busy {
                assert!(began.elapsed() < Duration::from_secs(20), "still waiting");
                std::thread::sleep(Duration::from_millis(10));
            }
            t.0.lock().unwrap().state.clone()
        };
        assert_eq!(ask(hangs), State::Stuck);
        assert_eq!(ask(hangs), State::Stuck, "it asks again");
        assert_eq!(ask(|| None), State::Absent, "and sees when that changes");
    }

    #[test]
    fn a_quick_program_is_heard() {
        #[cfg(windows)]
        let c = {
            let mut c = Command::new(crate::winsec::system32().join("cmd.exe"));
            c.args(["/c", "echo hello"]);
            c
        };
        #[cfg(not(windows))]
        let c = {
            let mut c = Command::new("/bin/echo");
            c.arg("hello");
            c
        };
        let said = run(Some(c), Duration::from_secs(20)).unwrap();
        assert_eq!(String::from_utf8_lossy(&said).trim(), "hello");
    }

    #[test]
    fn what_is_around_only_while_it_runs() {
        let j = |state: &str| format!(r#"{{"BackendState":"{state}","Self":{{"HostName":"me","OS":"windows","TailscaleIPs":["100.64.0.1","fd7a:115c:a1e0::1"]}},"Peer":null}}"#);
        let a = around_from(j("Running").as_bytes());
        assert_eq!((a.addresses.len(), a.computers.unwrap()[0].online), (2, true), "this computer is in the list too");
        assert_eq!(tailnet::computers(around_from(JSON.as_bytes()).computers.unwrap()).len(), 3);
        for off in [j("Stopped").as_bytes(), b""] {
            let a = around_from(off);
            assert!(a.addresses.is_empty() && a.computers.is_none());
        }
    }

    #[test]
    fn says_when_its_off() {
        assert_eq!(parse(br#"{"BackendState":"Stopped","Peer":null}"#), Some(State::Off));
        assert_eq!(parse(br#"{"BackendState":"NeedsLogin"}"#), Some(State::NeedsLogin));
        assert_eq!(parse(b"not json"), None);
    }
}

#[cfg(test)]
#[path = "tailscale_more_tests.rs"]
mod more_tests;
