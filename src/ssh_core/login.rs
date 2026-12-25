//! Getting to one machine and logging in there: the network connection, the
//! algorithms, the check of the server's key, and the login itself.

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::client::{self, AuthResult, ChannelOpenHandle, DisconnectReason, GexParams, Handle, KeyboardInteractiveAuthResponse as Asked, Msg, Session};
use russh::keys::{decode_secret_key, Algorithm, EcdsaCurve, HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{cipher, compression, kex, mac, Channel, ChannelId, ChannelOpenFailure, MethodKind, Preferred, SshId};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use super::forward::{Incoming, RemotePorts};
use super::known_hosts::{self, Known};
use super::{lock, Answer, Fail, Key, Options, Problem, Question, Shared, Timing};

/// Wrong answers before giving up, as with ssh.
const TRIES: u32 = 3;
/// Limits on what a server may ask and show while logging in.
const MAX_ROUNDS: u32 = 20;
const MAX_PROMPTS: usize = 10;
const MAX_PROMPT: usize = 1000;
const MAX_BANNER: usize = 16 * 1024;
const MAX_KEY_FILE: u64 = 64 * 1024;

/// One machine on the way, or the server itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Hop {
    pub user: String,
    pub host: String,
    pub port: u16,
}

/// "user@bastion:22,other": the machines to go through, in order.
pub fn parse_jump(list: &str, user: &str) -> Option<Vec<Hop>> {
    let one = |hop: &str| {
        let (user, at) = hop.trim().rsplit_once('@').unwrap_or((user, hop.trim()));
        let (host, port) = match at.strip_prefix('[') {
            Some(rest) => {
                let (host, port) = rest.split_once(']')?;
                (host, if port.is_empty() { None } else { Some(port.strip_prefix(':')?) })
            }
            // More than one colon is an IPv6 address without a port.
            None if at.matches(':').count() == 1 => at.split_once(':').map(|(h, p)| (h, Some(p)))?,
            None => (at, None),
        };
        let port = port.map_or(Some(22), |p| p.parse().ok().filter(|p| *p != 0))?;
        (!host.is_empty() && !user.is_empty()).then(|| Hop { user: user.into(), host: host.into(), port })
    };
    if list.trim().is_empty() {
        return Some(Vec::new());
    }
    list.split(',').map(one).collect()
}

pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

/// Opens the network connection, trying the host's addresses in turn.
pub async fn dial(host: &str, port: u16, limit: Duration, keepalive: bool) -> Result<TcpStream, Problem> {
    if let Some(r) = through(host, port, limit, false).await {
        return r;
    }
    let addresses: Vec<_> = match tokio::time::timeout(limit, tokio::net::lookup_host((host, port))).await {
        Ok(Ok(a)) => a.collect(),
        _ => return through(host, port, limit, true).await.unwrap_or(Err(Problem::Dns)),
    };
    let mut problem = Problem::Dns;
    for (i, a) in addresses.iter().enumerate() {
        // Don't spend the whole time on the first of several addresses.
        let limit = if i + 1 < addresses.len() { limit / 3 } else { limit };
        problem = match tokio::time::timeout(limit, TcpStream::connect(a)).await {
            Ok(Ok(sock)) => {
                let _ = sock.set_nodelay(true);
                if keepalive {
                    let _ = socket2::SockRef::from(&sock).set_keepalive(true);
                }
                return Ok(sock);
            }
            Ok(Err(e)) => no_connection(&e),
            Err(_) => Problem::Timeout,
        };
    }
    Err(problem)
}

fn no_connection(e: &std::io::Error) -> Problem {
    match e.kind() {
        std::io::ErrorKind::ConnectionRefused => Problem::Refused,
        std::io::ErrorKind::TimedOut => Problem::Timeout,
        _ => Problem::Unreachable,
    }
}

