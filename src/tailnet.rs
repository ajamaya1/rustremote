//! The computers on a Tailscale network: which ones are listed, in which
//! order, and how to connect to each. Every platform uses these same rules.
//!
//! Where the Tailscale program can be asked (Windows, Mac), that is where the
//! list comes from. An iPad app can't ask it, so [`Tailnet`] gets the list
//! from Tailscale's web API with a key the owner makes. The key only needs
//! "Devices > Core: Read" (`devices:core:read`), and every pass made from it
//! is limited to that, whatever else the key may do.
//!
//! The web request itself is left to [`Web`], so an Apple app uses Apple's own
//! URLSession: no second TLS library to ship and keep up to date, and the
//! device's proxy, VPN and certificate settings just work.

use std::net::IpAddr;
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use zeroize::{Zeroize, Zeroizing};

/// How to connect to a computer, guessed from its system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Vnc,
    Rdp,
    Ssh,
}

impl From<Kind> for crate::store::Protocol {
    fn from(k: Kind) -> Self {
        match k {
            Kind::Vnc => Self::Vnc,
            Kind::Rdp => Self::Rdp,
            Kind::Ssh => Self::Ssh,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Computer {
    pub name: String,
    /// Addresses and names that mean this computer, lower case. Only those
    /// Tailscale itself hands out, not the name a computer gives itself.
    pub known_as: Vec<String>,
    pub ip: String,
    pub kind: Kind,
    pub online: bool,
    /// Belongs to the same Tailscale user, not shared by someone else. Only
    /// then may a saved login be used for it.
    pub mine: bool,
}

/// What Tailscale says about one device, from the program or the web API.
#[derive(Default)]
pub struct Facts {
    pub host_name: String,
    pub dns_name: String,
    pub os: String,
    pub ips: Vec<IpAddr>,
    pub online: bool,
    pub mine: bool,
}

/// The computers that can be connected to, those online first, then by name and
/// address: the same order every time, however they arrive.
pub fn computers(all: impl IntoIterator<Item = Facts>) -> Vec<Computer> {
    let mut v: Vec<Computer> = all.into_iter().filter_map(computer).collect();
    v.sort_by_cached_key(|c| (!c.online, c.name.to_lowercase(), c.ip.parse::<IpAddr>().ok()));
    v
}

/// `None` for phones, TVs and anything else that can't be controlled.
fn computer(f: Facts) -> Option<Computer> {
    let kind = match f.os.to_ascii_lowercase().as_str() {
        "macos" => Kind::Vnc,
        "windows" => Kind::Rdp,
        "linux" | "freebsd" | "openbsd" => Kind::Ssh,
        _ => return None,
    };
    let ip = f.ips.iter().find(|i| i.is_ipv4()).or(f.ips.first())?.to_string();
    let full = f.dns_name.trim_end_matches('.').to_lowercase();
    let short = full.split('.').next().unwrap_or("").to_string();
    let mut known_as: Vec<String> = f.ips.iter().map(|i| i.to_string()).collect();
    if !short.is_empty() {
        known_as.extend([format!("{short}.local"), full, short.clone()]);
    }
    let name = [shown(&f.host_name), shown(&short)].into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| ip.clone());
    Some(Computer { name, known_as, ip, kind, online: f.online, mine: f.mine })
}

/// A computer can call itself anything: no line breaks, invisible characters or
/// ones that reverse the text around them, and not too long.
pub fn shown(name: &str) -> String {
    // Controls, direction marks, fillers, blanks and other things that draw nothing.
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e001f}' | '\u{e0080}'..='\u{e00ff}' | '\u{e01f0}'..='\u{e0fff}')
    };
    // These draw nothing by themselves but change their neighbours (Persian,
    // Hindi, emoji, flags): kept only where they can do that.
    let joiner = |c: char| matches!(c, '\u{200c}' | '\u{200d}');
    let selector = |c: char| matches!(c, '\u{180b}'..='\u{180d}' | '\u{180f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}');
    let tag = |c: char| matches!(c, '\u{e0020}'..='\u{e007f}');
    let plain = |c: char| !c.is_whitespace() && !joiner(c) && !selector(c) && !tag(c);
    let left: Vec<char> = name.chars().filter(|c| !hidden(*c)).collect();
    let mut out: Vec<char> = Vec::new();
    for (i, &c) in left.iter().enumerate() {
        let before = out.last().copied();
        let keep = if joiner(c) {
            // Not beside plain English letters, where it would only hide a difference.
            before.is_some_and(|b| !b.is_ascii() && !b.is_whitespace() && !joiner(b)) && left.get(i + 1).is_some_and(|&n| !n.is_ascii() && plain(n))
        } else if selector(c) {
            before.is_some_and(plain)
        } else if tag(c) {
            before.is_some_and(|b| b == '\u{1f3f4}' || tag(b))
        } else {
            true
        };
        if keep {
            out.push(c);
        }
    }
    out.into_iter().take(60).collect::<String>().trim_matches(|c: char| c.is_whitespace() || joiner(c)).to_string()
}

