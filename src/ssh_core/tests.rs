//! The whole session against an SSH server inside the test, and against
//! programs that only pretend to be one. Everything stays on this computer.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, Sender};

use russh::keys::key::safe_rng;
use russh::keys::ssh_key::{private::RsaKeypair, LineEnding};
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg, Response};
use russh::{kex, mac, Channel, ChannelId, MethodKind, MethodSet, Preferred};

use super::*;

pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rustremote-ssh-{}-{}", std::process::id(), rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ------------------------------------------------------------- the server --

/// How the server behaves. Everything not set is turned down.
#[derive(Clone, Default)]
struct Server {
    password: &'static str,
    /// Asks for the password itself (keyboard-interactive), then for this code.
    questions: Option<&'static str>,
    key: Option<PublicKey>,
    /// The key isn't enough: the password has to follow.
    both: bool,
    ask_forever: bool,
    hang_up_on_wrong: bool,
    /// Only what old equipment offers.
    old: bool,
    host_key: Option<PrivateKey>,
}

struct Running {
    port: u16,
    seen: Arc<Mutex<Vec<String>>>,
    /// Cuts all connections.
    cut: tokio::sync::mpsc::UnboundedSender<()>,
    /// The server stops answering but its connections stay open.
    freeze: watch::Sender<bool>,
}

impl Running {
    fn saw(&self, what: &str) -> usize {
        lock(&self.seen).iter().filter(|s| s.starts_with(what)).count()
    }
}

fn new_key() -> PrivateKey {
    PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()
}

fn rsa_key() -> PrivateKey {
    RsaKeypair::random(&mut safe_rng(), 2048).unwrap().into()
}

impl Server {
    fn start(self) -> Running {
        self.on(TcpListener::bind("127.0.0.1:0").unwrap())
    }

    fn on(self, listener: TcpListener) -> Running {
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (cut, mut cut_rx) = tokio::sync::mpsc::unbounded_channel();
        let freeze = watch::Sender::new(false);
        let (log, frozen) = (seen.clone(), freeze.subscribe());
        std::thread::spawn(move || {
            let mut config = server::Config::default();
            config.keys = vec![self.host_key.clone().unwrap_or_else(new_key)];
            config.auth_rejection_time = Duration::ZERO;
            if self.old {
                config.preferred = Preferred {
                    kex: vec![kex::DH_G14_SHA1].into(),
                    key: vec![Algorithm::Rsa { hash: None }].into(),
                    mac: vec![mac::HMAC_SHA1].into(),
                    cipher: vec![russh::cipher::AES_128_CTR].into(),
                    ..Preferred::DEFAULT
                };
            }
            let config = Arc::new(config);
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                let mut open = JoinSet::new();
                loop {
                    tokio::select! {
                        Ok((sock, _)) = listener.accept() => {
                            lock(&log).push("connection".into());
                            let h = Peer { srv: self.clone(), log: log.clone(), shell: None };
                            let (config, mut frozen) = (config.clone(), frozen.clone());
                            open.spawn(async move {
                                let Ok((_, session)) = server::start_stream(config, sock, h).await else { return };
                                tokio::pin!(session);
                                let ended = tokio::select! {
                                    _ = &mut session => true,
                                    _ = frozen.wait_for(|f| *f) => false,
                                };
                                if !ended {
                                    std::future::pending::<()>().await;
                                }
                            });
                        }
                        r = cut_rx.recv() => {
                            open.shutdown().await;
                            if r.is_none() {
                                return; // the test is over
                            }
                        }
                    }
                }
            });
        });
        Running { port, seen, cut, freeze }
    }
}

struct Peer {
    srv: Server,
    log: Arc<Mutex<Vec<String>>>,
    shell: Option<ChannelId>,
}

impl Peer {
    fn log(&self, s: String) {
        lock(&self.log).push(s);
    }
    fn only(&self, m: MethodKind) -> Auth {
        let mut set = MethodSet::empty();
        set.push(m);
        Auth::Reject { proceed_with_methods: Some(set), partial_success: true }
    }
    fn questions(prompts: Vec<(&'static str, bool)>) -> Auth {
        let prompts: Vec<_> = prompts.into_iter().map(|(p, e)| (p.into(), e)).collect();
        Auth::Partial { name: "".into(), instructions: "Two steps".into(), prompts: prompts.into() }
    }
}

type R = Result<(), russh::Error>;

impl server::Handler for Peer {
    type Error = russh::Error;

    async fn auth_none(&mut self, _: &str) -> Result<Auth, russh::Error> {
        let mut set = MethodSet::empty();
        if self.srv.key.is_some() {
            set.push(MethodKind::PublicKey);
        }
        if self.srv.questions.is_some() || self.srv.ask_forever {
            set.push(MethodKind::KeyboardInteractive);
        } else if !self.srv.both {
            set.push(MethodKind::Password);
        }
        Ok(Auth::Reject { proceed_with_methods: Some(set), partial_success: false })
    }

    async fn authentication_banner(&mut self) -> Result<Option<String>, russh::Error> {
        Ok(Some("Be \x1b[2Jnice\n".into()))
    }

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, russh::Error> {
        self.log(format!("password {user} {password}"));
        if password == self.srv.password {
            return Ok(Auth::Accept);
        }
        if self.srv.hang_up_on_wrong && lock(&self.log).iter().filter(|s| s.starts_with("password")).count() > 1 {
            return Err(russh::Error::Disconnect);
        }
        // As OpenSSH: it may be tried again.
        Ok(Auth::Reject { proceed_with_methods: Some(MethodSet::from(&[MethodKind::Password][..])), partial_success: false })
    }