/// Through the Tailscale device inside the iPad app, if this is a case for it.
async fn through(host: &str, port: u16, limit: Duration, any_name: bool) -> Option<Result<TcpStream, Problem>> {
    let host = host.to_string();
    let made = tokio::task::spawn_blocking(move || rustremote::via::connect(&host, port, limit, any_name)).await.ok()??;
    let ready = made.and_then(|s| {
        s.set_nonblocking(true)?;
        TcpStream::from_std(s)
    });
    Some(ready.map_err(|e| no_connection(&e)))
}

/// What to offer the server. Without `legacy` nothing that uses SHA-1; DSA,
/// 3DES and the 1024-bit key exchange aren't there at all. `known` are the
/// kinds of key accepted from this server before.
fn algorithms(legacy: bool, compress: bool, known: &[Algorithm]) -> Preferred {
    let mut kexes = vec![
        kex::MLKEM768X25519_SHA256,
        kex::CURVE25519,
        kex::CURVE25519_PRE_RFC_8731,
        kex::ECDH_SHA2_NISTP256,
        kex::ECDH_SHA2_NISTP384,
        kex::ECDH_SHA2_NISTP521,
        kex::DH_GEX_SHA256,
        kex::DH_G16_SHA512,
        kex::DH_G14_SHA256,
    ];
    let mut keys = vec![
        Algorithm::Ed25519,
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 },
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP384 },
        Algorithm::Ecdsa { curve: EcdsaCurve::NistP521 },
        Algorithm::Rsa { hash: Some(HashAlg::Sha512) },
        Algorithm::Rsa { hash: Some(HashAlg::Sha256) },
    ];
    let mut macs = vec![mac::HMAC_SHA512_ETM, mac::HMAC_SHA256_ETM, mac::HMAC_SHA512, mac::HMAC_SHA256];
    if legacy {
        kexes.extend([kex::DH_GEX_SHA1, kex::DH_G14_SHA1]);
        keys.push(Algorithm::Rsa { hash: None });
        macs.extend([mac::HMAC_SHA1_ETM, mac::HMAC_SHA1]);
    }
    // Not algorithms: they announce features, one of them the "strict" mode
    // that stops the Terrapin attack.
    kexes.extend([kex::EXTENSION_SUPPORT_AS_CLIENT, kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT]);
    let rsa = |k: &Algorithm| matches!(k, Algorithm::Rsa { .. });
    let is_known = |k: &Algorithm| known.iter().any(|a| a == k || rsa(a) && rsa(k));
    keys.sort_by_key(|k| !is_known(k)); // keeps the order otherwise
    Preferred {
        kex: Cow::Owned(kexes),
        key: Cow::Owned(keys),
        host_key_certificates: Cow::Borrowed(&[]),
        cipher: Cow::Borrowed(&[
            cipher::AES_256_GCM,
            cipher::AES_128_GCM,
            cipher::CHACHA20_POLY1305,
            cipher::AES_256_CTR,
            cipher::AES_192_CTR,
            cipher::AES_128_CTR,
        ]),
        mac: Cow::Owned(macs),
        // The kind that only starts after the login.
        compression: Cow::Borrowed(if compress { &[compression::ZLIB_LEGACY, compression::NONE] } else { &[compression::NONE] }),
    }
}

/// What russh tells us about one connection.
pub struct Client {
    sh: Arc<Shared>,
    known_hosts: PathBuf,
    /// The server's name in the list of known servers.
    name: String,
    news: News,
    ports: RemotePorts,
    incoming: mpsc::Sender<Incoming>,
    banner_left: usize,
}

/// Why the connection ended, and why a machine behind it wasn't reached.
#[derive(Clone, Default)]
pub struct News {
    pub ended: Arc<Mutex<Option<Fail>>>,
    refusal: Arc<Mutex<String>>,
}

impl client::Handler for Client {
    type Error = Fail;

