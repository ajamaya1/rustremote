//! SSH built in, for the iPad, where an app can't run an ssh program. The
//! options, their meaning and what the user is told are those of the desktop
//! app (term_tab.rs, launch.rs, `SshOptions` in store.rs).
//!
//! There is nothing to draw here. `connect` starts a session on a thread of
//! its own; the app shows `Session::screen` whenever `Callbacks::changed` is
//! called, sends keys and text, and answers questions.
//!
//! - A server's key is asked about once and then has to stay the same. A
//!   changed key ends the connection, and there is no way to go on anyway.
//!   `known_hosts::forget` is for when the user knows why it changed.
//! - A saved password goes only to the session's own server, once its key was
//!   accepted, and only once per connection. Unlike on the desktop that also
//!   holds behind a jump host: here the two can't be mistaken for each other.
//! - Weak algorithms are never offered to a jump host, only to the server.

mod forward;
pub mod known_hosts;
mod login;
mod screen;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use russh::{ChannelMsg, Pty};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use login::{Hop, KeyState, Link};
pub use screen::{Key as TermKey, Look, Mods, Run, Screen};
use screen::{clamp_size, key_bytes, paste_bytes, Terminal};

const MAX_ATTEMPTS: u32 = 30;
/// A session that lasted this long starts the count of attempts afresh.
const UP_AFTER: Duration = Duration::from_secs(45);
/// Typed or pasted, and not yet taken by the server.
const MAX_WAITING: usize = 16 * 1024 * 1024;
const MAX_JUMPS: usize = 8;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The private key to log in with.
#[derive(Clone)]
pub enum Key {
    File(PathBuf),
    /// What such a file holds, e.g. from the vault.
    Text(Zeroizing<String>),
}

/// What to connect to and how. The fields named as in the desktop's
/// `SshOptions` mean the same.
#[derive(Clone)]
pub struct Options {
    pub host: String,
    pub port: u16,
    /// Blank = ask.
    pub username: String,
    /// Blank = ask when the server wants one.
    pub password: Zeroizing<String>,
    pub key: Option<Key>,
    /// The file with the servers' keys, in the app's own folder.
    pub known_hosts: PathBuf,
    /// Jump host(s), e.g. user@bastion:22. They get the same key, and their
    /// passwords are always asked for.
    pub jump_host: String,
    pub forwards: String,
    pub compression: bool,
    pub keepalive: bool,
    pub auto_reconnect: bool,
    pub tmux_session: String,
    pub legacy_algorithms: bool,
    pub remote_command: String,
    /// These two only work with the desktop's ssh program. If they are set,
    /// the terminal says that they aren't used.
    pub forward_agent: bool,
    pub extra_args: String,
    pub cols: u16,
    pub rows: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 22,
            username: String::new(),
            password: Zeroizing::default(),
            key: None,
            known_hosts: PathBuf::new(),
            jump_host: String::new(),
            forwards: String::new(),
            compression: false,
            keepalive: true,
            auto_reconnect: true,
            tmux_session: String::new(),
            legacy_algorithms: false,
            remote_command: String::new(),
            forward_agent: false,
            extra_args: String::new(),
            cols: 80,
            rows: 24,
        }
    }
}

/// As the desktop's `TabStatus`.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Connecting,
    Connected,
    /// The link dropped; trying again. The text says which attempt.
    Reconnecting(String),
    /// Finished, for the reason given if it was an error.
    Closed(Option<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Question {
    /// A server never seen before: is this its key? Answer `Yes` only if the
    /// user says so.
    HostKey { server: String, kind: String, fingerprint: String },
    Username { server: String },
    /// Unlocks the key on this device. No server can ask this.
    Passphrase { again: bool },
    /// The server wants a password, a code or the like. `prompt` starts with
    /// who asks; `note` is what else the server says. `again`: the last answer
    /// was wrong.
    Login { prompt: String, note: String, echo: bool, again: bool },
}

pub enum Answer {
    Yes,
    Text(Zeroizing<String>),
    Cancel,
}

/// What a session tells the app. All of it comes from the session's own
/// thread and with nothing locked, so any `Session` method may be called.
/// The object is dropped when the session is over; nothing is called after.
pub trait Callbacks: Send + Sync + 'static {
    /// There is something new to draw. Comes once until `screen` is called.
    fn changed(&self);
    fn status(&self, status: Status);
    /// Show this and call `Session::answer` with the same number.
    fn ask(&self, id: u64, question: Question);
}

