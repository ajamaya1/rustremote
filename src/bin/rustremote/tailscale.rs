//! The computers on your Tailscale network, for the side panel. Asks the
//! Tailscale program that is already installed and signed in; nothing is
//! stored, and no account or key is needed.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use serde::Deserialize;

use crate::store::{Protocol, Session};

const REFRESH: Duration = Duration::from_secs(20);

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
    On(Vec<Device>),
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Status {
    #[serde(default)]
    backend_state: String,
    #[serde(default)]
    peer: Option<std::collections::HashMap<String, Peer>>,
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
    user: u64,
}

fn parse(json: &[u8]) -> Option<State> {
    let s: Status = serde_json::from_slice(json).ok()?;
    match s.backend_state.as_str() {
        "Running" => {}
        "NeedsLogin" | "NeedsMachineAuth" => return Some(State::NeedsLogin),
        _ => return Some(State::Off),
    }
    let me = s.this.user;
    let mut v: Vec<Device> = s.peer.unwrap_or_default().into_values().filter_map(|p| device(p, me)).collect();
    v.sort_by_key(|d| (!d.online, d.name.to_lowercase()));
    Some(State::On(v))
}

/// `None` for phones, TVs and anything else that can't be controlled.
fn device(p: Peer, me: u64) -> Option<Device> {
    let protocol = match p.os.to_ascii_lowercase().as_str() {
        "macos" => Protocol::Vnc,
        "windows" => Protocol::Rdp,
        "linux" | "freebsd" | "openbsd" => Protocol::Ssh,
        _ => return None,
    };
    let ips = p.ips.unwrap_or_default();
    let ip = ips.iter().find(|i| i.is_ipv4()).or(ips.first())?.to_string();
    let full = p.dns_name.trim_end_matches('.').to_lowercase();
    let short = full.split('.').next().unwrap_or("").to_string();
    let mut known_as: Vec<String> = ips.iter().map(|i| i.to_string()).collect();
    if !short.is_empty() {
        known_as.extend([format!("{short}.local"), full, short.clone()]);
    }
    let name: String = if p.host_name.is_empty() { short } else { p.host_name };
    let name = name.chars().filter(|c| !c.is_control()).take(60).collect();
    Some(Device { name, known_as, ip, protocol, online: p.online, mine: me != 0 && p.user == me })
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

fn run(args: &[&str]) -> Option<Vec<u8>> {
    let mut c = Command::new(program()?);
    c.args(args).stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c.output().ok().map(|o| o.stdout)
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
        let mut i = self.0.lock().unwrap();
        if !i.busy && i.asked.is_none_or(|t| t.elapsed() >= REFRESH) {
            i.busy = true;
            let (me, ctx) = (self.0.clone(), ctx.clone());
            std::thread::spawn(move || {
                let state = run(&["status", "--json"]).and_then(|o| parse(&o)).unwrap_or_default();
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
            run(&["up", "--timeout=20s"]);
            let mut i = me.lock().unwrap();
            (i.starting, i.asked) = (false, None);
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
    fn says_when_its_off() {
        assert_eq!(parse(br#"{"BackendState":"Stopped","Peer":null}"#), Some(State::Off));
        assert_eq!(parse(br#"{"BackendState":"NeedsLogin"}"#), Some(State::NeedsLogin));
        assert_eq!(parse(b"not json"), None);
    }
}