    async fn check_server_key(&mut self, presented: &PublicKeyOrCertificate) -> Result<bool, Fail> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else { return Ok(false) };
        // As ssh: smaller ones can be broken.
        if key.key_data().rsa().is_some_and(|k| k.key_size() < 1024) {
            return Ok(false);
        }
        let unreadable = |e| Fail::Text(format!("the list of known servers can't be read: {e}"));
        match known_hosts::check(&self.known_hosts, &self.name, key).map_err(unreadable)? {
            Known::Yes => return Ok(true),
            Known::Changed => return Err(Problem::HostKeyChanged.into()),
            Known::New => {}
        }
        let question = Question::HostKey {
            server: self.name.clone(),
            kind: key.algorithm().as_str().to_string(),
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        };
        if !matches!(self.sh.ask(question).await, Answer::Yes) {
            return Ok(false);
        }
        match known_hosts::add(&self.known_hosts, &self.name, key) {
            Ok(Known::Changed) => Err(Problem::HostKeyChanged.into()),
            Ok(_) => Ok(true),
            Err(e) => {
                self.sh.notice(&format!("The server's key couldn't be saved, so you'll be asked again: {e}"));
                Ok(true)
            }
        }
    }

    async fn auth_banner(&mut self, banner: &str, _: &mut Session) -> Result<(), Fail> {
        let text = clean(banner, self.banner_left);
        self.banner_left -= text.len().min(self.banner_left);
        self.sh.print(&text.replace('\n', "\r\n"));
        Ok(())
    }

    async fn channel_open_failure(&mut self, _: ChannelId, _: ChannelOpenFailure, why: &str, _: &str, _: &mut Session) -> Result<(), Fail> {
        *lock(&self.news.refusal) = clean(why, MAX_PROMPT).to_lowercase();
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<Msg>,
        address: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Fail> {
        if let Some(f) = self.ports.find(address, port) {
            // Full: dropping it turns the connection down.
            let _ = self.incoming.try_send(Incoming { channel, reply, to: f.to });
        }
        Ok(())
    }

    async fn disconnected(&mut self, reason: DisconnectReason<Fail>) -> Result<(), Fail> {
        let why = match reason {
            DisconnectReason::ReceivedDisconnect(info) if info.message.to_lowercase().contains("too many authentication failures") => Problem::Auth.into(),
            DisconnectReason::ReceivedDisconnect(_) => Problem::Lost.into(),
            DisconnectReason::Error(e) => e,
        };
        lock(&self.news.ended).get_or_insert(why);
        Ok(())
    }
}

/// Text from a server, without control codes and not longer than `max` bytes.
fn clean(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t')) {
        if out.len() + c.len_utf8() > max {
            break;
        }
        out.push(c);
    }
    out
}

/// A connection to one machine, logged in once `log_in` returns.
pub struct Link {
    pub handle: Handle<Client>,
    pub news: News,
    pub ports: RemotePorts,
    pub incoming: mpsc::Receiver<Incoming>,
}

impl Link {
    /// Makes the encrypted connection and checks the server's key.
    pub async fn open(sh: &Arc<Shared>, opt: &Options, hop: &Hop, legacy: bool, timing: Timing, stream: Box<dyn Stream>) -> Result<Link, Fail> {
        let name = known_hosts::name(&hop.host, hop.port);
        let known = known_hosts::algorithms(&opt.known_hosts, &name);
        let mut config = client::Config::default();
        config.client_id = SshId::Standard(format!("SSH-2.0-{}_{}", rustremote::NAME, env!("CARGO_PKG_VERSION")).into());
        config.preferred = algorithms(legacy, opt.compression, &known);
        config.gex = GexParams::new(2048, 4096, 8192)?;
        config.max_channels = 256;
        if opt.keepalive {
            // Notice a dead link within ~1 minute and keep carrier NAT mappings open.
            config.keepalive_interval = Some(timing.keepalive);
            config.keepalive_max = 4;
        }
        let (news, ports) = (News::default(), RemotePorts::default());
        let (tx, incoming) = mpsc::channel(32);
        let client = Client {
            sh: sh.clone(),
            known_hosts: opt.known_hosts.clone(),
            name,
            news: news.clone(),
            ports: ports.clone(),
            incoming: tx,
            banner_left: MAX_BANNER,
        };
        let connecting = client::connect_stream(Arc::new(config), stream, client);
        let handle = sh.patiently(timing.connect, connecting).await.ok_or(Problem::Timeout)??;
        Ok(Link { handle, news, ports, incoming })
    }