/// Why a connection ended, in the desktop's words.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Problem {
    Auth,
    HostKeyChanged,
    HostKeyRejected,
    Refused,
    Timeout,
    Dns,
    Unreachable,
    OldAlgorithms,
    Settings,
    Lost,
    NotSsh,
}

impl Problem {
    pub fn message(self) -> &'static str {
        match self {
            Problem::Auth => "authentication failed (permission denied): check the username, password or key",
            Problem::HostKeyChanged => "the server's host key has changed. That happens after a reinstall, but it can also mean someone is in between. If you know why it changed, remove the old key from the list of known servers",
            Problem::HostKeyRejected => "the server's host key wasn't accepted",
            Problem::Refused => "connection refused: check the port, and that SSH is turned on at the server",
            Problem::Timeout => "no answer from the server (timed out): check the address, that it is on, and any firewall or VPN",
            Problem::Dns => "the host name couldn't be found (DNS): check the spelling and your network or VPN",
            Problem::Unreachable => "the server can't be reached from this network",
            Problem::OldAlgorithms => "the server only offers old algorithms. Edit the session and turn on \"Allow old, weak algorithms\"",
            Problem::Settings => "ssh didn't accept the session's settings: check the port forwards and the jump host",
            Problem::Lost => "the connection was lost",
            Problem::NotSsh => "this doesn't look like an SSH server: check the address and port",
        }
    }

    /// Trying again can't help: it needs the user.
    fn is_final(self) -> bool {
        matches!(self, Problem::Auth | Problem::HostKeyChanged | Problem::HostKeyRejected | Problem::OldAlgorithms | Problem::Settings)
    }
}

/// How one connection failed.
#[derive(Clone, Debug)]
pub enum Fail {
    Problem(Problem),
    /// At a jump host.
    Jump(String, Problem),
    /// Needs the user, like a final problem.
    Text(String),
    Cancelled,
    /// From russh, while the connection may still have more to say.
    Ssh(Problem),
}

impl From<Problem> for Fail {
    fn from(p: Problem) -> Self {
        Fail::Problem(p)
    }
}

impl From<russh::Error> for Fail {
    fn from(e: russh::Error) -> Self {
        use russh::Error as E;
        Fail::Ssh(match e {
            E::NoCommonAlgo { .. } => Problem::OldAlgorithms,
            E::Version => Problem::NotSsh,
            E::UnknownKey | E::WrongServerSig => Problem::HostKeyRejected,
            E::ConnectionTimeout | E::Elapsed(_) => Problem::Timeout,
            _ => Problem::Lost,
        })
    }
}

impl Fail {
    fn problem(&self) -> Option<Problem> {
        match self {
            Fail::Problem(p) | Fail::Jump(_, p) | Fail::Ssh(p) => Some(*p),
            Fail::Text(_) | Fail::Cancelled => None,
        }
    }

    fn message(&self) -> String {
        match self {
            Fail::Problem(p) | Fail::Ssh(p) => p.message().into(),
            Fail::Jump(host, Problem::OldAlgorithms) => format!("jump host {host}: it only offers old algorithms, which are never used for a jump host"),
            Fail::Jump(host, p) => format!("jump host {host}: {}", p.message()),
            Fail::Text(t) => t.clone(),
            Fail::Cancelled => "the login was cancelled".into(),
        }
    }