    async fn auth_publickey(&mut self, user: &str, key: server::VerifiedPublicKey<'_>) -> Result<Auth, russh::Error> {
        self.log(format!("key {user} {}", key.algorithm));
        Ok(match &self.srv.key {
            Some(k) if k.key_data() == key.public_key.key_data() && self.srv.both => self.only(MethodKind::Password),
            Some(k) if k.key_data() == key.public_key.key_data() => Auth::Accept,
            _ => Auth::reject(),
        })
    }

    async fn auth_keyboard_interactive<'a>(&'a mut self, _: &str, _: &str, response: Option<Response<'a>>) -> Result<Auth, russh::Error> {
        let answers: Vec<String> = response.into_iter().flatten().map(|b| String::from_utf8_lossy(&b).into_owned()).collect();
        if !answers.is_empty() {
            self.log(format!("answer {}", answers.join("|")));
        }
        if self.srv.ask_forever {
            return Ok(Self::questions(vec![("More?", true)]));
        }
        Ok(match answers.first() {
            None => Self::questions(vec![("Password: ", false)]),
            Some(a) if a == self.srv.password => Self::questions(vec![("Code: ", true)]),
            Some(a) if Some(a.as_str()) == self.srv.questions => Auth::Accept,
            Some(_) => Auth::reject(),
        })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: server::ChannelOpenHandle, _: &mut server::Session) -> R {
        self.shell = Some(channel.id());
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> R {
        self.log(format!("onward {host}:{port}"));
        let to = format!("{host}:{port}");
        tokio::spawn(async move {
            match tokio::net::TcpStream::connect(to).await {
                Ok(mut sock) => {
                    reply.accept().await;
                    let _ = tokio::io::copy_bidirectional(&mut channel.into_stream(), &mut sock).await;
                }
                Err(_) => reply.reject(russh::ChannelOpenFailure::ConnectFailed).await,
            }
        });
        Ok(())
    }

    async fn pty_request(&mut self, ch: ChannelId, term: &str, cols: u32, rows: u32, _: u32, _: u32, _: &[(Pty, u32)], s: &mut server::Session) -> R {
        self.log(format!("pty {term} {cols}x{rows}"));
        s.channel_success(ch)
    }

    async fn window_change_request(&mut self, _: ChannelId, cols: u32, rows: u32, _: u32, _: u32, _: &mut server::Session) -> R {
        self.log(format!("size {cols}x{rows}"));
        Ok(())
    }

    async fn shell_request(&mut self, ch: ChannelId, s: &mut server::Session) -> R {
        self.log("shell".into());
        s.channel_success(ch)?;
        s.data(ch, "welcome\r\n$ ")
    }

    async fn exec_request(&mut self, ch: ChannelId, command: &[u8], s: &mut server::Session) -> R {
        self.log(format!("exec {}", String::from_utf8_lossy(command)));
        s.channel_success(ch)?;
        s.exit_status_request(ch, 3)?;
        s.close(ch)
    }

    async fn tcpip_forward(&mut self, address: &str, port: &mut u32, _: &mut server::Session) -> Result<bool, russh::Error> {
        self.log(format!("listen {address}:{port}"));
        Ok(*port != 666)
    }

    /// Echoes, except for a few commands.
    async fn data(&mut self, ch: ChannelId, data: &[u8], s: &mut server::Session) -> R {
        if self.shell != Some(ch) {
            return Ok(()); // a forward
        }
        let handle = s.handle();
        let line = String::from_utf8_lossy(data).trim().to_string();
        match line.split_once(' ').unwrap_or((&line, "")) {
            ("exit", _) => {
                s.exit_status_request(ch, 0)?;
                s.close(ch)?;
            }
            ("clear", _) => s.data(ch, "\x1b[2J")?,
            ("leave", _) => s.close(ch)?, // without a code
            ("big", n) => {
                let n: usize = n.parse().unwrap();
                tokio::spawn(async move {
                    let line = "0123456789".repeat(7) + "\r\n\x1b[6n";
                    for _ in 0..n {
                        if handle.data(ch, line.repeat(1000)).await.is_err() {
                            return;
                        }
                    }
                    let _ = handle.data(ch, "done\r\n").await;
                });
            }
            // A connection to one of "its" ports, asked for or not.
            ("call", port) => {
                let (port, log) = (port.parse().unwrap(), self.log.clone());
                tokio::spawn(async move {
                    let said = match handle.channel_open_forwarded_tcpip("localhost", port, "1.2.3.4", 5).await {
                        Err(_) => "call refused".to_string(),
                        Ok(c) => {
                            c.data_bytes("ping").await.unwrap();
                            let mut stream = c.into_stream();
                            let mut b = [0; 4];
                            let _ = tokio::io::AsyncReadExt::read_exact(&mut stream, &mut b).await;
                            format!("call {}", String::from_utf8_lossy(&b))
                        }
                    };
                    lock(&log).push(said);
                });
            }
            _ => s.data(ch, data.to_vec())?,
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- the app --

enum Event {
    Changed,
    Status(Status),
    Ask(u64, Question),
}

struct App(Sender<Event>);

impl Callbacks for App {
    fn changed(&self) {
        let _ = self.0.send(Event::Changed);
    }
    fn status(&self, s: Status) {
        let _ = self.0.send(Event::Status(s));
    }
    fn ask(&self, id: u64, q: Question) {
        let _ = self.0.send(Event::Ask(id, q));
    }
}

type Answers = fn(&Question) -> Answer;

struct Test {
    s: Session,
    rx: Receiver<Event>,
    answers: Answers,
    asked: Vec<Question>,
    statuses: Vec<Status>,
    changes: usize,
}

const QUICK: Timing = Timing { connect: Duration::from_secs(30), keepalive: Duration::from_secs(15), second: Duration::from_millis(10) };

fn text(t: &str) -> Answer {
    Answer::Text(Zeroizing::new(t.into()))
}

/// Accepts new servers; gives nothing else.
fn trusting(q: &Question) -> Answer {
    match q {
        Question::HostKey { .. } => Answer::Yes,
        _ => Answer::Cancel,
    }
}

fn options(port: u16) -> Options {
    Options {
        host: "127.0.0.1".into(),
        port,
        username: "me".into(),
        password: Zeroizing::new("secret".into()),
        known_hosts: temp_dir().join("known_hosts"),
        ..Options::default()
    }
}

fn go_with(o: &Options, answers: Answers, timing: Timing) -> Test {
    let (tx, rx) = std::sync::mpsc::channel();
    let s = start(o.clone(), App(tx), timing).unwrap();
    Test { s, rx, answers, asked: Vec::new(), statuses: Vec::new(), changes: 0 }
}

fn go(o: &Options, answers: Answers) -> Test {
    go_with(o, answers, QUICK)
}

impl Test {
    /// Handles what the session tells until `done`.
    fn until(&mut self, what: &str, mut done: impl FnMut(&Test) -> bool) {
        let end = Instant::now() + Duration::from_secs(60);
        while !done(self) {
            assert!(Instant::now() < end, "waited for {what}; statuses {:?}; screen:\n{}", self.statuses, self.screen());
            if let Ok(e) = self.rx.recv_timeout(Duration::from_millis(20)) {
                self.take(e);
            }
        }
    }

    fn take(&mut self, e: Event) {
        match e {
            Event::Changed => self.changes += 1,
            Event::Status(s) => self.statuses.push(s),
            Event::Ask(id, q) => {
                assert!(self.s.answer(id, (self.answers)(&q)));
                assert!(!self.s.answer(id, Answer::Yes), "a question is answered once");
                self.asked.push(q);
            }
        }
    }

    fn screen(&self) -> String {
        Self::text(&self.s.screen().lines)
    }

    fn text(lines: &[Line]) -> String {
        lines.iter().map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>().trim_end().to_string() + "\n").collect()
    }

    fn shows(&mut self, t: &str) {
        self.until(t, |x| x.screen().contains(t));
        // The screen can be ahead of what was told before it.
        while let Ok(e) = self.rx.try_recv() {
            self.take(e);
        }
    }

    /// Waits for the end and returns the reason.
    fn end(&mut self) -> Option<String> {
        self.until("the end", |t| matches!(t.statuses.last(), Some(Status::Closed(_))));
        match self.statuses.last() {
            Some(Status::Closed(r)) => r.clone(),
            _ => unreachable!(),
        }
    }

    fn ends_with(&mut self, p: Problem) {
        assert_eq!(self.end().as_deref(), Some(p.message()));
    }
}

fn plain() -> Server {
    Server { password: "secret", ..Server::default() }
}

// -------------------------------------------------------------- the tests --

#[test]
fn log_in_type_resize_and_leave() {
    let srv = plain().start();
    let o = options(srv.port);
    let mut t = go(&o, trusting);
    t.shows("\n$");
    assert_eq!(t.statuses, [Status::Connected]);
    let [Question::HostKey { server, kind, fingerprint }] = &t.asked[..] else { panic!("{:?}", t.asked) };
    assert_eq!((server.as_str(), kind.as_str()), (format!("[127.0.0.1]:{}", srv.port).as_str(), "ssh-ed25519"));
    assert!(fingerprint.starts_with("SHA256:"));
    assert!(t.screen().contains("Be [2Jnice"), "the server's greeting, without control codes");
    assert_eq!(srv.saw("password me secret"), 1);
    assert_eq!(srv.saw("pty xterm-256color 80x24"), 1);
    assert!(t.s.write(b"hello there"));
    t.shows("$ hello there");
    t.s.resize(100, 40);
    t.s.resize(100, 40);
    t.until("the new size", |_| srv.saw("size 100x40") == 1);
    assert_eq!((t.s.screen().cols, t.s.screen().rows), (100, 40));
    t.s.write(b"exit\r");
    assert_eq!(t.end(), None);
    t.shows("SSH ended (exit code 0).");
    assert!(!t.s.write(b"x"), "nobody there to take it");

    // The second time the server is known.
    let mut t = go(&o, trusting);
    t.shows("\n$");
    assert_eq!(t.asked, []);
    t.s.write(b"leave\r");
    assert_eq!(t.end(), None);
}

#[test]
fn wrong_password() {
    let srv = plain().start();
    let mut o = options(srv.port);
    o.password = Zeroizing::new("wrong".into());
    let mut t = go(&o, |q| match q {
        Question::HostKey { .. } => Answer::Yes,
        _ => text("also wrong"),
    });
    t.ends_with(Problem::Auth);
    assert_eq!((srv.saw("password me wrong"), srv.saw("password")), (1, 3), "the saved one once, three in all");
    assert_eq!(srv.saw("connection"), 1, "no second connection, so the account isn't locked");
    assert!(matches!(&t.asked[1], Question::Login { prompt, again: true, echo: false, .. } if prompt == "me@127.0.0.1's password: "));

    // Typed right the second time.
    let mut t = go(&o, |_| text("secret"));
    t.shows("\n$");
    // Not wanting to type one is not an error of the server.
    let mut t = go(&o, trusting);
    assert_eq!(t.end().unwrap(), "the login was cancelled");

    // A server that hangs up instead of saying no.
    let srv = Server { hang_up_on_wrong: true, ..plain() }.start();
    o.port = srv.port;
    let mut t = go(&o, |q| if matches!(q, Question::HostKey { .. }) { Answer::Yes } else { text("no") });
    t.ends_with(Problem::Auth);
}

#[test]
fn a_changed_key_is_refused_outright() {
    let srv = plain().start();
    let o = options(srv.port);
    let name = known_hosts::name("127.0.0.1", srv.port);
    known_hosts::add(&o.known_hosts, &name, new_key().public_key()).unwrap();
    let mut t = go(&o, trusting);
    t.ends_with(Problem::HostKeyChanged);
    assert_eq!(t.asked, [], "there is nothing to say yes to");
    assert_eq!((srv.saw("password"), srv.saw("connection")), (0, 1));
    assert!(t.screen().contains("this computer's key has changed"));
    // Forgetting it on purpose makes it a new server.
    assert!(known_hosts::forget(&o.known_hosts, "127.0.0.1", srv.port).unwrap());
    let mut t = go(&o, trusting);
    t.shows("\n$");
    assert_eq!(t.asked.len(), 1);
}

#[test]
fn a_new_key_the_user_turns_down() {
    let srv = plain().start();
    let o = options(srv.port);
    for no in [|_: &Question| Answer::Cancel, |_: &Question| text("yes")] {
        let mut t = go(&o, no);
        t.ends_with(Problem::HostKeyRejected);
    }
    assert_eq!(srv.saw("password"), 0);
    assert!(!o.known_hosts.exists());
}

#[test]
fn a_damaged_list_of_servers_stops_the_connection() {
    let srv = plain().start();
    let mut o = options(srv.port);
    o.known_hosts = temp_dir(); // a folder can't be read as a file
    assert!(go(&o, trusting).end().unwrap().starts_with("the list of known servers can't be read"));
    assert_eq!(srv.saw("password"), 0);
}

#[test]
fn reconnects_only_after_a_working_connection_drops() {
    let srv = plain().start();
    let mut o = options(srv.port);
    let mut t = go(&o, trusting);
    t.shows("\n$");
    srv.cut.send(()).unwrap();
    t.until("the second login", |t| t.statuses.iter().filter(|s| **s == Status::Connected).count() == 2);
    assert_eq!(t.statuses[1], Status::Reconnecting("attempt 1/30".into()));
    assert_eq!((srv.saw("password"), srv.saw("shell") >= 1, t.asked.len()), (2, true, 1));
    t.until("the second shell", |_| srv.saw("shell") == 2);
    t.s.write(b"again");
    t.shows("again");
    t.s.close();
    assert_eq!(t.end(), None);

    o.auto_reconnect = false;
    let mut t = go(&o, trusting);
    t.shows("\n$");
    srv.cut.send(()).unwrap();
    t.ends_with(Problem::Lost);
    let connections = srv.saw("connection");

    // Never got there: no second try.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut o = options(closed);
    o.host = "127.0.0.1".into();
    let mut t = go(&o, trusting);
    t.ends_with(Problem::Refused);
    assert_eq!((t.statuses.len(), srv.saw("connection")), (1, connections));
}

#[test]
fn a_server_that_goes_silent_is_noticed() {
    let srv = plain().start();
    let mut o = options(srv.port);
    o.auto_reconnect = false;
    let mut t = go_with(&o, trusting, Timing { keepalive: Duration::from_millis(500), ..QUICK });
    t.shows("\n$");
    std::thread::sleep(Duration::from_secs(3));
    t.until("nothing", |_| true);
    assert_eq!(t.s.status(), Status::Connected, "an idle but living server is fine");
    srv.freeze.send_replace(true);
    t.ends_with(Problem::Lost);
}

#[test]
fn keys_plain_and_encrypted() {
    let locked = |k: &PrivateKey| k.encrypt(&mut safe_rng(), "open").unwrap().to_openssh(LineEnding::LF).unwrap().to_string();
    let ecdsa = PrivateKey::random(&mut safe_rng(), Algorithm::Ecdsa { curve: russh::keys::EcdsaCurve::NistP256 }).unwrap();
    for (key, name) in [(new_key(), "ssh-ed25519"), (ecdsa, "ecdsa-sha2-nistp256"), (rsa_key(), "rsa-sha2-512")] {
        let srv = Server { key: Some(key.public_key().clone()), ..plain() }.start();
        let mut o = options(srv.port);
        o.password = Zeroizing::default();
        o.key = Some(Key::Text(Zeroizing::new(key.to_openssh(LineEnding::LF).unwrap().to_string())));
        let mut t = go(&o, trusting);
        t.shows("\n$");
        assert_eq!((srv.saw(&format!("key me {name}")), srv.saw("password")), (1, 0), "{:?}", lock(&srv.seen));
        t.s.close();
        t.end();

        // From a file, with a passphrase: wrong, then right. Asked again only
        // for a new session, not when reconnecting.
        let file = o.known_hosts.with_file_name("id");
        std::fs::write(&file, locked(&key)).unwrap();
        o.key = Some(Key::File(file));
        let mut t = go(&o, |q| match q {
            Question::Passphrase { again: false } => text("shut"),
            Question::Passphrase { again: true } => text("open"),
            _ => Answer::Cancel,
        });
        t.shows("\n$");
        assert_eq!(t.asked.len(), 2);
        srv.cut.send(()).unwrap();
        t.until("the second shell", |_| srv.saw("shell") == 3);
        assert_eq!(t.asked.len(), 2);
    }
}

#[test]
fn a_key_that_does_not_help() {
    let srv = Server { key: Some(new_key().public_key().clone()), ..plain() }.start();
    let mut o = options(srv.port);
    // Turned down by the server: the password follows.
    o.key = Some(Key::Text(Zeroizing::new(new_key().to_openssh(LineEnding::LF).unwrap().to_string())));
    let mut t = go(&o, trusting);
    t.shows("\n$");
    assert_eq!((srv.saw("key"), srv.saw("password")), (1, 1));
    // Not a key, not there, or without its passphrase: said, and the password follows.
    let locked = new_key().encrypt(&mut safe_rng(), "x").unwrap().to_openssh(LineEnding::LF).unwrap().to_string();
    for (key, why) in [
        (Key::Text(Zeroizing::new("nonsense".into())), "this isn't a private key"),
        (Key::File(temp_dir().join("none")), "the file can't be read"),
        (Key::Text(Zeroizing::new(locked)), "no passphrase was given"),
    ] {
        o.key = Some(key);
        let mut t = go(&o, trusting);
        t.shows("\n$");
        assert!(t.screen().replace('\n', "").contains(why), "{}", t.screen());
    }
    assert_eq!(srv.saw("key"), 1);
}

#[test]
fn key_and_then_password() {
    let key = new_key();
    let srv = Server { key: Some(key.public_key().clone()), both: true, ..plain() }.start();
    let mut o = options(srv.port);
    o.key = Some(Key::Text(Zeroizing::new(key.to_openssh(LineEnding::LF).unwrap().to_string())));
    let mut t = go(&o, trusting);
    t.shows("\n$");
    assert_eq!((srv.saw("key"), srv.saw("password")), (1, 1));
}

#[test]
fn the_server_asks_its_own_questions() {
    let srv = Server { questions: Some("123"), ..plain() }.start();
    let o = options(srv.port);
    let mut t = go(&o, |q| match q {
        Question::Login { prompt, note, echo: true, .. } if prompt == "(me@127.0.0.1) Code: " && note == "Two steps" => text("123"),
        q => trusting(q),
    });
    t.shows("\n$");
    // The saved password answered the first one; the code was typed.
    assert_eq!((srv.saw("answer secret"), srv.saw("answer 123"), t.asked.len()), (1, 1, 2));

    let srv = Server { ask_forever: true, ..plain() }.start();
    let mut t = go(&options(srv.port), |q| if matches!(q, Question::HostKey { .. }) { Answer::Yes } else { text("no") });
    assert_eq!(t.end().unwrap(), "the server asked too many questions while logging in");
}

#[test]
fn asks_for_a_missing_username() {
    let srv = plain().start();
    let mut o = options(srv.port);
    o.username = " ".into();
    let mut t = go(&o, |q| if matches!(q, Question::Username { .. }) { text(" you ") } else { trusting(q) });
    t.shows("\n$");
    assert_eq!(srv.saw("password you secret"), 1);
}

#[test]
fn old_servers_need_the_switch() {
    let srv = Server { old: true, host_key: Some(rsa_key()), ..plain() }.start();
    let mut o = options(srv.port);
    go(&o, trusting).ends_with(Problem::OldAlgorithms);
    o.legacy_algorithms = true;
    let mut t = go(&o, trusting);
    t.shows("\n$");
    // Never for a jump host.
    o.jump_host = format!("me@127.0.0.1:{}", srv.port);
    assert!(go(&o, trusting).end().unwrap().contains("never used for a jump host"));
}

#[test]
fn tmux_and_remote_command() {
    let srv = plain().start();
    let mut o = options(srv.port);
    o.remote_command = "uptime -p".into();
    assert_eq!(go(&o, trusting).end().unwrap(), "ssh exited with code 3");
    o.tmux_session = "work".into();
    go(&o, trusting).end();
    assert_eq!((srv.saw("exec uptime -p"), srv.saw("exec tmux new-session -A -s work"), srv.saw("shell")), (1, 1, 0));
}

#[test]
fn big_output_arrives_whole_and_in_order() {
    for compression in [false, true] {
        let srv = plain().start();
        let mut o = options(srv.port);
        o.compression = compression;
        let mut t = go(&o, trusting);
        t.shows("\n$");
        // Told once, however much comes, until somebody looks.
        t.until("quiet", |t| t.rx.try_recv().is_err());
        t.screen();
        t.changes = 0;
        t.s.write(b"big 10\r");
        let later = Instant::now() + Duration::from_secs(1);
        t.until("a second", |_| Instant::now() > later);
        assert_eq!(t.changes, 1);
        t.shows("done");
        t.s.write(b"clear\r");
        t.until("a clear screen", |t| !t.screen().contains("done"));
        t.s.write(b"big 300\r"); // 22 MB, with a question to answer on every line
        t.shows("done");
        let history = t.s.screen().history;
        assert!(history.end > 309_900 && history.end - history.start == 5000, "{history:?}");
        let (_, lines) = t.s.history(history);
        assert!(lines.len() == 5000 && Test::text(&lines).lines().all(|l| l == "0123456789".repeat(7)));
    }
}

#[test]
fn a_server_that_does_not_read_cannot_fill_the_memory() {
    let srv = plain().start();
    let mut t = go(&options(srv.port), trusting);
    t.shows("\n$");
    srv.freeze.send_replace(true);
    let block = vec![b'a'; 1024 * 1024];
    let taken = (0..100).filter(|_| t.s.write(&block)).count();
    assert!((16..40).contains(&taken), "{taken} MB");
    // Closing doesn't wait for it.
    let started = Instant::now();
    t.s.close();
    assert_eq!(t.end(), None);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn closing_while_a_question_is_open() {
    let srv = plain().start();
    let (tx, rx) = std::sync::mpsc::channel();
    let s = start(options(srv.port), App(tx), QUICK).unwrap();
    let id = loop {
        if let Event::Ask(id, _) = rx.recv_timeout(Duration::from_secs(20)).unwrap() {
            break id;
        }
    };
    s.finish();
    let rest: Vec<Event> = rx.try_iter().collect();
    assert!(matches!(&rest[..], [.., Event::Status(Status::Closed(None))]));
    assert!(matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)), "the callbacks are gone");
    assert_eq!((id, srv.saw("password")), (1, 0));
}

/// A server that isn't one: answers every connection with `talk`.
fn pretend(talk: fn(TcpStream)) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            talk(s);
        }
    });
    port
}