    /// Opens a connection from this machine to the next one.
    pub async fn onward(&self, to: &Hop, limit: Duration) -> Result<Box<dyn Stream>, Fail> {
        lock(&self.news.refusal).clear();
        let opening = self.handle.channel_open_direct_tcpip(to.host.clone(), to.port.into(), "127.0.0.1", 0);
        match tokio::time::timeout(limit, opening).await {
            Err(_) => Err(Problem::Timeout.into()),
            Ok(Ok(channel)) => Ok(Box::new(channel.into_stream())),
            Ok(Err(russh::Error::ChannelOpenFailure(_))) => {
                let why = lock(&self.news.refusal).clone();
                Err(if why.contains("refused") {
                    Problem::Refused
                } else if why.contains("timed out") {
                    Problem::Timeout
                } else if why.contains("resol") || why.contains("not known") {
                    Problem::Dns
                } else {
                    Problem::Unreachable
                }
                .into())
            }
            Ok(Err(e)) => Err(e.into()),
        }
    }

    /// The reason the connection ended; `other` if there is none.
    pub fn why(&self, other: Problem) -> Fail {
        lock(&self.news.ended).clone().unwrap_or(other.into())
    }
}

/// The session's key, read and unlocked at most once.
pub enum KeyState {
    NotRead,
    Ready(Arc<PrivateKey>),
    None,
}

impl KeyState {
    async fn get(&mut self, sh: &Shared, key: &Option<Key>) -> Option<Arc<PrivateKey>> {
        if let KeyState::NotRead = self {
            *self = match key {
                None => KeyState::None,
                Some(k) => match load_key(sh, k).await {
                    Ok(k) => KeyState::Ready(Arc::new(k)),
                    Err(why) => {
                        // As ssh does: go on without it.
                        sh.notice(&format!("The key wasn't used: {why}."));
                        KeyState::None
                    }
                },
            };
        }
        match self {
            KeyState::Ready(k) => Some(k.clone()),
            _ => None,
        }
    }
}

async fn load_key(sh: &Shared, key: &Key) -> Result<PrivateKey, String> {
    let text = match key {
        Key::Text(t) => t.clone(),
        Key::File(path) => {
            let size = std::fs::metadata(path).map_err(|e| format!("the file can't be read ({e})"))?.len();
            if size > MAX_KEY_FILE {
                return Err("the file is too big to be a key".into());
            }
            Zeroizing::new(std::fs::read_to_string(path).map_err(|e| format!("the file can't be read ({e})"))?)
        }
    };
    let locked = match decode_secret_key(&text, None) {
        Ok(k) => return Ok(k),
        Err(russh::keys::Error::KeyIsEncrypted) => true,
        Err(_) if text.trim_start().starts_with("PuTTY-") => !text.contains("Encryption: none"),
        Err(_) => text.contains("ENCRYPTED"),
    };
    if !locked {
        return Err("this isn't a private key the app can read".into());
    }
    for n in 0..TRIES {
        let Answer::Text(passphrase) = sh.ask(Question::Passphrase { again: n > 0 }).await else {
            return Err("no passphrase was given".into());
        };
        if let Ok(k) = decode_secret_key(&text, Some(&passphrase)) {
            return Ok(k);
        }
    }
    Err("the passphrase was wrong".into())
}

/// True if this asks for a password. Questions for a passphrase or a code
/// are deliberately not matched. As in the desktop tab.
fn is_password_prompt(line: &str) -> bool {
    let t = line.trim_end().to_lowercase();
    t.ends_with(':') && t.contains("password") && !t.contains("(yes/no")
}

/// The login of one connection.
struct Login<'a> {
    sh: &'a Shared,
    hop: &'a Hop,
    /// The saved one, until it is used: it is tried once per connection.
    password: Option<Zeroizing<String>>,
    /// Something was sent and turned down.
    refused: bool,
    /// Passwords and answers turned down.
    wrong: u32,
}