    fn at(self, jump: Option<&Hop>) -> Self {
        match (jump, self.problem()) {
            (Some(hop), Some(p)) => Fail::Jump(hop.host.clone(), p),
            _ => self,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Next {
    Done(Option<String>),
    Reconnect,
}

/// What to do when a connection ended: with the exit code of the shell or
/// command, or by failing. The rules are the desktop's.
fn decide(end: &Result<u32, Fail>, auto_reconnect: bool, attempt: u32, was_connected: bool) -> Next {
    let fail = match end {
        Ok(0) => return Next::Done(None),
        Ok(c) => return Next::Done(Some(format!("ssh exited with code {c}"))),
        Err(f) => f,
    };
    let is_final = fail.problem().is_none_or(Problem::is_final);
    // Reconnecting is for a session that was working and then dropped.
    if is_final || !was_connected || !auto_reconnect {
        Next::Done(Some(fail.message()))
    } else if attempt < MAX_ATTEMPTS {
        Next::Reconnect
    } else {
        Next::Done(Some(format!("gave up after {MAX_ATTEMPTS} attempts: {}", fail.message())))
    }
}

/// How long to wait; the tests are less patient.
#[derive(Clone, Copy)]
struct Timing {
    connect: Duration,
    /// After this long without a word from the server, ask whether it is still there.
    keepalive: Duration,
    /// Unit of the 3, 6, 12, 24, 30 seconds between attempts.
    second: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { connect: Duration::from_secs(30), keepalive: Duration::from_secs(15), second: Duration::from_secs(1) }
    }
}

/// Seconds to wait before reconnect number `attempt`: 3, 6, 12, 24, then 30.
fn backoff(attempt: u32) -> u32 {
    (3 << attempt.saturating_sub(1).min(4)).min(30)
}

/// Rejects values the desktop also rejects, in the same words.
fn validate(o: &Options) -> Result<(), String> {
    let one_line = |what: &str, v: &str| {
        if v.chars().any(char::is_control) {
            return Err(format!("{what} contains a line break or control character"));
        }
        Ok(())
    };
    let name = |what: &str, v: &str| {
        one_line(what, v)?;
        if v.starts_with(['-', '/']) || v.chars().any(|c| c.is_whitespace() || "\"'`;|&<>$(){}".contains(c)) {
            return Err(format!("{what} \"{v}\" contains characters that aren't allowed there"));
        }
        Ok(())
    };
    if o.host.is_empty() {
        return Err("Enter a host name".into());
    }
    name("The host name", &o.host)?;
    one_line("The username", &o.username)?;
    one_line("The password", &o.password)?;
    if o.port == 0 {
        return Err("The port can't be 0".into());
    }
    name("The jump host", o.jump_host.trim())?;
    // It becomes part of a command line at the server.
    name("The tmux session name", o.tmux_session.trim())?;
    one_line("The remote command", &o.remote_command)
}

struct Input {
    tx: mpsc::UnboundedSender<Vec<u8>>,
    waiting: Arc<AtomicUsize>,
}

/// What the app's side and the session's thread both use.
struct Shared {
    term: Mutex<Terminal>,
    /// The app knows that there is something new and hasn't looked yet.
    told: AtomicBool,
    status: Mutex<Status>,
    size: watch::Sender<(u16, u16)>,
    stop: watch::Sender<bool>,
    /// Where typed text goes while there is a shell.
    input: Mutex<Option<Input>>,
    question: Mutex<Option<(u64, oneshot::Sender<Answer>)>>,
    next_id: AtomicU64,
    app: Box<dyn Callbacks>,
}

impl Shared {
    fn tell(&self) {
        if !self.told.swap(true, Ordering::SeqCst) {
            self.app.changed();
        }
    }

    fn set_status(&self, s: Status) {
        *lock(&self.status) = s.clone();
        self.app.status(s);
    }

    /// Writes text into the terminal (not to the server).
    fn print(&self, text: &str) {
        lock(&self.term).process(text.as_bytes());
        self.tell();
    }

    fn notice(&self, text: &str) {
        self.print(&format!("\x1b[33m[RustRemote] {text}\x1b[0m\r\n"));
    }

    /// Shows what the server sent, in parts so that the app can draw between them.
    async fn show(&self, data: &[u8]) {
        for part in data.chunks(16 * 1024) {
            let reply = lock(&self.term).process(part);
            // A server that asks without listening gets no more answers.
            if !reply.is_empty() {
                self.send(reply, 64 * 1024);
            }
            self.tell();
            tokio::task::yield_now().await;
        }
    }

    /// Queues bytes for the server. False if there is no shell, or if `limit`
    /// bytes are waiting already.
    fn send(&self, data: Vec<u8>, limit: usize) -> bool {
        let input = lock(&self.input);
        let Some(i) = input.as_ref() else { return false };
        let n = data.len();
        if i.waiting.load(Ordering::SeqCst) + n > limit {
            return false;
        }
        i.waiting.fetch_add(n, Ordering::SeqCst);
        i.tx.send(data).is_ok()
    }

    async fn ask(&self, q: Question) -> Answer {
        let (tx, rx) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        *lock(&self.question) = Some((id, tx));
        self.app.ask(id, q);
        rx.await.unwrap_or(Answer::Cancel)
    }

    /// Waits for `f` for at most `limit`, not counting the time the user
    /// takes to answer a question.
    async fn patiently<F: Future>(&self, limit: Duration, f: F) -> Option<F::Output> {
        const STEP: Duration = Duration::from_millis(100);
        tokio::pin!(f);
        let mut left = limit;
        loop {
            tokio::select! {
                r = &mut f => return Some(r),
                _ = tokio::time::sleep(STEP) => {
                    if lock(&self.question).is_none() {
                        left = left.saturating_sub(STEP);
                    }
                    if left.is_zero() {
                        return None;
                    }
                }
            }
        }
    }
}

/// A running session. Dropping it closes the connection.
pub struct Session {
    sh: Arc<Shared>,
}

/// Starts a session. Err if a setting can't be used; all later trouble comes
/// as a `Status`.
pub fn connect(options: Options, callbacks: impl Callbacks) -> Result<Session, String> {
    start(options, callbacks, Timing::default())
}

fn start(options: Options, callbacks: impl Callbacks, timing: Timing) -> Result<Session, String> {
    validate(&options)?;
    let (cols, rows) = clamp_size(options.cols, options.rows);
    let sh = Arc::new(Shared {
        term: Mutex::new(Terminal::new(cols, rows)),
        told: AtomicBool::new(false),
        status: Mutex::new(Status::Connecting),
        size: watch::Sender::new((cols, rows)),
        stop: watch::Sender::new(false),
        input: Mutex::new(None),
        question: Mutex::new(None),
        next_id: AtomicU64::new(1),
        app: Box::new(callbacks),
    });
    let shared = sh.clone();
    std::thread::Builder::new()
        .name("ssh".into())
        .spawn(move || {
            // A fault in here must not take the whole app down.
            let run = std::panic::AssertUnwindSafe(|| run(&shared, options, timing));
            let end = std::panic::catch_unwind(run).unwrap_or_else(|_| Some("something went wrong in the app. Please connect again".into()));
            *lock(&shared.input) = None;
            *lock(&shared.question) = None;
            shared.set_status(Status::Closed(end));
        })
        .map_err(|e| format!("could not start: {e}"))?;
    Ok(Session { sh })
}

impl Session {
    /// Sends typed text as it is. False if it was dropped: there is no
    /// connection now, or the server has stopped reading.
    pub fn write(&self, data: &[u8]) -> bool {
        // Typing goes back to the newest lines.
        lock(&self.sh.term).to_newest();
        self.sh.send(data.to_vec(), MAX_WAITING)
    }

    pub fn key(&self, key: TermKey, mods: Mods) -> bool {
        let app_cursor = lock(&self.sh.term).app_cursor();
        key_bytes(key, mods, app_cursor).is_some_and(|b| self.write(&b))
    }

    pub fn paste(&self, text: &str) -> bool {
        let bracketed = lock(&self.sh.term).bracketed_paste();
        self.write(&paste_bytes(text, bracketed))
    }

    /// The new size of the terminal, in characters.
    pub fn resize(&self, cols: u16, rows: u16) {
        let new = clamp_size(cols, rows);
        self.sh.size.send_if_modified(|size| {
            let changed = *size != new;
            if changed {
                *size = new;
                lock(&self.sh.term).resize(new.0, new.1);
            }
            changed
        });
    }

    /// Looks `lines` further back (negative: forward again). A full-screen
    /// program such as less gets arrow keys instead.
    pub fn scroll(&self, lines: i32) {
        let mut term = lock(&self.sh.term);
        if !term.full_screen_program() {
            return term.scroll(lines);
        }
        let key = if lines > 0 { TermKey::Up } else { TermKey::Down };
        let bytes = key_bytes(key, Mods::default(), term.app_cursor()).unwrap_or_default();
        drop(term);
        self.sh.send(bytes.repeat(lines.unsigned_abs().min(10) as usize), MAX_WAITING);
    }

    /// The screen as it is now.
    pub fn screen(&self) -> Screen {
        // First, so that what comes while copying is told again.
        self.sh.told.store(false, Ordering::SeqCst);
        lock(&self.sh.term).snapshot()
    }

    /// The text between two places (row, column) on the screen, for copying.
    pub fn text(&self, from: (u16, u16), to: (u16, u16)) -> String {
        lock(&self.sh.term).text(from, to)
    }

    pub fn status(&self) -> Status {
        lock(&self.sh.status).clone()
    }

    /// Answers a question. False if it isn't waiting any more.
    pub fn answer(&self, id: u64, answer: Answer) -> bool {
        let mut q = lock(&self.sh.question);
        match q.take_if(|(waiting, _)| *waiting == id) {
            Some((_, tx)) => tx.send(answer).is_ok(),
            None => false,
        }
    }

    /// Ends the connection. `Status::Closed` follows shortly.
    pub fn close(&self) {
        self.sh.stop.send_replace(true);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

/// The session's thread. Returns why it ended, if not as wished.
fn run(sh: &Arc<Shared>, options: Options, timing: Timing) -> Option<String> {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => return Some(format!("could not start: {e}")),
    };
    let mut stop = sh.stop.subscribe();
    let end = rt.block_on(async {
        tokio::select! {
            biased;
            _ = stop.wait_for(|s| *s) => None,
            end = supervise(sh, options, timing) => end,
        }
    });
    // Not waiting for a name that is still being looked up.
    rt.shutdown_background();
    end
}

async fn supervise(sh: &Arc<Shared>, mut opt: Options, timing: Timing) -> Option<String> {
    if opt.forward_agent {
        sh.notice("Forwarding the ssh-agent isn't possible here, so it is off.");
    }
    if !opt.extra_args.trim().is_empty() {
        sh.notice("Extra ssh args only work on a computer, so they aren't used.");
    }
    if opt.username.trim().is_empty() {
        let server = known_hosts::name(&opt.host, opt.port);
        match sh.ask(Question::Username { server }).await {
            Answer::Text(name) if !name.trim().is_empty() => opt.username = name.to_string(),
            _ => return Some(Fail::Cancelled.message()),
        }
    }
    opt.username = opt.username.trim().to_string();
    let mut key = KeyState::NotRead;
    let (mut attempt, mut was_connected) = (0, false);
    loop {
        let started = Instant::now();
        let mut logged_in = false;
        let end = one_connection(sh, &opt, timing, &mut key, &mut logged_in).await;
        *lock(&sh.input) = None;
        was_connected |= logged_in;
        if logged_in && started.elapsed() > UP_AFTER {
            attempt = 0; // it was up for a while: start counting afresh
        }
        sh.print("\r\n");
        match decide(&end, opt.auto_reconnect, attempt, was_connected) {
            Next::Done(reason) => {
                sh.notice(&end.map_or("SSH ended.".into(), |code| format!("SSH ended (exit code {code}).")));
                if let Some(r) = &reason {
                    sh.notice(r);
                }
                return reason;
            }
            Next::Reconnect => {
                attempt += 1;
                let wait = backoff(attempt);
                sh.notice(&format!("Connection failed or lost \u{2013} reconnecting in {wait} s (attempt {attempt})\u{2026}"));
                if let Err(why) = &end {
                    sh.notice(&why.message());
                }
                sh.set_status(Status::Reconnecting(format!("attempt {attempt}/{MAX_ATTEMPTS}")));
                tokio::time::sleep(timing.second * wait).await;
            }
        }
    }
}

/// Connects, logs in and runs the shell until it ends: Ok with its exit code.
async fn one_connection(sh: &Arc<Shared>, opt: &Options, timing: Timing, key: &mut KeyState, logged_in: &mut bool) -> Result<u32, Fail> {
    let forwards = forward::parse(&opt.forwards).ok_or(Problem::Settings)?;
    let jumps = login::parse_jump(&opt.jump_host, &opt.username).filter(|j| j.len() <= MAX_JUMPS).ok_or(Problem::Settings)?;
    let server = Hop { user: opt.username.clone(), host: opt.host.clone(), port: opt.port };
    let mut hops: VecDeque<Hop> = jumps.into();
    // Each connection runs through the one before it, so all are kept.
    let mut links: Vec<Link> = Vec::new();
    let link = loop {
        let jump = hops.pop_front();
        let (hop, legacy) = (jump.as_ref().unwrap_or(&server), opt.legacy_algorithms && jump.is_none());
        let opening = async {
            let stream: Box<dyn login::Stream> = match links.last() {
                None => Box::new(login::dial(&hop.host, hop.port, timing.connect, opt.keepalive).await?),
                Some(via) => via.onward(hop, timing.connect).await?,
            };
            let mut link = Link::open(sh, opt, hop, legacy, timing, stream).await?;
            let password = (jump.is_none() && !opt.password.is_empty()).then(|| opt.password.clone());
            login::log_in(sh, &mut link, hop, &opt.key, key, password, legacy).await?;
            Ok(link)
        };
        let link = opening.await.map_err(|e: Fail| e.at(jump.as_ref()))?;
        if jump.is_none() {
            break link;
        }
        links.push(link);
    };
    *logged_in = true;
    sh.set_status(Status::Connected);
    shell(sh, opt, link, forwards).await
}

async fn shell(sh: &Arc<Shared>, opt: &Options, link: Link, forwards: Vec<forward::Forward>) -> Result<u32, Fail> {
    let Link { handle, news, ports, incoming } = link;
    let handle = Arc::new(handle);
    let lost = || lock(&news.ended).clone().unwrap_or(Problem::Lost.into());
    let mut tasks = JoinSet::new(); // all of it ends with this function

    let mut size = sh.size.subscribe();
    let (cols, rows) = *size.borrow_and_update();
    let refused = |e| match e {
        russh::Error::ChannelOpenFailure(_) => Fail::Text("the server didn't allow a terminal".into()),
        _ => lost(),
    };
    let (mut from_server, to_server) = handle.channel_open_session().await.map_err(refused)?.split();
    let to_server = Arc::new(to_server);
    let command = match opt.tmux_session.trim() {
        "" => opt.remote_command.trim().to_string(),
        tmux => format!("tmux new-session -A -s {tmux}"),
    };
    let asked = async {
        to_server.request_pty(true, "xterm-256color", cols.into(), rows.into(), 0, 0, &[(Pty::IUTF8, 1)]).await?;
        if command.is_empty() {
            to_server.request_shell(true).await
        } else {
            to_server.exec(true, command).await
        }
    };
    asked.await.map_err(|_| lost())?;

    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let waiting = Arc::new(AtomicUsize::new(0));
    *lock(&sh.input) = Some(Input { tx, waiting: waiting.clone() });
    let writer = to_server.clone();
    tasks.spawn(async move {
        while let Some(data) = rx.recv().await {
            let n = data.len();
            if writer.data_bytes(data).await.is_err() {
                return;
            }
            waiting.fetch_sub(n, Ordering::SeqCst);
        }
    });
    tasks.spawn(async move {
        while size.changed().await.is_ok() {
            let (cols, rows) = *size.borrow_and_update();
            if to_server.window_change(cols.into(), rows.into(), 0, 0).await.is_err() {
                return;
            }
        }
    });
    {
        let (sh, handle) = (sh.clone(), handle.clone());
        // On the side: a server slow to allow a forward doesn't hold up the shell.
        tasks.spawn(async move {
            let mut running = JoinSet::new();
            forward::start(&sh, &handle, forwards, &ports, incoming, &mut running).await;
            while running.join_next().await.is_some() {}
        });
    }

    let (mut answers, mut code, mut killed) = (0, None, false);
    loop {
        match from_server.wait().await {
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => sh.show(&data).await,
            Some(ChannelMsg::Success) => answers += 1,
            Some(ChannelMsg::Failure) => {
                answers += 1;
                match answers {
                    1 => sh.notice("The server didn't give a full terminal, so some programs may look wrong."),
                    2 => return Err(Fail::Text("the server didn't start the shell or command".into())),
                    _ => {}
                }
            }
            Some(ChannelMsg::ExitStatus { exit_status }) => code = Some(exit_status),
            Some(ChannelMsg::ExitSignal { .. }) => killed = true,
            Some(ChannelMsg::Close) | None => break,
            Some(_) => {}
        }
    }
    match code {
        Some(c) => Ok(c),
        // The shell was closed properly, by a server that doesn't give codes.
        None if !killed && !handle.is_closed() => Ok(0),
        None => Err(lost()),
    }
}