// ---------------------------------------------- "tailscale status --json"

/// What the Tailscale program says, and the device inside the iPad app too.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Status {
    #[serde(default)]
    backend_state: String,
    #[serde(default, deserialize_with = "readable")]
    peer: Vec<Peer>,
    #[serde(rename = "Self", default)]
    this: Peer,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct Peer {
    host_name: String,
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "OS")]
    os: String,
    #[serde(rename = "TailscaleIPs")]
    ips: Option<Vec<IpAddr>>,
    online: bool,
    #[serde(rename = "UserID")]
    user: i64,
}

/// The entries that make sense: an odd one doesn't hide all the others.
pub fn readable<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let all = Option::<std::collections::HashMap<String, serde_json::Value>>::deserialize(d)?;
    Ok(all.unwrap_or_default().into_values().filter_map(|v| serde_json::from_value(v).ok()).collect())
}

/// The state in Tailscale's own words ("Running", "NeedsLogin" and others), and
/// the computers. `None` if it makes no sense.
pub fn status(json: &[u8]) -> Option<(String, Vec<Computer>)> {
    let s: Status = serde_json::from_slice(json).ok()?;
    let me = s.this.user;
    let facts = s.peer.into_iter().map(|p| Facts {
        host_name: p.host_name,
        dns_name: p.dns_name,
        os: p.os,
        ips: p.ips.unwrap_or_default(),
        online: p.online,
        mine: me != 0 && p.user == me,
    });
    Some((s.backend_state, computers(facts)))
}

// ---------------------------------------------------------------- web API

/// The only two addresses ever asked.
const TOKEN_URL: &str = "https://api.tailscale.com/api/v2/oauth/token";
/// "-" is the network the key belongs to.
const DEVICES_URL: &str = "https://api.tailscale.com/api/v2/tailnet/-/devices";

/// The name to keep the key under in the vault (and nowhere else).
pub const VAULT_KEY: &str = "credential:tailscale-api";

const MAX_TOKEN: usize = 16 << 10;
const MAX_DEVICES: usize = 4 << 20;
/// More computers than this are not listed.
pub const MAX_COMPUTERS: usize = 1000;

/// How old the list gets before it is asked for again.
const REFRESH: Duration = Duration::from_secs(5 * 60);
/// The least time between two requests by hand.
const BY_HAND: Duration = Duration::from_secs(15);
/// After repeated failures the wait doubles up to this.
const LONGEST_WAIT: Duration = Duration::from_secs(60 * 60);

/// One request. Holds a secret in `post` or `bearer`: never log or store it.
pub struct Request<'a> {
    pub url: &'static str,
    /// Send a POST with this body (`application/x-www-form-urlencoded`);
    /// otherwise it is a GET.
    pub post: Option<&'a [u8]>,
    /// For the header `Authorization: Bearer ...`.
    pub bearer: Option<&'a str>,
    pub timeout: Duration,
}

/// Sends requests: URLSession on Apple devices, a fake server in tests.
///
/// It must check the server's certificate, must not follow redirects (hand back
/// the 3xx status instead), and must keep no cache, cookies or log: an
/// ephemeral URLSession whose delegate answers `nil` to redirects.
pub trait Web {
    /// Puts the body in `answer` as it arrives and returns the HTTP status, or
    /// `None` if there was no answer. Called off the main thread; may block.
    fn send(&mut self, request: &Request, answer: &mut Answer) -> Option<u16>;
}