/// Logs in: with the key, then with what the server asks for, then with the
/// password, as ssh does.
pub async fn log_in(sh: &Shared, link: &mut Link, hop: &Hop, key: &Option<Key>, state: &mut KeyState, password: Option<Zeroizing<String>>, legacy: bool) -> Result<(), Fail> {
    let mut l = Login { sh, hop, password, refused: false, wrong: 0 };
    let r = l.run(&mut link.handle, key, state, legacy).await;
    let Err(Fail::Ssh(_)) = r else { return r };
    // The connection ended. Its own report says more; wait for it.
    let _ = tokio::time::timeout(Duration::from_secs(2), &mut link.handle).await;
    // A server may hang up after a wrong password instead of saying so.
    Err(if l.refused { Problem::Auth.into() } else { link.why(Problem::Lost) })
}

impl Login<'_> {
    async fn run(&mut self, h: &mut Handle<Client>, key: &Option<Key>, state: &mut KeyState, legacy: bool) -> Result<(), Fail> {
        let user = self.hop.user.as_str();
        // Asking without anything tells which ways there are.
        let mut methods = match h.authenticate_none(user).await? {
            AuthResult::Success => return Ok(()),
            AuthResult::Failure { remaining_methods, .. } => remaining_methods,
        };
        let (mut key_left, mut ask_left) = (true, true);
        loop {
            let offers = |m| methods.contains(&m);
            let result = if offers(MethodKind::PublicKey) && std::mem::take(&mut key_left) {
                let Some(k) = state.get(self.sh, key).await else { continue };
                let hash = if k.algorithm().is_rsa() {
                    match h.best_supported_rsa_hash().await? {
                        Some(None) if !legacy => return Err(Problem::OldAlgorithms.into()),
                        Some(hash) => hash,
                        None if legacy => None,
                        None => Some(HashAlg::Sha512),
                    }
                } else {
                    None
                };
                h.authenticate_publickey(user, PrivateKeyWithHashAlg::new(k, hash)).await?
            } else if self.wrong >= TRIES {
                return Err(Problem::Auth.into());
            } else if offers(MethodKind::KeyboardInteractive) && ask_left {
                let (r, asked) = self.answer_questions(h).await?;
                if asked {
                    self.wrong += 1;
                } else {
                    ask_left = false; // it refuses without asking anything
                }
                r
            } else if offers(MethodKind::Password) {
                let password = match self.password.take() {
                    Some(p) => p,
                    None => self.ask(format!("{}@{}'s password: ", user, self.hop.host), String::new(), false).await?,
                };
                self.wrong += 1;
                h.authenticate_password(user, password.as_str()).await?
            } else {
                return Err(Problem::Auth.into());
            };
            match result {
                AuthResult::Success => return Ok(()),
                AuthResult::Failure { remaining_methods, partial_success } => {
                    // One of several steps done: what follows isn't a second try.
                    if partial_success {
                        (self.wrong, self.refused, ask_left) = (0, false, true);
                    } else {
                        self.refused = true;
                    }
                    methods = remaining_methods;
                }
            }
        }
    }

    async fn ask(&self, prompt: String, note: String, echo: bool) -> Result<Zeroizing<String>, Fail> {
        match self.sh.ask(Question::Login { prompt, note, echo, again: self.wrong > 0 }).await {
            Answer::Text(t) => Ok(t),
            _ => Err(Fail::Cancelled),
        }
    }

    /// Keyboard-interactive: the server asks its own questions. Returns how it
    /// ended, and whether anything was asked.
    async fn answer_questions(&mut self, h: &mut Handle<Client>) -> Result<(AuthResult, bool), Fail> {
        let who = format!("({}@{})", self.hop.user, self.hop.host);
        let mut asked = false;
        let mut said = h.authenticate_keyboard_interactive_start(self.hop.user.as_str(), None).await?;
        for _ in 0..MAX_ROUNDS {
            let (name, instructions, prompts) = match said {
                Asked::Success => return Ok((AuthResult::Success, asked)),
                Asked::Failure { remaining_methods, partial_success } => return Ok((AuthResult::Failure { remaining_methods, partial_success }, asked)),
                Asked::InfoRequest { name, instructions, prompts } => (name, instructions, prompts),
            };
            if prompts.len() > MAX_PROMPTS {
                break;
            }
            let note = clean(format!("{name}\n{instructions}").trim(), MAX_PROMPT);
            if prompts.is_empty() && !note.is_empty() {
                self.sh.print(&format!("{}\r\n", note.replace('\n', "\r\n")));
            }
            let mut answers = Vec::new();
            for p in &prompts {
                let text = clean(&p.prompt, MAX_PROMPT);
                asked = true;
                let saved = (prompts.len() == 1 && !p.echo && is_password_prompt(&text)).then(|| self.password.take()).flatten();
                let answer = match saved {
                    Some(p) => p,
                    None => self.ask(format!("{who} {text}"), note.clone(), p.echo).await?,
                };
                answers.push(answer.to_string());
            }
            said = h.authenticate_keyboard_interactive_respond(answers).await?;
        }
        Err(Fail::Text("the server asked too many questions while logging in".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jump_hosts() {
        let hop = |user: &str, host: &str, port| Hop { user: user.into(), host: host.into(), port };
        assert_eq!(parse_jump("", "me").unwrap(), []);
        assert_eq!(parse_jump("a@b:2222, other", "me").unwrap(), [hop("a", "b", 2222), hop("me", "other", 22)]);
        assert_eq!(parse_jump("x@[fe80::1]:23,fe80::2,[::1]", "me").unwrap(), [hop("x", "fe80::1", 23), hop("me", "fe80::2", 22), hop("me", "::1", 22)]);
        for bad in ["a:0", "a:b", "a,,b", "@a", "[::1", "[::1]x", "u@"] {
            assert_eq!(parse_jump(bad, "me"), None, "{bad}");
        }
    }

    #[test]
    fn weak_algorithms_only_when_allowed() {
        let names = |p: &Preferred| {
            let mut v: Vec<String> = p.kex.iter().map(|k| k.as_ref().to_string()).collect();
            v.extend(p.mac.iter().map(|m| m.as_ref().to_string()));
            v.extend(p.cipher.iter().map(|m| m.as_ref().to_string()));
            v.extend(p.key.iter().map(|k| k.as_str().to_string()));
            v
        };
        let weak = |n: &String| n.contains("sha1") || n == "ssh-rsa" || n == "ssh-dss" || n.contains("cbc") || n == "none" || n.contains("umac");
        let modern = names(&algorithms(false, true, &[]));
        assert!(!modern.iter().any(weak), "{modern:?}");
        assert!(modern.iter().any(|n| n == "kex-strict-c-v00@openssh.com"));
        let old = names(&algorithms(true, false, &[]));
        for n in ["diffie-hellman-group14-sha1", "hmac-sha1", "ssh-rsa"] {
            assert!(old.iter().any(|x| x == n), "{n}");
        }
        assert!(!old.iter().any(|n| n.contains("group1-") || n == "ssh-dss" || n == "3des-cbc" || n == "none"));
    }

    #[test]
    fn asks_first_for_the_kind_of_key_it_knows() {
        let p = algorithms(false, false, &[Algorithm::Rsa { hash: None }]);
        assert_eq!(p.key[0], Algorithm::Rsa { hash: Some(HashAlg::Sha512) });
        assert_eq!(p.key[2], Algorithm::Ed25519);
        assert_eq!(p.key.len(), 6);
    }

    #[test]
    fn text_from_servers_is_cleaned() {
        assert_eq!(clean("a\x1b[2Jb\r\n\tc\u{9b}", 100), "a[2Jb\n\tc");
        assert_eq!(clean("\u{4f60}\u{4f60}", 5), "\u{4f60}");
        assert!(is_password_prompt("Password: ") && is_password_prompt("me's password:"));
        assert!(!is_password_prompt("Verification code: ") && !is_password_prompt("Password changed, passcode?"));
    }
}