#[test]
fn hostile_servers_before_the_login() {
    let try_one = |talk: fn(TcpStream), problems: &[Problem]| {
        let silent = problems == [Problem::Timeout];
        let timing = Timing { connect: Duration::from_secs(if silent { 1 } else { 30 }), ..QUICK };
        let end = go_with(&options(pretend(talk)), trusting, timing).end().unwrap();
        assert!(problems.iter().any(|p| p.message() == end), "{end}");
    };
    // Hangs up at once.
    try_one(drop, &[Problem::Lost]);
    // Another kind of server.
    try_one(|mut s| drop(s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n")), &[Problem::Lost, Problem::NotSsh]);
    // Says nothing.
    try_one(std::mem::forget, &[Problem::Timeout]);
    // Never stops talking, with and without lines.
    try_one(|mut s| while s.write_all(b"hello\r\n").is_ok() {}, &[Problem::NotSsh]);
    try_one(|mut s| while s.write_all(&[b'a'; 4096]).is_ok() {}, &[Problem::NotSsh]);
    // A packet that claims to be 4 GB, and noise.
    try_one(
        |mut s| {
            let _ = s.write_all(b"SSH-2.0-x\r\n\xff\xff\xff\xff\x04");
            let _ = s.read(&mut [0; 4096]);
            while s.write_all(&[0xff; 4096]).is_ok() {}
        },
        &[Problem::Lost],
    );
    try_one(
        |mut s| {
            let mut noise = vec![0u8; 4096];
            noise.iter_mut().for_each(|b| *b = rand::random());
            let _ = s.write_all(b"SSH-2.0-x\r\n\x00\x00\x01\x0c\x04\x14");
            let _ = s.write_all(&noise);
        },
        &[Problem::Lost, Problem::OldAlgorithms],
    );
}

#[test]
fn through_a_jump_host() {
    let (jump, srv) = (Server { password: "jump", ..Server::default() }.start(), plain().start());
    let mut o = options(srv.port);
    o.jump_host = format!("them@127.0.0.1:{}", jump.port);
    let answers: Answers = |q| match q {
        Question::HostKey { .. } => Answer::Yes,
        Question::Login { prompt, .. } if prompt == "them@127.0.0.1's password: " => text("jump"),
        _ => Answer::Cancel,
    };
    let mut t = go(&o, answers);
    t.shows("\n$");
    assert_eq!(t.asked.len(), 3, "both keys and the jump host's password");
    assert_eq!((jump.saw("password them jump"), jump.saw("password")), (1, 1), "the saved password isn't for the jump host");
    assert_eq!((srv.saw("password me secret"), jump.saw(&format!("onward 127.0.0.1:{}", srv.port))), (1, 1));
    t.s.write(b"through");
    t.shows("through");
    // The jump host dies: that is a lost connection like any other.
    jump.cut.send(()).unwrap();
    t.until("the second shell", |_| srv.saw("shell") == 2);

    // A changed key behind the jump host is refused too.
    let name = known_hosts::name("127.0.0.1", srv.port);
    known_hosts::forget(&o.known_hosts, "127.0.0.1", srv.port).unwrap();
    known_hosts::add(&o.known_hosts, &name, new_key().public_key()).unwrap();
    go(&o, answers).ends_with(Problem::HostKeyChanged);

    // Which of the two had the problem.
    let closed = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    o.port = closed;
    go(&o, answers).ends_with(Problem::Unreachable);
    o.jump_host = format!("127.0.0.1:{closed}");
    assert_eq!(go(&o, answers).end().unwrap(), format!("jump host 127.0.0.1: {}", Problem::Refused.message()));
    o.jump_host = "a,,b".into();
    go(&o, answers).ends_with(Problem::Settings);
}

/// Sends back what it gets, in capitals.
fn shouter() -> u16 {
    pretend(|mut s| {
        std::thread::spawn(move || {
            let mut b = [0; 1024];
            while let Ok(n @ 1..) = s.read(&mut b) {
                let _ = s.write_all(&b[..n].to_ascii_uppercase());
            }
        });
    })
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// Sends `hello` and the end, and reads until the other side ends.
fn shout(mut s: TcpStream) -> String {
    s.write_all(b"hello").unwrap();
    s.shutdown(std::net::Shutdown::Write).unwrap();
    let mut all = String::new();
    s.read_to_string(&mut all).unwrap();
    all
}

#[test]
fn port_forwards() {
    let (srv, to) = (plain().start(), shouter());
    let (local, dynamic, taken) = (free_port(), free_port(), TcpListener::bind("127.0.0.1:0").unwrap());
    let taken_port = taken.local_addr().unwrap().port();
    let mut o = options(srv.port);
    o.forwards = format!("L {local}:127.0.0.1:{to}\r\nD {dynamic}\nR 9000:127.0.0.1:{to}\nR 666:x:1\nL 127.0.0.1:{taken_port}:127.0.0.1:{to}");
    let mut t = go(&o, trusting);
    t.shows("\n$");
    t.shows("The server didn't allow the forward of its port 666.");
    t.shows(&format!("Port {taken_port} is already in use on this device"));
    assert_eq!(srv.saw("listen localhost:9000"), 1);

    assert_eq!(shout(TcpStream::connect(("127.0.0.1", local)).unwrap()), "HELLO");
    // SOCKS 5, to a place that answers and one that doesn't.
    let socks = |port: u16| {
        let mut s = TcpStream::connect(("127.0.0.1", dynamic)).unwrap();
        s.write_all(&[5, 1, 0, 5, 1, 0, 1, 127, 0, 0, 1]).unwrap();
        s.write_all(&port.to_be_bytes()).unwrap();
        let mut b = [0; 12];
        s.read_exact(&mut b).unwrap();
        (s, b[3])
    };
    let (s, answer) = socks(to);
    assert_eq!((answer, shout(s).as_str()), (0, "HELLO"));
    assert_eq!(socks(free_port()).1, 5);

    // From the server: only through the port that was asked for.
    t.s.write(b"call 9000\r");
    t.until("the call", |_| srv.saw("call PING") == 1);
    t.s.write(b"call 9001\r");
    t.until("the refusal", |_| srv.saw("call refused") == 1);

    // The ports close with the session.
    t.s.close();
    t.end();
    t.until("the port to close", |_| TcpStream::connect(("127.0.0.1", local)).is_err());

    o.forwards = "L 80".into();
    go(&o, trusting).ends_with(Problem::Settings);
}

#[test]
fn says_what_does_not_work_here() {
    let srv = plain().start();
    let mut o = options(srv.port);
    (o.forward_agent, o.extra_args) = (true, "-v".into());
    let mut t = go(&o, trusting);
    t.shows("\n$");
    let screen = t.screen();
    assert!(screen.contains("Forwarding the ssh-agent isn't possible here") && screen.contains("Extra ssh args only work on a computer"));
}

#[test]
fn settings_that_are_not_allowed() {
    let bad = |change: fn(&mut Options)| {
        let mut o = options(22);
        change(&mut o);
        validate(&o).unwrap_err()
    };
    assert_eq!(bad(|o| o.host = "a b".into()), "The host name \"a b\" contains characters that aren't allowed there");
    assert_eq!(bad(|o| o.tmux_session = "x;rm".into()), "The tmux session name \"x;rm\" contains characters that aren't allowed there");
    assert_eq!(bad(|o| o.remote_command = "a\nb".into()), "The remote command contains a line break or control character");
    assert_eq!(bad(|o| o.port = 0), "The port can't be 0");
    bad(|o| o.host.clear());
    bad(|o| o.username = "a\u{1b}".into());
    bad(|o| o.jump_host = "-x".into());
}

#[test]
fn the_same_words_as_the_desktop() {
    let desktop = concat!(include_str!("../bin/rustremote/term_tab.rs"), include_str!("../bin/rustremote/launch.rs"));
    let ours = include_str!("mod.rs");
    for p in [Problem::Auth, Problem::HostKeyRejected, Problem::Refused, Problem::Timeout, Problem::Dns, Problem::Unreachable, Problem::OldAlgorithms, Problem::Lost] {
        assert!(desktop.contains(&p.message().replace('"', "\\\"")), "{p:?}");
    }
    // These two name what is different here.
    assert!(desktop.contains(Problem::HostKeyChanged.message().split(" forget the old key").next().unwrap()));
    assert!(desktop.contains(Problem::Settings.message().split(" and the jump").next().unwrap()));
    for t in ["contains characters that aren't allowed there", "The port can't be 0", "ssh exited with code ", "gave up after {MAX_ATTEMPTS} attempts: ", "SSH ended (exit code ", "Connection failed or lost \\u{2013} reconnecting in {wait} s (attempt {attempt})"] {
        assert!(desktop.contains(t) && ours.contains(t), "{t}");
    }
}

#[test]
fn when_to_try_again() {
    let lost = || Err(Problem::Lost.into());
    assert_eq!(decide(&Ok(0), true, 0, true), Next::Done(None));
    assert_eq!(decide(&lost(), true, 0, true), Next::Reconnect);
    assert_eq!(decide(&Err(Problem::Dns.into()), true, 29, true), Next::Reconnect);
    assert!(matches!(decide(&lost(), true, 30, true), Next::Done(Some(r)) if r.starts_with("gave up after 30 attempts")));
    assert!(matches!(decide(&lost(), true, 0, false), Next::Done(Some(_))));
    for f in [Problem::Auth.into(), Problem::HostKeyChanged.into(), Fail::Jump("j".into(), Problem::HostKeyRejected), Fail::Cancelled, Fail::Text("x".into())] {
        assert!(matches!(decide(&Err(f), true, 0, true), Next::Done(Some(_))));
    }
    assert_eq!([1, 2, 3, 4, 5, 30].map(backoff), [3, 6, 12, 24, 30, 30]);
}

// ----------------------------------------------- through the app's interface --

#[cfg(not(target_os = "ios"))] // needs tests/ssh.rs around it
mod app {
    use super::*;
    use crate::remote_ssh;
    use rustremote::policy::Policies;
    use rustremote::remote::{self, Login, Press, Remote, Tell, View};
    use rustremote::store;
    use serde_json::Value;

    #[derive(Default)]
    struct App {
        statuses: Mutex<Vec<(&'static str, Option<String>)>>,
        question: Mutex<Option<Value>>,
    }
    impl Tell for App {
        fn status(&self, s: &'static str, why: Option<String>) {
            lock(&self.statuses).push((s, why));
        }
        fn login_refused(&self) {}
        fn ask(&self, q: Option<Value>) {
            *lock(&self.question) = q;
        }
        fn picture(&self) {}
    }

    fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(t) = f() {
                return t;
            }
            assert!(Instant::now() < end, "waited for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn view(cols: u16, rows: u16) -> View {
        View { cols, rows, ..View::default() }
    }

    #[test]
    fn asks_shows_and_types() {
        let server = Server { password: "secret", ..Server::default() }.start();
        let mut s = store::Session { host: "127.0.0.1".into(), port: server.port, ..Default::default() };
        s.ssh.auto_reconnect = false;
        let login = Login { username: "me".into(), password: Zeroizing::default() };
        let o = remote_ssh::options(&s, login, None, view(40, 10), temp_dir().join("known_hosts"), &Policies::default()).unwrap();
        let app = Arc::new(App::default());
        let r = remote_ssh::start(o, app.clone()).unwrap();

        let question = |kind: &str| until(kind, || lock(&app.question).clone().filter(|q| q["type"] == kind));
        let q = question("host_key");
        assert!(q["fingerprint"].as_str().unwrap().starts_with("SHA256:"), "{q}");
        assert_eq!(server.saw("password"), 0, "nothing before the key is accepted");
        assert!(!r.answer(q["id"].as_u64().unwrap() + 1, remote::Answer::Always, Zeroizing::default()));
        assert!(r.answer(q["id"].as_u64().unwrap(), remote::Answer::Always, Zeroizing::default()));
        let q = question("login");
        assert_eq!((&q["echo"], &q["again"]), (&false.into(), &false.into()));
        assert!(r.answer(q["id"].as_u64().unwrap(), remote::Answer::Yes, Zeroizing::new("secret".into())));

        let shows = |t: &str| until(t, || Some(r.terminal(0)).filter(|j| j["lines"].to_string().contains(t)));
        let j = shows("welcome");
        assert_eq!((&j["cols"], &j["rows"], j["lines"].as_array().unwrap().len()), (&40.into(), &10.into(), 10));
        assert!(j["lines"].as_array().unwrap().iter().any(|l| l[1][2].as_str().unwrap().trim_end() == "welcome"), "{j}");
        assert!(lock(&app.question).is_none() && server.saw("pty xterm-256color 40x10") == 1);

        let press = |usage, mods: u8, typed: &str, base: &str| {
            r.press(&Press { usage, down: true, mods: remote::Mods::from_bits(mods), typed, base });
            r.press(&Press { usage, down: false, mods: remote::Mods::from_bits(mods), typed: "", base: "" });
        };
        press(0x1b, 0, "x", "x");
        press(0x04, 4, "a", "a"); // Command belongs to this device
        press(0x0f, 2, "@", "l"); // Option+L on a German keyboard
        r.text("Zoë");
        shows("$ x@Zoë");

        // What scrolls off is handed over once.
        r.text("big 1");
        let j = until("the last line", || Some(r.terminal(0)).filter(|j| j["lines"].to_string().contains("done")));
        let (end, older) = (j["history_end"].as_u64().unwrap(), j["older"].as_array().unwrap().len() as u64);
        assert!(end > 1000 && older == end.min(2000), "{end} {older}");
        assert_eq!(r.terminal(end)["older"], serde_json::json!([]));
        assert_eq!(r.terminal(end - 1)["older"].as_array().unwrap().len(), 1);

        r.resize(view(50, 12));
        until("the new size", || (server.saw("size 50x12") == 1).then_some(()));
        drop(r);
        assert!(lock(&app.statuses).iter().any(|s| s.0 == "connected"));
    }

    #[test]
    fn a_key_logs_in_and_policy_stops_jump_hosts() {
        let key = new_key();
        let server = Server { password: "unused", key: Some(key.public_key().clone()), ..Server::default() }.start();
        let mut s = store::Session { host: "127.0.0.1".into(), port: server.port, ..Default::default() };
        let options = |s: &store::Session, rules: &Policies| {
            let login = Login { username: "me".into(), password: Zeroizing::default() };
            remote_ssh::options(s, login, Some(key.to_openssh(LineEnding::LF).unwrap()), view(0, 0), temp_dir().join("known_hosts"), rules)
        };
        let app = Arc::new(App::default());
        let r = remote_ssh::start(options(&s, &Policies::default()).unwrap(), app.clone()).unwrap();
        let q = until("the question", || lock(&app.question).clone());
        r.answer(q["id"].as_u64().unwrap(), remote::Answer::Always, Zeroizing::default());
        until("logging in", || lock(&app.statuses).iter().any(|s| s.0 == "connected").then_some(()));
        assert_eq!(server.saw("password"), 0);

        s.ssh.jump_host = "me@jump".into();
        assert!(options(&s, &Policies { no_legacy_ssh: true, ..Default::default() }).is_err());
    }

    /// For trying the app in the simulator: any name, password "test-login".
    #[test]
    #[ignore = "runs until it is stopped"]
    fn stand_in() {
        let _server = Server { password: "test-login", ..Server::default() }.on(TcpListener::bind("127.0.0.1:2299").unwrap());
        loop {
            std::thread::park();
        }
    }
}