/// The body of an answer, up to a fixed size. Wiped when dropped.
pub struct Answer {
    data: Zeroizing<Vec<u8>>,
    max: usize,
    too_big: bool,
}

impl Answer {
    fn new(max: usize) -> Self {
        // A small one never has to move, which would leave a copy behind.
        Self { data: Zeroizing::new(Vec::with_capacity(max.min(MAX_TOKEN))), max, too_big: false }
    }

    /// `false` when it gets too big: stop the download.
    pub fn add(&mut self, part: &[u8]) -> bool {
        self.too_big |= part.len() > self.max - self.data.len();
        if !self.too_big {
            self.data.extend_from_slice(part);
        }
        !self.too_big
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// No key in the vault, or the vault is locked.
    NoKey,
    /// An access key ("tskey-api-"), which can change the whole network.
    TooPowerful,
    /// Not a key at all.
    NotAKey,
    /// Tailscale turned the key down.
    Refused,
    /// The key works but may not read the device list.
    NotAllowed,
    /// Asked too often.
    Busy,
    Offline,
    /// An answer that makes no sense.
    Odd,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Problem::NoKey => "Add a Tailscale key to see your computers here.",
            Problem::TooPowerful => "This key can change your whole Tailscale network. Make a credential that can only read devices instead.",
            Problem::NotAKey => "This isn't a Tailscale client secret. It starts with \"tskey-client-\".",
            Problem::Refused => "Tailscale didn't accept the key. It may have been removed or have expired. Make a new one.",
            Problem::NotAllowed => "This key can't read your device list. Make one with Devices > Core set to Read.",
            Problem::Busy => "Tailscale is busy. The list will update later.",
            Problem::Offline => "Can't reach Tailscale. Check your internet connection.",
            Problem::Odd => "Tailscale sent something unexpected. The list will update later.",
        })
    }
}

impl std::error::Error for Problem {}

/// Checks a pasted key before it is saved. Returns the public half, the id.
pub fn check_key(key: &str) -> Result<&str, Problem> {
    if key.starts_with("tskey-api-") {
        return Err(Problem::TooPowerful);
    }
    let (id, secret) = key.strip_prefix("tskey-client-").and_then(|k| k.split_once('-')).ok_or(Problem::NotAKey)?;
    let plain = |s: &str| !s.is_empty() && s.len() <= 200 && s.bytes().all(|b| b.is_ascii_alphanumeric());
    if plain(id) && plain(secret) { Ok(id) } else { Err(Problem::NotAKey) }
}

/// The device list from the web API, and when to ask again. Keeps the pass
/// Tailscale gives out (good for an hour) in memory, but never the key.
/// Drop it when the vault locks or the key changes.
#[derive(Default)]
pub struct Tailnet {
    pass: Option<(Zeroizing<String>, SystemTime)>,
    list: Vec<Computer>,
    asked: Option<SystemTime>,
    failures: u32,
    problem: Option<Problem>,
}

impl Tailnet {
    /// The last list. After a problem it may be out of date.
    pub fn computers(&self) -> &[Computer] {
        &self.list
    }

    pub fn problem(&self) -> Option<Problem> {
        self.problem
    }

    /// Is it time to ask again? Check only while the list is on screen.
    pub fn due(&self, now: SystemTime) -> bool {
        // Asking again won't help until there is another key.
        if matches!(self.problem, Some(Problem::Refused | Problem::NotAllowed | Problem::TooPowerful | Problem::NotAKey)) {
            return false;
        }
        self.waited(now, REFRESH.saturating_mul(1 << self.failures.min(8)).min(LONGEST_WAIT))
    }

    // By the clock on the wall, which goes on while the device sleeps.
    fn waited(&self, now: SystemTime, wait: Duration) -> bool {
        self.asked.is_none_or(|t| now.duration_since(t).map_or(true, |d| d >= wait))
    }

    /// Asks Tailscale if it is time to, or if the user wants it now.
    ///
    /// `key` reads the key from the vault; called only when a new pass is
    /// needed. `own` are this device's own addresses: they say which computers
    /// are the user's, since the key belongs to the network and not to a person.
    pub fn refresh(&mut self, web: &mut dyn Web, key: impl FnOnce() -> Option<Zeroizing<String>>, own: &[IpAddr], now: SystemTime, by_hand: bool) {
        if !(self.due(now) || by_hand && self.waited(now, BY_HAND)) {
            return;
        }
        self.asked = Some(now);
        match self.ask(web, key, own, now) {
            Ok(list) => (self.list, self.problem, self.failures) = (list, None, 0),
            Err(p) => (self.problem, self.failures) = (Some(p), self.failures.saturating_add(1)),
        }
    }

    fn ask(&mut self, web: &mut dyn Web, key: impl FnOnce() -> Option<Zeroizing<String>>, own: &[IpAddr], now: SystemTime) -> Result<Vec<Computer>, Problem> {
        if let Some((pass, until)) = self.pass.take().filter(|(_, until)| *until > now) {
            let r = devices(web, &pass, own);
            // Withdrawn early: get another one below.
            if r != Err(Problem::Refused) {
                self.pass = Some((pass, until));
                return r;
            }
        }
        let (pass, good_for) = new_pass(web, &key().ok_or(Problem::NoKey)?)?;
        let r = devices(web, &pass, own);
        self.pass = Some((pass, now + good_for));
        r
    }
}

fn send(web: &mut dyn Web, request: &Request, max: usize) -> Result<(u16, Answer), Problem> {
    let mut answer = Answer::new(max);
    let status = web.send(request, &mut answer).ok_or(Problem::Offline)?;
    if answer.too_big {
        return Err(Problem::Odd);
    }
    Ok((status, answer))
}

const TIMEOUT: Duration = Duration::from_secs(20);

/// Trades the key for a pass that can only read the device list.
fn new_pass(web: &mut dyn Web, key: &str) -> Result<(Zeroizing<String>, Duration), Problem> {
    #[derive(Deserialize)]
    struct Token<'a> {
        // Borrowed, so no other copy is made.
        access_token: &'a str,
        #[serde(default)]
        expires_in: u64,
    }
    let id = check_key(key)?;
    let parts = ["grant_type=client_credentials&scope=devices%3Acore%3Aread&client_id=", id, "&client_secret=", key];
    let mut body = Zeroizing::new(Vec::with_capacity(parts.iter().map(|p| p.len()).sum()));
    parts.iter().for_each(|p| body.extend_from_slice(p.as_bytes()));
    let (status, answer) = send(web, &Request { url: TOKEN_URL, post: Some(&body), bearer: None, timeout: TIMEOUT }, MAX_TOKEN)?;
    body.zeroize();
    match status {
        200 => {}
        400 | 401 => return Err(Problem::Refused),
        403 => return Err(Problem::NotAllowed),
        429 => return Err(Problem::Busy),
        _ => return Err(Problem::Odd),
    }
    let t: Token = serde_json::from_slice(&answer.data).map_err(|_| Problem::Odd)?;
    // It goes in a header: nothing that could end the line.
    if t.access_token.is_empty() || !t.access_token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Problem::Odd);
    }
    Ok((Zeroizing::new(t.access_token.to_string()), Duration::from_secs(t.expires_in.min(3600).saturating_sub(60))))
}

fn devices(web: &mut dyn Web, pass: &str, own: &[IpAddr]) -> Result<Vec<Computer>, Problem> {
    let (status, answer) = send(web, &Request { url: DEVICES_URL, post: None, bearer: Some(pass), timeout: TIMEOUT }, MAX_DEVICES)?;
    match status {
        200 => parse(&answer.data, own).ok_or(Problem::Odd),
        401 => Err(Problem::Refused),
        403 => Err(Problem::NotAllowed),
        429 => Err(Problem::Busy),
        _ => Err(Problem::Odd),
    }
}

#[derive(Deserialize)]
struct List {
    devices: Vec<Device>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Device {
    addresses: Option<Vec<String>>,
    name: Option<String>,
    hostname: Option<String>,
    os: Option<String>,
    user: Option<String>,
    tags: Option<Vec<String>>,
    connected_to_control: Option<bool>,
    is_external: Option<bool>,
    authorized: Option<bool>,
}

impl Device {
    fn ips(&self) -> impl Iterator<Item = IpAddr> + '_ {
        self.addresses.iter().flatten().filter_map(|a| a.parse().ok()).filter(|i| from_tailscale(*i)).take(8)
    }

    /// The person it belongs to; a tagged or shared one isn't the user's.
    fn owner(&self) -> Option<&str> {
        let personal = self.is_external != Some(true) && self.tags.as_ref().is_none_or(|t| t.is_empty());
        self.user.as_deref().filter(|u| personal && !u.is_empty())
    }
}

fn parse(json: &[u8], own: &[IpAddr]) -> Option<Vec<Computer>> {
    let all: List = serde_json::from_slice(json).ok()?;
    // Mobile networks also hand out 100.x addresses, so only Tailscale's own
    // IPv6 range says for certain which device this is.
    let this = all.devices.iter().position(|d| d.ips().any(|i| i.is_ipv6() && own.contains(&i)));
    let me = this.and_then(|n| all.devices[n].owner());
    let facts = all.devices.iter().enumerate().filter(|(n, d)| Some(*n) != this && (d.authorized != Some(false) || d.is_external == Some(true)));
    let mut v = computers(facts.map(|(_, d)| Facts {
        host_name: d.hostname.clone().unwrap_or_default(),
        dns_name: d.name.clone().unwrap_or_default(),
        os: d.os.clone().unwrap_or_default(),
        ips: d.ips().collect(),
        online: d.connected_to_control == Some(true),
        mine: me.is_some() && d.owner() == me,
    }));
    v.truncate(MAX_COMPUTERS);
    Some(v)
}

/// 100.64.0.0/10 or fd7a:115c:a1e0::/48.
fn from_tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64,
        IpAddr::V6(a) => a.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "tskey-client-kFAKECNTRL-notarealsecret";
    const TOKEN: &str = r#"{"access_token":"tskey-api-fake","token_type":"Bearer","expires_in":3600,"scope":"devices:core:read"}"#;
    const DEVICES: &str = r#"{"devices":[
        {"addresses":["100.64.0.1","fd7a:115c:a1e0::1"],"name":"tablet.tail1.ts.net","hostname":"tablet","os":"iOS","user":"me@example.com","connectedToControl":true,"authorized":true},
        {"addresses":["fd7a:115c:a1e0::5","100.64.0.5"],"name":"studio.tail1.ts.net","hostname":"Studio","os":"macOS","user":"me@example.com","connectedToControl":true,"authorized":true,"isExternal":false,"clientVersion":"1"},
        {"addresses":["100.64.0.7"],"name":"lab.tail1.ts.net","hostname":"Lab","os":"windows","user":"me@example.com","connectedToControl":false,"lastSeen":"2026-01-01T00:00:00Z","authorized":true},
        {"addresses":["100.64.0.8"],"name":"pi.tail1.ts.net","hostname":"pi\u0007","os":"linux","user":"me@example.com","tags":["tag:server"],"connectedToControl":true,"authorized":true},
        {"addresses":["100.64.0.9"],"name":"theirs.tail2.ts.net","hostname":"theirs","os":"windows","user":"me@example.com","connectedToControl":true,"isExternal":true},
        {"addresses":["100.64.0.10"],"name":"new.tail1.ts.net","hostname":"new","os":"linux","user":"me@example.com","connectedToControl":true,"authorized":false},
        {"addresses":["203.0.113.5"],"name":"odd.tail1.ts.net","hostname":"odd","os":"linux","user":"me@example.com","connectedToControl":true}]}"#;

    /// Tailscale's server, as far as this file can tell.
    #[derive(Default)]
    struct Fake {
        answers: std::collections::VecDeque<(u16, Vec<u8>)>,
        /// What was asked: address, body, pass.
        seen: Vec<(String, String, String)>,
    }

    impl Fake {
        fn new(answers: &[(u16, &str)]) -> Self {
            Self { answers: answers.iter().map(|(s, b)| (*s, b.as_bytes().to_vec())).collect(), seen: vec![] }
        }
    }

    impl Web for Fake {
        fn send(&mut self, r: &Request, answer: &mut Answer) -> Option<u16> {
            self.seen.push((r.url.into(), String::from_utf8(r.post.unwrap_or_default().to_vec()).unwrap(), r.bearer.unwrap_or_default().into()));
            let (status, body) = self.answers.pop_front()?;
            let _ = body.chunks(1000).all(|c| answer.add(c));
            Some(status)
        }
    }

    fn key() -> Option<Zeroizing<String>> {
        Some(Zeroizing::new(KEY.into()))
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + secs)
    }

    fn own() -> Vec<IpAddr> {
        vec!["192.168.1.2".parse().unwrap(), "fd7a:115c:a1e0::1".parse().unwrap()]
    }

    #[test]
    fn lists_the_same_computers_as_the_desktop() {
        let mut web = Fake::new(&[(200, TOKEN), (200, DEVICES)]);
        let mut t = Tailnet::default();
        t.refresh(&mut web, key, &own(), at(0), false);
        assert_eq!(t.problem(), None);
        let got: Vec<_> = t.computers().iter().map(|c| (c.name.as_str(), c.ip.as_str(), c.kind, c.online, c.mine)).collect();
        assert_eq!(
            got,
            [
                ("pi", "100.64.0.8", Kind::Ssh, true, false),
                ("Studio", "100.64.0.5", Kind::Vnc, true, true),
                ("theirs", "100.64.0.9", Kind::Rdp, true, false),
                ("Lab", "100.64.0.7", Kind::Rdp, false, true),
            ]
        );
        assert!(["studio", "studio.local", "studio.tail1.ts.net", "100.64.0.5"].iter().all(|n| t.computers()[1].known_as.contains(&n.to_string())));
        // Only the two addresses, the key only to the first, and read-only.
        assert_eq!(web.seen.len(), 2);
        assert_eq!(web.seen[0].0, TOKEN_URL);
        assert_eq!(web.seen[0].1, format!("grant_type=client_credentials&scope=devices%3Acore%3Aread&client_id=kFAKECNTRL&client_secret={KEY}"));
        assert_eq!(web.seen[1], (DEVICES_URL.to_string(), String::new(), "tskey-api-fake".to_string()));
        assert!([TOKEN_URL, DEVICES_URL].iter().all(|u| u.starts_with("https://api.tailscale.com/")));
    }

    #[test]
    fn one_odd_computer_does_not_hide_the_others() {
        let said = br#"{"BackendState":"Running","Self":{"UserID":7},"Peer":{
            "a":{"HostName":"","DNSName":"","OS":"","TailscaleIPs":[],"UserID":-1267035689129677961},
            "b":{"HostName":"broken","OS":"macOS","TailscaleIPs":["no address"],"UserID":7},
            "c":{"HostName":3},
            "d":{"HostName":"studio","DNSName":"studio.x.ts.net.","OS":"macOS","TailscaleIPs":["100.64.0.2"],"Online":true,"UserID":7}}}"#;
        let (state, all) = status(said).unwrap();
        assert_eq!((state.as_str(), all.len(), all[0].name.as_str(), all[0].mine), ("Running", 1, "studio", true));
        assert!(status(br#"{"BackendState":"Running","Self":{"UserID":7},"Peer":null}"#).unwrap().1.is_empty());
    }

    #[test]
    fn names_nobody_can_see_are_not_kept() {
        for blank in ["\u{3164}", "\u{ffa0}\u{115f}\u{1160}", "\u{2800}\u{2800}", "\u{200d}\u{200c}\u{200b}", "\u{fe0f}\u{34f}\u{17b5}", " \u{3000}\u{180e} ", "\u{e0041}\u{e007f}", "\u{1d173}\u{fff0}"] {
            assert_eq!(shown(blank), "", "{blank:?}");
        }
        for (given, want) in [
            ("lab\u{3164}", "lab"),
            ("la\u{200d}b\u{200c}", "lab"),
            ("\u{200c}می\u{200c}شود\u{200c}", "می\u{200c}شود"),
            ("क\u{94d}\u{200d}ष", "क\u{94d}\u{200d}ष"),
            ("\u{1f469}\u{200d}\u{1f4bb} PC", "\u{1f469}\u{200d}\u{1f4bb} PC"),
            ("\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}", "\u{1f3f3}\u{fe0f}\u{200d}\u{1f308}"),
            ("\u{1f3f4}\u{e0067}\u{e0062}\u{e007f}", "\u{1f3f4}\u{e0067}\u{e0062}\u{e007f}"),
            ("می \u{200c} شود", "می  شود"),
        ] {
            assert_eq!(shown(given), want, "{given:?}");
        }
        // Cut off after a joiner: it goes too.
        let long = format!("{}\u{200c}ی", "م".repeat(59));
        assert_eq!(shown(&long), "م".repeat(59));
        // Nothing left to see: the name from Tailscale is used.
        let f = Facts { host_name: "\u{3164}".into(), dns_name: "box.t.ts.net.".into(), os: "linux".into(), ips: vec!["100.64.0.9".parse().unwrap()], ..Facts::default() };
        assert_eq!(computers([f])[0].name, "box");
    }

    #[test]
    fn the_order_does_not_depend_on_how_they_arrive() {
        let facts = |ip: &str, name: &str, online| Facts { host_name: name.into(), os: "linux".into(), ips: vec![ip.parse().unwrap()], online, ..Facts::default() };
        let all = [("100.64.0.10", "ubuntu", true), ("100.64.0.9", "Ubuntu", true), ("100.64.0.2", "ubuntu", false), ("100.64.0.30", "alpha", true)];
        let want = ["100.64.0.30", "100.64.0.9", "100.64.0.10", "100.64.0.2"];
        for first in 0..all.len() {
            let mut turned = all.to_vec();
            turned.rotate_left(first);
            for list in [turned.clone(), turned.into_iter().rev().collect()] {
                let got: Vec<_> = computers(list.into_iter().map(|(ip, n, on)| facts(ip, n, on))).into_iter().map(|c| c.ip).collect();
                assert_eq!(got, want);
            }
        }
    }

    #[test]
    fn without_knowing_this_device_nothing_is_the_users() {
        // A mobile network's 100.x address may be the same as someone's.
        for own in [vec![], vec!["100.64.0.5".parse().unwrap()]] {
            let v = parse(DEVICES.as_bytes(), &own).unwrap();
            assert!(v.len() == 4 && v.iter().all(|c| !c.mine));
        }
    }

    #[test]
    fn asks_sparingly() {
        let mut web = Fake::new(&[(200, TOKEN), (200, DEVICES), (200, DEVICES), (200, DEVICES), (200, TOKEN), (200, DEVICES)]);
        let mut t = Tailnet::default();
        let mut go = |secs, by_hand| {
            t.refresh(&mut web, key, &own(), at(secs), by_hand);
            assert_eq!(t.problem(), None);
            web.seen.len()
        };
        assert_eq!(go(0, false), 2);
        assert_eq!(go(299, false), 2);
        assert_eq!(go(10, true), 2, "a second click does nothing");
        assert_eq!(go(20, true), 3, "same pass");
        assert_eq!(go(320, false), 4);
        assert_eq!(go(3600, false), 6, "a new pass before the old one runs out");
    }

    #[test]
    fn waits_longer_after_each_failure() {
        let mut web = Fake::new(&[(429, "{}"), (500, "")]);
        let mut t = Tailnet::default();
        t.refresh(&mut web, key, &[], at(0), false);
        assert_eq!(t.problem(), Some(Problem::Busy));
        assert!(!t.due(at(599)) && t.due(at(600)));
        t.refresh(&mut web, key, &[], at(600), false);
        assert_eq!(t.problem(), Some(Problem::Odd));
        assert!(!t.due(at(1799)) && t.due(at(1800)));
        for n in 1..60 {
            t.refresh(&mut web, key, &[], at(n * 10_000), false);
            assert_eq!(t.problem(), Some(Problem::Offline));
        }
        assert!(!t.due(at(590_000 + 3599)) && t.due(at(590_000 + 3600)));
        assert!(t.due(at(0)), "the clock was set back");
    }

    #[test]
    fn a_problem_keeps_the_last_list() {
        let mut web = Fake::new(&[(200, TOKEN), (200, DEVICES)]);
        let mut t = Tailnet::default();
        t.refresh(&mut web, key, &[], at(0), false);
        t.refresh(&mut web, key, &[], at(300), false);
        assert_eq!((t.problem(), t.computers().len()), (Some(Problem::Offline), 4));
    }

    #[test]
    fn a_refused_key_is_not_tried_over_and_over() {
        for (answers, want) in [
            (vec![(401, "{}")], Problem::Refused),
            (vec![(400, "{}")], Problem::Refused),
            (vec![(200, TOKEN), (403, "{}")], Problem::NotAllowed),
        ] {
            let mut web = Fake::new(&answers);
            let mut t = Tailnet::default();
            t.refresh(&mut web, key, &[], at(0), false);
            assert_eq!(t.problem(), Some(want));
            assert!(!t.due(at(1_000_000)));
        }
    }

    #[test]
    fn a_withdrawn_pass_is_replaced_once() {
        let mut web = Fake::new(&[(200, TOKEN), (200, DEVICES), (401, ""), (200, TOKEN), (401, "")]);
        let mut t = Tailnet::default();
        t.refresh(&mut web, key, &[], at(0), false);
        t.refresh(&mut web, key, &[], at(300), false);
        assert_eq!((web.seen.len(), t.problem()), (5, Some(Problem::Refused)));
    }

    #[test]
    fn a_locked_vault_sends_nothing() {
        let mut web = Fake::default();
        let mut t = Tailnet::default();
        t.refresh(&mut web, || None, &[], at(0), false);
        assert_eq!((web.seen.len(), t.problem()), (0, Some(Problem::NoKey)));
    }

    #[test]
    fn only_a_client_secret_is_accepted() {
        assert_eq!(check_key(KEY), Ok("kFAKECNTRL"));
        assert_eq!(check_key("tskey-api-kFAKECNTRL-x"), Err(Problem::TooPowerful));
        for bad in ["", "hello", "tskey-client-", "tskey-client-a", "tskey-client-a-", "tskey-client-a-b&scope=all", "tskey-client-a-b\r\n", "tskey-auth-a-b"] {
            assert_eq!(check_key(bad), Err(Problem::NotAKey), "{bad:?}");
            let mut web = Fake::default();
            assert!(new_pass(&mut web, bad).is_err() && web.seen.is_empty());
        }
    }

    #[test]
    fn odd_answers_are_refused() {
        let big = format!("{{\"devices\":[]{}}}", " ".repeat(MAX_DEVICES));
        let long = format!("{{\"access_token\":\"{}\"}}", "x".repeat(MAX_TOKEN));
        for answers in [
            vec![(200, long.as_str())],
            vec![(200, r#"{"access_token":"a\nb"}"#)],
            vec![(200, r#"{"access_token":"a b"}"#)],
            vec![(200, r#"{"access_token":""}"#)],
            vec![(200, "<html>")],
            vec![(302, TOKEN)],
            vec![(200, TOKEN), (200, big.as_str())],
            vec![(200, TOKEN), (302, DEVICES)],
            vec![(200, TOKEN), (200, "[]")],
        ] {
            let mut web = Fake::new(&answers);
            let mut t = Tailnet::default();
            t.refresh(&mut web, key, &own(), at(0), false);
            assert!(t.problem() == Some(Problem::Odd) && t.computers().is_empty() && web.seen.len() == answers.len());
        }
    }

    #[test]
    fn a_huge_network_is_cut_off_after_those_online() {
        let one = |n: usize| serde_json::json!({"addresses": [format!("100.64.{}.{}", n / 250, n % 250)], "hostname": format!("h{n}"), "os": "linux", "connectedToControl": n >= 1500});
        let j = serde_json::json!({"devices": (0..2000).map(one).collect::<Vec<_>>()}).to_string();
        let v = parse(j.as_bytes(), &[]).unwrap();
        assert_eq!((v.len(), v.iter().filter(|c| c.online).count()), (MAX_COMPUTERS, 500));
    }

    #[test]
    fn garbage_never_panics() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(2);
        for _ in 0..5000 {
            let mut b = DEVICES.as_bytes().to_vec();
            for _ in 0..rng.gen_range(1..6) {
                let at = rng.gen_range(0..b.len());
                match rng.gen_range(0..3) {
                    0 => b[at] = rng.gen(),
                    1 => b.truncate(at.max(1)),
                    _ => b.insert(at, b"{}[]\",:0\\"[rng.gen_range(0..9)]),
                }
            }
            let _ = parse(&b, &own());
        }
    }
}
