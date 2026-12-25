//! Built-in SSH terminal tab: OpenSSH's ssh.exe runs inside a ConPTY, its
//! output is parsed by a vt100 emulator and drawn with egui.

use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use eframe::egui::{self, vec2, Color32, Event, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke};
use zeroize::Zeroizing;

use crate::theme;
use crate::conpty::{self, Pty};
use crate::launch::{self, ResolvedCreds};
use crate::store::Session;
use crate::tabs::{behind_dialog, TabHost, TabSession, TabStatus, Wake, LINK_CHANGED, NOT_CONNECTED};
use rustremote::fill::{Fill, Press, Target, Way};
use rustremote::{osc_cap::OscCap, NAME};

const SCROLLBACK: usize = 5000;
const MAX_ATTEMPTS: u32 = 30;
/// A session that lasted this long was really connected (ssh itself gives up
/// connecting after 30 s), so its drop starts the count afresh.
const UP_AFTER: Duration = Duration::from_secs(45);
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(120);
const MAX_LOG: usize = 200;
/// Fast output is drawn at most this often.
const REDRAW: Duration = Duration::from_millis(16);
const PAD: f32 = 4.0;
const FONT_SIZE: f32 = 14.0;
use crate::theme::term::{BACK as DEF_BG, TEXT as DEF_FG};
const INITIAL_SIZE: (u16, u16) = (120, 30);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn nz(n: u16) -> std::num::NonZeroU16 {
    std::num::NonZeroU16::new(n).unwrap_or(std::num::NonZeroU16::MIN)
}

// ------------------------------------------------------------ pure helpers --

/// Bytes to send for a non-text key press (text arrives as `Event::Text`).
pub fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let md = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
    let cursor = |c: char| -> String {
        if md > 1 {
            format!("\x1b[1;{md}{c}")
        } else if app_cursor {
            format!("\x1bO{c}")
        } else {
            format!("\x1b[{c}")
        }
    };
    let tilde = |n: u8| -> String {
        if md > 1 {
            format!("\x1b[{n};{md}~")
        } else {
            format!("\x1b[{n}~")
        }
    };
    let ss3 = |c: char| -> String {
        if md > 1 {
            format!("\x1b[1;{md}{c}")
        } else {
            format!("\x1bO{c}")
        }
    };
    let s: String = match key {
        Key::ArrowUp => cursor('A'),
        Key::ArrowDown => cursor('B'),
        Key::ArrowRight => cursor('C'),
        Key::ArrowLeft => cursor('D'),
        Key::Home => cursor('H'),
        Key::End => cursor('F'),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 => ss3('P'),
        Key::F2 => ss3('Q'),
        Key::F3 => ss3('R'),
        Key::F4 => ss3('S'),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        Key::Enter => (if m.alt { "\x1b\r" } else { "\r" }).into(),
        Key::Backspace => {
            return Some(if m.ctrl {
                vec![0x08]
            } else if m.alt {
                vec![0x1b, 0x7f]
            } else {
                vec![0x7f]
            })
        }
        Key::Tab => (if m.shift { "\x1b[Z" } else { "\t" }).into(),
        Key::Escape => "\x1b".into(),
        _ => {
            // Control characters. Ctrl+Alt together is AltGr on many layouts: leave that to text.
            if !m.ctrl || m.alt {
                return None;
            }
            let b = match key {
                Key::Space => 0,
                Key::OpenBracket => 0x1b,
                Key::Backslash => 0x1c,
                Key::CloseBracket => 0x1d,
                Key::Minus => 0x1f,
                k => {
                    let n = k.name().as_bytes();
                    if n.len() == 1 && n[0].is_ascii_alphabetic() {
                        n[0].to_ascii_uppercase() - b'A' + 1
                    } else {
                        return None;
                    }
                }
            };
            return Some(vec![b]);
        }
    };
    Some(s.into_bytes())
}

/// True if the text before the cursor looks like a password prompt
/// ("user@host's password:", "Password:", "Password for user@host:").
/// Key passphrase prompts are deliberately not matched.
pub fn is_password_prompt(line: &str) -> bool {
    let t = line.trim_end().to_lowercase();
    t.ends_with(':') && t.contains("password") && !t.starts_with("debug") && !t.contains("(yes/no")
}

/// Does the line before the cursor ask for something a login has? Otherwise
/// what is typed shows on the screen and may stay in the shell's history.
fn asks_for_login(line: &str) -> bool {
    let t = line.trim_end().to_lowercase();
    t.ends_with(':') && ["password", "passphrase", "passcode", "pin", "code", "username", "login", "user"].iter().any(|w| t.contains(w))
}

/// Bytes for pasting `text` (bracketed if the application enabled it).
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let t = text.replace("\r\n", "\r").replace('\n', "\r").replace("\x1b[201~", "");
    // Copied text can hide control codes that act like key presses.
    let t: String = t.chars().filter(|c| !c.is_control() || matches!(c, '\r' | '\t')).collect();
    if bracketed {
        format!("\x1b[200~{t}\x1b[201~").into_bytes()
    } else {
        t.into_bytes()
    }
}

/// True if the screen ends with ssh's own words for a refused login. Once
/// logged in, a shell prompt and ssh's "connection closed" follow anything
/// a program printed.
fn login_refused(screen: &str) -> bool {
    let end = tail(screen, 3);
    let final_refusal = end
        .rfind("permission denied (")
        .and_then(|i| end[i + "permission denied (".len()..].strip_suffix(")."))
        .is_some_and(|methods| !methods.contains(')'));
    // The server may instead hang up after a wrong password.
    final_refusal || end.contains("permission denied, please try again.") || end.contains("too many authentication failures")
}

/// Why ssh ended with an error, judged from the last things it printed.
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
}

impl Problem {
    pub fn message(self) -> &'static str {
        match self {
            Problem::Auth => "authentication failed (permission denied): check the user name, password or key",
            Problem::HostKeyChanged => "this computer's key has changed. That is normal after a reinstall, but it can also mean that someone answers in its place. If you know why it changed, click \"Reconnect\" to forget the old key",
            Problem::HostKeyRejected => "this computer's key wasn't accepted, so nothing was sent. Reconnect to be asked again",
            Problem::Refused => "connection refused: check the port, and that SSH is turned on at the server",
            Problem::Timeout => "no answer from the server (timed out): check the address, that it is on, and any firewall or VPN",
            Problem::Dns => "the host name couldn't be found (DNS): check the spelling and your network or VPN",
            Problem::Unreachable => "the server can't be reached from this network",
            Problem::OldAlgorithms => "the server only offers old algorithms. Edit the session and turn on \"Allow old, weak algorithms\"",
            Problem::Settings => "ssh didn't accept the session's settings: check the port forwards and extra ssh args",
            Problem::Lost => "the connection was lost",
        }
    }

    /// Is this why a session ended?
    pub fn is(self, why: &str) -> bool {
        why.contains(self.message())
    }

    /// Trying again can't help: it needs the user.
    fn is_final(self) -> bool {
        matches!(self, Problem::Auth | Problem::HostKeyChanged | Problem::HostKeyRejected | Problem::OldAlgorithms | Problem::Settings)
    }

    /// The connection was never made.
    fn never_got_there(self) -> bool {
        matches!(self, Problem::Refused | Problem::Timeout | Problem::Dns | Problem::Unreachable)
    }
}

/// The last `n` rows with text, joined as a long message may be split over rows.
fn tail(screen: &str, n: usize) -> String {
    let figures = |l: &str| l.starts_with("Transferred: ") || l.starts_with("Bytes per second");
    let mut last: Vec<&str> = screen.lines().rev().filter(|l| !l.trim().is_empty() && !figures(l)).take(n).collect();
    last.reverse();
    last.concat().trim_end().to_ascii_lowercase()
}

pub fn diagnose(screen: &str) -> Option<Problem> {
    let (last, end) = (tail(screen, 1), tail(screen, 4));
    let has = |t: &str| end.contains(t);
    // After a login, ssh's own goodbye follows anything a program printed.
    if ["client_loop:", "timeout, server ", "read from remote host"].iter().any(|t| last.contains(t))
        || (last.starts_with("connection to ") && last.contains("closed"))
    {
        return Some(if login_refused(screen) { Problem::Auth } else { Problem::Lost });
    }
    Some(if login_refused(screen) {
        Problem::Auth
    } else if last.contains("host key verification failed") {
        if screen.to_ascii_lowercase().contains("remote host identification has changed") {
            Problem::HostKeyChanged
        } else {
            Problem::HostKeyRejected
        }
    } else if has("ssh: could not resolve hostname") {
        Problem::Dns
    } else if has("connect failed: connection refused") || (has("ssh: connect to host") && has("refused")) {
        Problem::Refused
    } else if has("during banner exchange") || (has("ssh: connect to host") && has("timed out")) {
        Problem::Timeout
    } else if has("ssh: connect to host") {
        Problem::Unreachable
    } else if has("unable to negotiate with") {
        Problem::OldAlgorithms
    } else if has("bad configuration option") || has("forwarding specification") || has("unknown option --") {
        Problem::Settings
    } else if has("connection closed by") || has("connection reset") || has("broken pipe") {
        Problem::Lost
    } else {
        return None;
    })
}

#[derive(Debug, PartialEq)]
pub enum Next {
    Done(Option<String>),
    Reconnect,
}

/// What to do when ssh ended. `attempt` = reconnects already made,
/// `was_connected` = this attempt or an earlier one logged in.
pub fn decide(code: u32, auto_reconnect: bool, attempt: u32, problem: Option<Problem>, was_connected: bool) -> Next {
    let why = || problem.map_or("connection failed or lost (ssh exit code 255)", Problem::message).to_string();
    match code {
        0 => Next::Done(None),
        255 if problem.is_some_and(Problem::is_final) => Next::Done(Some(why())),
        // Reconnecting is for a session that was working and then dropped.
        255 if !was_connected => Next::Done(Some(why())),
        255 if auto_reconnect && attempt < MAX_ATTEMPTS => Next::Reconnect,
        255 if auto_reconnect => Next::Done(Some(format!("gave up after {MAX_ATTEMPTS} attempts: {}", why()))),
        255 => Next::Done(Some(why())),
        c => Next::Done(Some(format!("ssh exited with code {c}"))),
    }
}

/// Seconds to wait before reconnect number `attempt`: 3, 6, 12, 24, then 30.
fn backoff(attempt: u32) -> u64 {
    (3u64 << attempt.saturating_sub(1).min(4)).min(30)
}

fn sel_order(a: (u16, u16), b: (u16, u16)) -> ((u16, u16), (u16, u16)) {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn idx_color(i: u8) -> Color32 {
    match i {
        0..=15 => theme::term::NAMED[i as usize],
        16..=231 => {
            let v = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
            let n = i - 16;
            Color32::from_rgb(v(n / 36), v((n / 6) % 6), v(n % 6))
        }
        _ => {
            let g = 8 + 10 * (i - 232);
            Color32::from_rgb(g, g, g)
        }
    }
}

fn resolve(c: vt100::Color, default: Color32, bold: bool) -> Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) => idx_color(if bold && i < 8 { i + 8 } else { i }),
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

// ------------------------------------------------------------ shared state --

struct Shared {
    parser: Mutex<vt100::Parser>,
    /// In front of the parser, and like it kept when the session reconnects.
    cap: Mutex<OscCap>,
    status: Mutex<TabStatus>,
    log: Mutex<Vec<String>>,
    pty: Mutex<Option<Pty>>,
    size: Mutex<(u16, u16)>,
    stop: AtomicBool,
    /// A line shown above the terminal.
    notice: Mutex<Option<&'static str>>,
    /// Counts connections, so a login picked for one isn't typed into the next.
    link: AtomicU64,
    /// Another tab is in front, or the window is minimised.
    hidden: AtomicBool,
    /// When the last redraw for new output is or was due.
    redraw: Mutex<Option<Instant>>,
}

fn shared(cols: u16, rows: u16) -> Arc<Shared> {
    Arc::new(Shared {
        parser: Mutex::new(vt100::Parser::new(nz(rows), nz(cols), SCROLLBACK)),
        cap: Mutex::default(),
        status: Mutex::new(TabStatus::Connecting),
        log: Mutex::new(Vec::new()),
        pty: Mutex::new(None),
        size: Mutex::new((cols, rows)),
        stop: AtomicBool::new(false),
        notice: Mutex::new(None),
        hidden: AtomicBool::new(false),
        redraw: Mutex::new(None),
        link: AtomicU64::new(0),
    })
}

impl Shared {
    fn set_status(&self, s: TabStatus) {
        *lock(&self.status) = s;
    }
    fn log(&self, line: String) {
        let mut l = lock(&self.log);
        l.push(line);
        let excess = l.len().saturating_sub(MAX_LOG);
        l.drain(..excess);
    }
    fn show(&self, parser: &mut vt100::Parser, data: &[u8]) {
        lock(&self.cap).feed(data, |d| parser.process(d));
    }
    /// Writes text straight into the terminal (not to ssh).
    fn print(&self, ctx: &Wake, text: &str) {
        self.show(&mut lock(&self.parser), text.as_bytes());
        ctx.request_repaint();
    }
    /// There is new output to draw. After a pause (a typed letter coming
    /// back) at once, during a flood 60 times a second, and not at all while
    /// nobody can see it.
    fn new_output(&self, wake: &Wake) {
        if self.hidden.load(Ordering::SeqCst) {
            return;
        }
        let now = Instant::now();
        let mut redraw = lock(&self.redraw);
        let due = match *redraw {
            Some(t) if t > now => return, // that one will show this too
            Some(t) => now.max(t + REDRAW),
            None => now,
        };
        *redraw = Some(due);
        drop(redraw);
        wake.request_repaint_after(due - now);
    }
    fn kill(&self) {
        if let Some(p) = lock(&self.pty).take() {
            p.kill();
            p.close();
        }
    }
}

/// On a Mac, Cmd+C and Cmd+V copy and paste; Ctrl+C goes to the terminal.
const MAC: bool = cfg!(target_os = "macos");

struct Launch {
    cmdline: Vec<String>,
    password: Zeroizing<String>,
    auto_reconnect: bool,
    /// ssh.exe, its arguments and the host: to find out whose password it is.
    target: Option<(std::path::PathBuf, Vec<String>, String)>,
    /// ssh will say when the login succeeded. If it won't, any output counts
    /// as connected.
    reports_login: bool,
    /// The session's SSH settings, for a jump host.
    options: Option<crate::store::SshOptions>,
    /// Has the key from the vault, for as long as the tab connects.
    #[allow(dead_code)]
    agent: Option<crate::ssh_agent::Agent>,
}

/// The saved password is only typed this soon after ssh starts. Later on, a
/// matching line comes from a program on the server, not from ssh's login.
const PASSWORD_WINDOW: Duration = Duration::from_secs(120);

/// Reads the pseudo console until it closes; types the saved password once.
/// Returns what went wrong, going by what ssh said last, and whether the login
/// succeeded (only known with `reports_login`).
fn pump(sh: &Shared, ctx: &Wake, pty: &Pty, cfg: &Launch, host: &str) -> (Option<Problem>, bool) {
    let started = Instant::now();
    let mut rd = pty.reader();
    let mut buf = [0u8; 8192];
    let mut pw_sent = cfg.password.is_empty();
    let mut first = true;
    let mut logged_in = false;
    let mut seen = Vec::new(); // the end of what came before, for the login line
    loop {
        let n = match rd.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let chunk = &buf[..n];
        let now_in = cfg.reports_login && !logged_in && {
            let mark = launch::LOGGED_IN.as_bytes();
            seen.extend_from_slice(chunk);
            let found = seen.windows(mark.len()).any(|w| w == mark);
            seen.drain(..seen.len().saturating_sub(mark.len() - 1));
            found
        };
        logged_in |= now_in;
        if now_in || (first && !cfg.reports_login) {
            first = false;
            let mut st = lock(&sh.status);
            if matches!(*st, TabStatus::Connecting | TabStatus::Reconnecting(_)) {
                *st = TabStatus::Connected;
            }
        }
        let mut reply: Vec<u8> = Vec::new();
        let mut type_pw = false;
        {
            let mut p = lock(&sh.parser);
            sh.show(&mut p, chunk);
            let scr = p.screen();
            let (row, col) = scr.cursor_position();
            // ConPTY asks for the cursor position at start-up and waits for the answer.
            if chunk.windows(4).any(|w| w == b"\x1b[6n") {
                reply = format!("\x1b[{};{}R", row + 1, col + 1).into_bytes();
            }
            let line = if pw_sent { String::new() } else { scr.contents_between(row, 0, row, col) };
            if !pw_sent && started.elapsed() < PASSWORD_WINDOW && is_password_prompt(&line) && launch::prompt_names_host(&line, host) {
                type_pw = true;
                pw_sent = true;
            }
        }
        if !reply.is_empty() {
            let _ = pty.write_all(&reply);
        }
        if type_pw {
            // Give ssh a moment to switch off echo before the password goes in.
            std::thread::sleep(Duration::from_millis(150));
            let _ = pty.write_all(Zeroizing::new(format!("{}\r", cfg.password.as_str())).as_bytes());
        }
        sh.new_output(ctx);
    }
    // Judged on what ssh said last, so "permission denied" from a command run
    // during the session doesn't count.
    let mut p = lock(&sh.parser);
    let back = p.screen().scrollback();
    p.screen_mut().set_scrollback(0);
    let text = p.screen().contents();
    p.screen_mut().set_scrollback(back);
    (diagnose(&text), logged_in)
}

fn supervise(sh: Arc<Shared>, ctx: Wake, mut cfg: Launch) {
    let mut attempt = 0u32;
    let mut was_connected = false;
    let mut host = String::new();
    let mut _rules = None; // the file goes when the session ends
    if let Some((ssh, args, name)) = cfg.target.as_ref() {
        let route = launch::ssh_route(ssh, args, name);
        if let Some(o) = cfg.options.as_ref().filter(|_| route.jump) {
            match launch::JumpRules::apply(o, &mut cfg.cmdline, 1) {
                Ok(r) => _rules = Some(r),
                Err(e) => {
                    let msg = format!("{e:#}");
                    sh.set_status(TabStatus::Closed(Some(msg.clone())));
                    sh.log(msg);
                    ctx.request_repaint();
                    return;
                }
            }
        }
        if route.proxied && !cfg.password.is_empty() {
            // The saved password stays here: the user types it.
            cfg.password = Zeroizing::default();
            *lock(&sh.notice) = Some(launch::PROXY_NOTICE);
            sh.log(launch::PROXY_NOTICE.to_string());
        }
        host = route.host;
    }
    loop {
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        let (cols, rows) = *lock(&sh.size);
        let pty = match Pty::spawn(&cfg.cmdline, cols, rows, None, &[("TERM", "xterm-256color")]) {
            Ok(p) => p,
            Err(e) => {
                let msg = format!("could not start: {e}");
                sh.print(&ctx, &format!("\r\n\x1b[31m[{NAME}] {msg}\x1b[0m\r\n"));
                sh.set_status(TabStatus::Closed(Some(msg.clone())));
                sh.log(msg);
                return;
            }
        };
        sh.link.fetch_add(1, Ordering::SeqCst);
        *lock(&sh.pty) = Some(pty.clone());
        if sh.stop.load(Ordering::SeqCst) {
            sh.kill();
            return;
        }
        // The tab may have been resized while ssh was starting.
        let (cols, rows) = *lock(&sh.size);
        let _ = pty.resize(cols, rows);
        sh.log(format!("ssh started (attempt {})", attempt + 1));
        let started = Instant::now();
        let waiter = {
            let p = pty.clone();
            std::thread::spawn(move || {
                let c = p.wait();
                p.close();
                c
            })
        };
        let (problem, logged_in) = pump(&sh, &ctx, &pty, &cfg, &host);
        let code = waiter.join().unwrap_or(u32::MAX);
        *lock(&sh.pty) = None;
        if sh.stop.load(Ordering::SeqCst) {
            return;
        }
        sh.log(format!("ssh exited with code {code}"));
        let lasted = started.elapsed() > UP_AFTER && !problem.is_some_and(Problem::never_got_there);
        let worked = if cfg.reports_login { logged_in } else { lasted };
        was_connected |= worked;
        if worked && started.elapsed() > UP_AFTER {
            attempt = 0; // it was up for a while: start counting afresh
        }
        match decide(code, cfg.auto_reconnect, attempt, problem, was_connected) {
            Next::Done(reason) => {
                sh.print(&ctx, &format!("\r\n\x1b[33m[{NAME}] SSH ended (exit code {code}).\x1b[0m\r\n"));
                if let Some(r) = &reason {
                    sh.print(&ctx, &format!("\x1b[33m[{NAME}] {r}\x1b[0m\r\n"));
                    sh.log(r.clone());
                }
                sh.set_status(TabStatus::Closed(reason));
                ctx.request_repaint();
                return;
            }
            Next::Reconnect => {
                attempt += 1;
                let wait = backoff(attempt);
                let why = problem.unwrap_or(Problem::Lost).message();
                sh.log(why.to_string());
                sh.print(&ctx, &format!("\r\n\x1b[33m[{NAME}] Connection failed or lost \u{2013} reconnecting in {wait} s (attempt {attempt})\u{2026}\r\n[{NAME}] {why}\x1b[0m\r\n"));
                sh.set_status(TabStatus::Reconnecting(format!("attempt {attempt}/{MAX_ATTEMPTS}")));
                let until = Instant::now() + Duration::from_secs(wait);
                while Instant::now() < until {
                    if sh.stop.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
}

// ---------------------------------------------------------------- the tab --

pub struct SshTab {
    sh: Arc<Shared>,
    wake: Wake,
    tx: Sender<Vec<u8>>,
    id: egui::Id,
    sel: Option<((u16, u16), (u16, u16))>,
    scroll_acc: f32,
    applied: (u16, u16),
    pending: Option<((u16, u16), Instant)>,
    laid_out: bool,
    focused_once: bool,
}

impl SshTab {
    pub fn start(s: &Session, c: &ResolvedCreds, ctx: &egui::Context) -> Result<Self> {
        let ssh = launch::find_ssh().ok_or_else(|| {
            anyhow!(launch::NO_SSH)
        })?;
        // The terminal can re-prompt, so the one-attempt limit meant for askpass isn't wanted.
        let mut args = Vec::new();
        let mut it = launch::ssh_args(s, c).into_iter().peekable();
        while let Some(a) = it.next() {
            if a == "-o" && it.peek().map(String::as_str) == Some("NumberOfPasswordPrompts=1") {
                it.next();
            } else {
                args.push(a);
            }
        }
        let agent = crate::ssh_agent::for_session(s, &c.username)?;
        if let Some(a) = &agent {
            a.fit(&mut args);
        }
        let reports_login = launch::add_login_report(&mut args, s);
        let cmdline = conpty::command_line(&ssh.to_string_lossy(), &args);
        Ok(Self::launch(Launch {
            reports_login,
            cmdline,
            password: Zeroizing::new(c.password.clone()),
            auto_reconnect: s.ssh.auto_reconnect,
            target: Some((ssh, args, s.host.clone())),
            options: Some(s.ssh.clone()),
            agent,
        }, ctx))
    }

    /// Runs an arbitrary command line (e.g. a local shell) in the terminal.
    #[allow(dead_code)]
    pub fn start_command(cmdline: &[&str], ctx: &egui::Context) -> Self {
        Self::launch(Launch { cmdline: cmdline.iter().map(|a| a.to_string()).collect(), password: Zeroizing::default(), auto_reconnect: false, target: None, reports_login: false, options: None, agent: None }, ctx)
    }

    fn launch(cfg: Launch, ctx: &egui::Context) -> Self {
        let wake = Wake::new(ctx);
        let (cols, rows) = INITIAL_SIZE;
        let sh = shared(cols, rows);
        {
            let (sh, wake) = (sh.clone(), wake.clone());
            std::thread::spawn(move || supervise(sh, wake, cfg));
        }
        // Input goes through a thread so the UI never blocks on a full pipe.
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        {
            let sh = sh.clone();
            std::thread::spawn(move || {
                while let Ok(data) = rx.recv() {
                    let pty = lock(&sh.pty).clone();
                    if let Some(p) = pty {
                        let _ = p.write_all(&data);
                    }
                }
            });
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        SshTab {
            sh,
            wake,
            tx,
            id: egui::Id::new(("rustremote-term", NEXT.fetch_add(1, Ordering::Relaxed))),
            sel: None,
            scroll_acc: 0.0,
            applied: (cols, rows),
            pending: None,
            laid_out: false,
            focused_once: false,
        }
    }

    fn send(&self, data: Vec<u8>) {
        let _ = self.tx.send(data);
    }

    fn set_scrollback(&self, n: usize) {
        lock(&self.sh.parser).screen_mut().set_scrollback(n);
    }

    fn apply_size(&mut self, cols: u16, rows: u16) {
        self.applied = (cols, rows);
        *lock(&self.sh.size) = (cols, rows);
        lock(&self.sh.parser).set_size(nz(rows), nz(cols));
        if let Some(p) = lock(&self.sh.pty).clone() {
            let _ = p.resize(cols, rows);
        }
        self.sel = None;
    }

    fn selection_text(&self) -> Option<String> {
        let (a, b) = self.sel?;
        let ((r1, c1), (r2, c2)) = sel_order(a, b);
        let t = lock(&self.sh.parser).screen().contents_between(r1, c1, r2, c2.saturating_add(1));
        let t = t.trim_end().to_string();
        (!t.is_empty()).then_some(t)
    }

    fn paste(&mut self, text: &str) {
        let bracketed = lock(&self.sh.parser).screen().bracketed_paste();
        self.set_scrollback(0);
        self.send(paste_bytes(text, bracketed));
    }

    /// Keyboard input: jump back to the live screen and send it.
    fn user_input(&mut self, data: Vec<u8>) {
        self.sel = None;
        if lock(&self.sh.parser).screen().scrollback() != 0 {
            self.set_scrollback(0);
        }
        self.send(data);
    }

    fn handle_events(&mut self, ui: &egui::Ui) {
        let (events, mods) = ui.input(|i| (i.events.clone(), i.modifiers));
        let app_cursor = lock(&self.sh.parser).screen().application_cursor();
        for ev in events {
            match ev {
                Event::Text(t) => {
                    let mut b = Vec::new();
                    if mods.alt && !mods.ctrl && !MAC { // Option types special characters on a Mac
                        b.push(0x1b);
                    }
                    b.extend_from_slice(t.as_bytes());
                    self.user_input(b);
                }
                // egui turns Ctrl+C / Ctrl+X / Ctrl+V into these instead of key events.
                Event::Copy => {
                    if mods.shift || MAC {
                        if let Some(t) = self.selection_text() {
                            ui.ctx().copy_text(t);
                        }
                    } else {
                        self.user_input(vec![0x03]);
                    }
                }
                Event::Cut if MAC => {}
                // Windows reports Shift+Delete as "cut": it is a key for the terminal.
                Event::Cut if mods.shift && !mods.ctrl => self.user_input(b"\x1b[3;2~".to_vec()),
                Event::Cut => self.user_input(vec![0x18]),
                Event::Paste(t) => {
                    if mods.shift || MAC {
                        self.paste(&t);
                    } else {
                        self.user_input(vec![0x16]);
                    }
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    if modifiers.shift && !modifiers.ctrl && !modifiers.alt && matches!(key, Key::PageUp | Key::PageDown) {
                        let cur = lock(&self.sh.parser).screen().scrollback();
                        let step = (self.applied.1 as usize).saturating_sub(1).max(1);
                        self.set_scrollback(if key == Key::PageUp { cur + step } else { cur.saturating_sub(step) });
                        self.sel = None;
                    } else if let Some(b) = key_bytes(key, modifiers, app_cursor) {
                        self.user_input(b);
                    }
                }
                _ => {}
            }
        }
    }

    fn update_size(&mut self, ctx: &egui::Context, cols: u16, rows: u16) {
        if (cols, rows) == self.applied {
            self.pending = None;
            self.laid_out = true;
            return;
        }
        if !self.laid_out {
            // The very first layout applies at once.
            self.laid_out = true;
            self.apply_size(cols, rows);
            return;
        }
        let now = Instant::now();
        match self.pending {
            Some((p, since)) if p == (cols, rows) => {
                if now.duration_since(since) >= RESIZE_DEBOUNCE {
                    self.pending = None;
                    self.apply_size(cols, rows);
                } else {
                    ctx.request_repaint_after(RESIZE_DEBOUNCE);
                }
            }
            _ => {
                self.pending = Some(((cols, rows), now));
                ctx.request_repaint_after(RESIZE_DEBOUNCE);
            }
        }
    }

    fn handle_mouse(&mut self, ui: &egui::Ui, resp: &egui::Response, origin: Pos2, cw: f32, ch: f32) {
        let (maxc, maxr) = (self.applied.0.saturating_sub(1) as f32, self.applied.1.saturating_sub(1) as f32);
        let cell_at = |pos: Pos2| -> (u16, u16) {
            let c = ((pos.x - origin.x) / cw).floor().clamp(0.0, maxc) as u16;
            let r = ((pos.y - origin.y) / ch).floor().clamp(0.0, maxr) as u16;
            (r, c)
        };
        if resp.drag_started_by(PointerButton::Primary) {
            if let Some(p) = resp.interact_pointer_pos() {
                let c = cell_at(p);
                self.sel = Some((c, c));
            }
        }
        if resp.dragged_by(PointerButton::Primary) {
            if let (Some(p), Some(sel)) = (resp.interact_pointer_pos(), self.sel.as_mut()) {
                sel.1 = cell_at(p);
            }
        }
        if resp.drag_stopped() {
            if let Some(t) = self.selection_text() {
                ui.ctx().copy_text(t);
            }
        }
        if resp.clicked() {
            self.sel = None;
        }
        if resp.secondary_clicked() {
            if let Some(t) = arboard::Clipboard::new().ok().and_then(|mut c| c.get_text().ok()) {
                self.paste(&t);
            }
        }
        if !resp.hovered() {
            return;
        }
        let dy = ui.input(|i| i.raw_scroll_delta.y);
        if dy == 0.0 {
            return;
        }
        self.scroll_acc += dy / ch;
        let lines = self.scroll_acc.trunc();
        self.scroll_acc -= lines;
        let lines = lines as i32;
        if lines == 0 {
            return;
        }
        let (alt_screen, app) = {
            let p = lock(&self.sh.parser);
            (p.screen().alternate_screen(), p.screen().application_cursor())
        };
        if alt_screen {
            // Full-screen apps (less, vim) have no scrollback: send arrow keys.
            let key = if lines > 0 { Key::ArrowUp } else { Key::ArrowDown };
            for _ in 0..lines.unsigned_abs().min(10) {
                if let Some(b) = key_bytes(key, Modifiers::NONE, app) {
                    self.send(b);
                }
            }
        } else {
            let cur = lock(&self.sh.parser).screen().scrollback() as i32;
            self.set_scrollback((cur + lines).max(0) as usize);
            self.sel = None;
        }
    }

    fn paint(&self, ui: &egui::Ui, rect: Rect, origin: Pos2, cw: f32, ch: f32, focused: bool) {
        let font = FontId::monospace(FONT_SIZE);
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, DEF_BG);
        let parser = lock(&self.sh.parser);
        let screen = parser.screen();
        let (srows, scols) = screen.size();
        let (srows, scols) = (srows.get(), scols.get());
        for r in 0..srows {
            let y = origin.y + r as f32 * ch;
            let mut bg_run: Option<(u16, u16, Color32)> = None; // start col, width in cells, colour
            let mut run: Option<(u16, u16, String, Color32, bool)> = None; // start, cells, text, fg, underline
            let flush_bg = |bg: &mut Option<(u16, u16, Color32)>| {
                if let Some((s, w, c)) = bg.take() {
                    let x = origin.x + s as f32 * cw;
                    painter.rect_filled(Rect::from_min_size(Pos2::new(x, y), vec2(w as f32 * cw, ch)), 0.0, c);
                }
            };
            let flush_run = |run: &mut Option<(u16, u16, String, Color32, bool)>| {
                if let Some((s, w, text, fg, ul)) = run.take() {
                    let x = origin.x + s as f32 * cw;
                    if !text.trim().is_empty() {
                        painter.text(Pos2::new(x, y), egui::Align2::LEFT_TOP, text, font.clone(), fg);
                    }
                    if ul {
                        let ly = y + ch - 1.5;
                        painter.line_segment([Pos2::new(x, ly), Pos2::new(x + w as f32 * cw, ly)], Stroke::new(1.0_f32, fg));
                    }
                }
            };
            for col in 0..scols {
                let Some(cell) = screen.cell(r, col) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut fg = resolve(cell.fgcolor(), DEF_FG, cell.bold());
                let mut bg = resolve(cell.bgcolor(), DEF_BG, false);
                if cell.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if cell.dim() {
                    fg = fg.gamma_multiply(0.6);
                }
                let width = if cell.is_wide() { 2 } else { 1 };
                match &mut bg_run {
                    Some((s, w, c)) if *c == bg && *s + *w == col => *w += width,
                    _ => {
                        flush_bg(&mut bg_run);
                        if bg != DEF_BG {
                            bg_run = Some((col, width, bg));
                        }
                    }
                }
                let txt = if cell.has_contents() { cell.contents() } else { " " };
                let ul = cell.underline();
                if cell.is_wide() {
                    flush_run(&mut run);
                    run = Some((col, 2, txt.to_string(), fg, ul));
                    flush_run(&mut run);
                    continue;
                }
                match &mut run {
                    Some((s, w, text, rfg, rul)) if *rfg == fg && *rul == ul && *s + *w == col => {
                        text.push_str(txt);
                        *w += 1;
                    }
                    _ => {
                        flush_run(&mut run);
                        run = Some((col, 1, txt.to_string(), fg, ul));
                    }
                }
            }
            flush_bg(&mut bg_run);
            flush_run(&mut run);
        }

        if let Some((a, b)) = self.sel {
            let ((r1, c1), (r2, c2)) = sel_order(a, b);
            for r in r1..=r2.min(srows.saturating_sub(1)) {
                let s = if r == r1 { c1 } else { 0 };
                let e = if r == r2 { c2 } else { scols.saturating_sub(1) };
                if e >= s {
                    let x = origin.x + s as f32 * cw;
                    let y = origin.y + r as f32 * ch;
                    painter.rect_filled(
                        Rect::from_min_size(Pos2::new(x, y), vec2((e - s + 1) as f32 * cw, ch)),
                        0.0,
                        theme::term::selection(),
                    );
                }
            }
        }

        if screen.scrollback() == 0 && !screen.hide_cursor() {
            let (cr, cc) = screen.cursor_position();
            let r = Rect::from_min_size(Pos2::new(origin.x + cc as f32 * cw, origin.y + cr as f32 * ch), vec2(cw, ch));
            if focused {
                painter.rect_filled(r, 0.0, theme::term::cursor());
            } else {
                painter.rect_stroke(r, 0.0, Stroke::new(1.0_f32, DEF_FG), egui::StrokeKind::Inside);
            }
        }

        // Scroll position indicator while looking at history.
        let off = screen.scrollback();
        if off > 0 {
            let len = screen.scrollback_len().max(1);
            let total = (len + srows as usize) as f32;
            let h = (rect.height() * srows as f32 / total).max(16.0);
            let top = rect.top() + (rect.height() - h) * (1.0 - off as f32 / len as f32);
            painter.rect_filled(Rect::from_min_size(Pos2::new(rect.right() - 6.0, top), vec2(4.0, h)), 2.0, theme::term::SCROLL);
        }
    }
}

impl Drop for SshTab {
    fn drop(&mut self) {
        self.sh.stop.store(true, Ordering::SeqCst);
        self.sh.kill();
    }
}

/// What a login is in a terminal: the text itself. `Fill::check` has refused
/// line breaks and control codes, so nothing in it can act as a command.
fn login_text(fill: &Fill) -> Vec<u8> {
    let mut out = String::with_capacity(4 * (rustremote::fill::MAX + 1));
    for p in fill.presses() {
        match p {
            Press::Char(c) => out.push(c),
            Press::Tab => {} // two values are refused for a terminal
            Press::Enter => out.push('\r'),
        }
    }
    out.into_bytes()
}

impl TabSession for SshTab {
    fn fill_target(&mut self) -> Result<Target, String> {
        if self.status() != TabStatus::Connected {
            return Err(NOT_CONNECTED.into());
        }
        let p = lock(&self.sh.parser);
        let (row, col) = p.screen().cursor_position();
        // Scrolled back, the rows on screen aren't the ones being typed in.
        let asks = p.screen().scrollback() == 0 && asks_for_login(&p.screen().contents_between(row, 0, row, col));
        Ok(Target { link: self.sh.link.load(Ordering::SeqCst), way: Way::Terminal, asks })
    }

    fn type_login(&mut self, fill: Fill, link: u64) -> Result<(), String> {
        let t = self.fill_target()?;
        if t.link != link {
            return Err(LINK_CHANGED.into());
        }
        fill.check(t.way)?;
        self.user_input(login_text(&fill));
        self.focused_once = false; // focus the terminal again
        Ok(())
    }

    fn ui(&mut self, ui: &mut egui::Ui, host: &TabHost) {
        self.sh.hidden.store(ui.input(|i| i.viewport().minimized) == Some(true), Ordering::SeqCst);
        let font = FontId::monospace(FONT_SIZE);
        let (cw, ch) = ui.fonts(|f| (f.glyph_width(&font, 'M').max(1.0), f.row_height(&font).max(1.0)));
        if let Some(n) = *lock(&self.sh.notice) {
            theme::bar(ui, |ui| theme::warn(ui, n));
        }
        let rect = host.area(ui);
        let resp = ui.interact(rect, self.id, Sense::click_and_drag());
        let origin = rect.min + vec2(PAD, PAD);

        // Keep the terminal focused and stop egui using Tab/arrows/Esc for navigation.
        if behind_dialog(ui) {
            resp.surrender_focus();
        } else if !self.focused_once || resp.clicked() || resp.secondary_clicked() || ui.memory(|m| m.focused().is_none()) {
            resp.request_focus();
            self.focused_once = true;
        }
        let focused = resp.has_focus();
        if focused {
            let filter = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            ui.memory_mut(|m| m.set_focus_lock_filter(self.id, filter));
        }

        let cols = (((rect.width() - 2.0 * PAD) / cw).floor() as i32).clamp(2, 500) as u16;
        let rows = (((rect.height() - 2.0 * PAD) / ch).floor() as i32).clamp(1, 300) as u16;
        self.update_size(ui.ctx(), cols, rows);

        self.handle_mouse(ui, &resp, origin, cw, ch);
        if focused {
            self.handle_events(ui);
        }
        self.paint(ui, rect, origin, cw, ch, focused);
    }

    fn hidden(&mut self) {
        self.sh.hidden.store(true, Ordering::SeqCst);
    }

    fn moved(&mut self, to: egui::ViewportId) {
        self.wake.move_to(to);
        *lock(&self.sh.redraw) = None; // one that is due is for the old window
        self.focused_once = false; // each window has a keyboard focus of its own
    }

    fn status(&self) -> TabStatus {
        lock(&self.sh.status).clone()
    }

    fn disconnect(&mut self) {
        self.sh.stop.store(true, Ordering::SeqCst);
        self.sh.kill();
        self.sh.set_status(TabStatus::Closed(None));
    }

    fn log(&self) -> Vec<String> {
        lock(&self.sh.log).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(key: Key, m: Modifiers, app: bool) -> Option<Vec<u8>> {
        key_bytes(key, m, app)
    }
    const NONE: Modifiers = Modifiers::NONE;
    fn ctrl() -> Modifiers {
        Modifiers { ctrl: true, command: true, ..Modifiers::NONE }
    }

    #[test]
    fn a_dialog_keeps_the_keyboard() {
        let ctx = egui::Context::default();
        let (mut t, typed) = term_speed::tab(80, 24);
        let mut field = String::new();
        let mut frame = |dialog: bool, events: Vec<Event>| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| t.ui(ui, &TabHost { parent_hwnd: 0, pixels_per_point: 1.0, full: None }));
                if dialog {
                    egui::Modal::new(egui::Id::new("dialog")).show(ctx, |ui| ui.text_edit_singleline(&mut field));
                }
            });
            typed.try_iter().flatten().collect::<Vec<u8>>()
        };
        let text = |s: &str| vec![Event::Text(s.into())];
        frame(false, vec![]);
        assert_eq!(frame(false, text("a")), b"a");
        // Nobody clicked a field: still nothing for the session.
        frame(true, vec![]);
        frame(true, vec![]);
        assert_eq!(frame(true, text("secret")), b"");
        assert_eq!(frame(true, vec![Event::Paste("secret".into())]), b"");
        frame(false, vec![]);
        frame(false, vec![]);
        assert_eq!(frame(false, text("b")), b"b", "and it gets the keyboard back");
    }

    #[test]
    fn fast_output_is_drawn_60_times_a_second() {
        let ctx = egui::Context::default();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        ctx.set_request_repaint_callback(move |i| lock(&log).push(i.delay));
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let (sh, wake) = (shared(80, 24), Wake::new(&ctx));
        let count = || std::mem::take(&mut *lock(&asked)).len();
        count();
        sh.new_output(&wake);
        assert_eq!(count(), 1, "the first at once");
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        (0..50).for_each(|_| sh.new_output(&wake));
        let due = lock(&sh.redraw).unwrap();
        assert!(due > Instant::now() - REDRAW, "the rest together, later");
        assert_eq!(count(), 1);
        // Nobody is looking.
        *lock(&sh.redraw) = None;
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        sh.hidden.store(true, Ordering::SeqCst);
        count();
        sh.new_output(&wake);
        assert_eq!(count(), 0);
        assert!(lock(&sh.redraw).is_none());
    }

    #[test]
    fn basic_keys() {
        assert_eq!(k(Key::Enter, NONE, false), Some(b"\r".to_vec()));
        assert_eq!(k(Key::Backspace, NONE, false), Some(vec![0x7f]));
        assert_eq!(k(Key::Tab, NONE, false), Some(b"\t".to_vec()));
        assert_eq!(k(Key::Tab, Modifiers::SHIFT, false), Some(b"\x1b[Z".to_vec()));
        assert_eq!(k(Key::Escape, NONE, false), Some(vec![0x1b]));
        assert_eq!(k(Key::A, NONE, false), None); // text path
    }

    #[test]
    fn arrows_and_nav() {
        assert_eq!(k(Key::ArrowUp, NONE, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(k(Key::ArrowUp, NONE, true), Some(b"\x1bOA".to_vec()));
        assert_eq!(k(Key::ArrowLeft, ctrl(), false), Some(b"\x1b[1;5D".to_vec()));
        assert_eq!(k(Key::ArrowRight, Modifiers::ALT, false), Some(b"\x1b[1;3C".to_vec()));
        assert_eq!(k(Key::Home, NONE, false), Some(b"\x1b[H".to_vec()));
        assert_eq!(k(Key::End, NONE, true), Some(b"\x1bOF".to_vec()));
        assert_eq!(k(Key::PageUp, NONE, false), Some(b"\x1b[5~".to_vec()));
        assert_eq!(k(Key::PageDown, NONE, false), Some(b"\x1b[6~".to_vec()));
        assert_eq!(k(Key::Insert, NONE, false), Some(b"\x1b[2~".to_vec()));
        assert_eq!(k(Key::Delete, NONE, false), Some(b"\x1b[3~".to_vec()));
    }

    #[test]
    fn function_keys() {
        assert_eq!(k(Key::F1, NONE, false), Some(b"\x1bOP".to_vec()));
        assert_eq!(k(Key::F4, NONE, false), Some(b"\x1bOS".to_vec()));
        assert_eq!(k(Key::F5, NONE, false), Some(b"\x1b[15~".to_vec()));
        assert_eq!(k(Key::F12, NONE, false), Some(b"\x1b[24~".to_vec()));
        assert_eq!(k(Key::F5, Modifiers::SHIFT, false), Some(b"\x1b[15;2~".to_vec()));
    }

    #[test]
    fn control_codes() {
        assert_eq!(k(Key::C, ctrl(), false), Some(vec![3]));
        assert_eq!(k(Key::A, ctrl(), false), Some(vec![1]));
        assert_eq!(k(Key::Z, ctrl(), false), Some(vec![26]));
        assert_eq!(k(Key::Space, ctrl(), false), Some(vec![0]));
        assert_eq!(k(Key::OpenBracket, ctrl(), false), Some(vec![0x1b]));
        assert_eq!(k(Key::Backspace, ctrl(), false), Some(vec![8]));
        // AltGr (ctrl+alt) must not produce control codes.
        assert_eq!(k(Key::Q, Modifiers { ctrl: true, alt: true, ..Modifiers::NONE }, false), None);
    }

    #[test]
    fn alt_prefix() {
        assert_eq!(k(Key::Enter, Modifiers::ALT, false), Some(b"\x1b\r".to_vec()));
        assert_eq!(k(Key::Backspace, Modifiers::ALT, false), Some(vec![0x1b, 0x7f]));
    }

    #[test]
    fn password_prompts() {
        assert!(is_password_prompt("user@host's password: "));
        assert!(is_password_prompt("Password:"));
        assert!(is_password_prompt("PASSWORD: "));
        assert!(is_password_prompt("Password for user@host:"));
        assert!(is_password_prompt("(user@host) Password: "));
        assert!(!is_password_prompt("Enter passphrase for key 'id_rsa':"));
        assert!(!is_password_prompt("Permission denied (publickey,password)."));
        assert!(!is_password_prompt("Are you sure you want to continue connecting (yes/no/[fingerprint])? "));
        assert!(!is_password_prompt("user@host:~$ "));
        assert!(!is_password_prompt(""));
        assert!(!is_password_prompt("debug1: Authentications that can continue: publickey,password:"));
    }

    #[test]
    fn paste_drops_hidden_control_codes() {
        assert_eq!(paste_bytes("a\x03\x1b[20\x1b[201~1~b\tc", true), b"\x1b[200~a[201~b\tc\x1b[201~".to_vec());
    }

    #[test]
    fn paste_conversion() {
        assert_eq!(paste_bytes("a\r\nb\nc", false), b"a\rb\rc".to_vec());
        assert_eq!(paste_bytes("x", true), b"\x1b[200~x\x1b[201~".to_vec());
        assert_eq!(paste_bytes("a\x1b[201~b", true), b"\x1b[200~ab\x1b[201~".to_vec());
    }

    #[test]
    fn reconnect_decisions() {
        use Problem::*;
        let d = |code, auto, n, p, up| decide(code, auto, n, p, up);
        assert_eq!(d(0, true, 0, None, false), Next::Done(None));
        for p in [None, Some(Lost), Some(Refused), Some(Timeout), Some(Unreachable), Some(Dns)] {
            assert_eq!(d(255, true, 0, p, true), Next::Reconnect, "{p:?}");
            assert!(matches!(d(255, true, 0, p, false), Next::Done(Some(_))), "never connected: {p:?}");
        }
        assert_eq!(d(255, true, 29, None, true), Next::Reconnect);
        assert!(matches!(d(255, true, 30, None, true), Next::Done(Some(_))));
        assert!(matches!(d(255, false, 0, None, false), Next::Done(Some(_))));
        for p in [Auth, HostKeyChanged, HostKeyRejected, OldAlgorithms, Settings] {
            assert_eq!(d(255, true, 0, Some(p), true), Next::Done(Some(p.message().into())), "{p:?}");
        }
        assert!(matches!(d(1, true, 0, None, false), Next::Done(Some(_))));
        assert_eq!([1, 2, 3, 4, 5, 30].map(backoff), [3, 6, 12, 24, 30, 30]);
    }

    #[test]
    fn errors_are_recognised() {
        use Problem::*;
        for (text, want) in [
            ("ssh: connect to host h port 22: Connection refused", Some(Refused)),
            ("channel 0: open failed: connect failed: Connection refused\nstdio forwarding failed\nConnection closed by UNKNOWN port 65535", Some(Refused)),
            ("ssh: connect to host 10.0.0.1 port 22: Connection ti\nmed out", Some(Timeout)),
            ("ssh: connect to host h port 22: Operation timed out", Some(Timeout)),
            ("ssh: Could not resolve hostname nope: No such host is known.", Some(Dns)),
            ("ssh: connect to host h port 22: Network is unreachable", Some(Unreachable)),
            ("me@h: Permission denied (publickey,password).", Some(Auth)),
            ("@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\n...\nOffending key\nHost key for h has changed and you have requested strict checking.\nHost key verification failed.", Some(HostKeyChanged)),
            ("Are you sure (yes/no)? no\nHost key verification failed.", Some(HostKeyRejected)),
            ("Unable to negotiate with 10.0.0.1 port 22: no matching host key type found. Their offer: ssh-rsa", Some(OldAlgorithms)),
            ("Bad local forwarding specification 'x'", Some(Settings)),
            ("$ ssh x\nssh: Could not resolve hostname x: unknown\n$ \nclient_loop: send disconnect: Connection reset", Some(Lost)),
            ("$ \nTimeout, server h not responding.", Some(Lost)),
            ("$ \nConnection to h closed by remote host.", Some(Lost)),
            ("hello", None),
        ] {
            assert_eq!(diagnose(text), want, "{text}");
        }
    }

    #[test]
    fn only_a_refused_login_counts_as_denied() {
        for yes in [
            "me@host: Permission denied (publickey,password).\n\n",
            "me@host's password:\nPermission denied, please try again.\nme@host's password:\nme@host: Permission denied (publickey,pass\nword).",
            "Permission denied, please try again.\nme@host's password:\nConnection closed by 10.0.0.1 port 22",
            "Received disconnect from 10.0.0.1 port 22:2: Too many authentication failures\nDisconnected from 10.0.0.1 port 22",
        ] {
            assert!(login_refused(yes), "{yes}");
        }
        for no in [
            "$ cat /etc/shadow\ncat: /etc/shadow: Permission denied\n$ \nclient_loop: send disconnect: Connection reset",
            "$ git pull\ngit@x: Permission denied (publickey).\nfatal: Could not read from remote repository.\n$ ",
            "Permission denied, please try again.\nme@host's password:\nWelcome\n$ ls\na b\n$ \nConnection to host closed.",
            "ssh: connect to host x port 22: Connection timed out",
            "",
        ] {
            assert!(!login_refused(no), "{no}");
        }
    }

    #[test]
    fn colors() {
        assert_eq!(idx_color(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(idx_color(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(idx_color(232), Color32::from_rgb(8, 8, 8));
        assert_eq!(resolve(vt100::Color::Idx(1), DEF_FG, true), idx_color(9));
        assert_eq!(resolve(vt100::Color::Rgb(1, 2, 3), DEF_FG, false), Color32::from_rgb(1, 2, 3));
    }

    fn wait_for(tab: &SshTab, what: &str, pred: impl Fn(&TabStatus) -> bool) {
        let t = Instant::now();
        while !pred(&tab.status()) {
            assert!(t.elapsed() < Duration::from_secs(20), "timeout waiting for {what}; status {:?}", tab.status());
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn screen_text(tab: &SshTab) -> String {
        lock(&tab.sh.parser).screen().contents()
    }

    #[test]
    fn tab_runs_command_and_closes() {
        let ctx = egui::Context::default();
        let tab = SshTab::start_command(if cfg!(windows) { &["cmd.exe", "/c", "echo", "hello_tab"] } else { &["/bin/echo", "hello_tab"] }, &ctx);
        wait_for(&tab, "close", |s| matches!(s, TabStatus::Closed(_)));
        assert_eq!(tab.status(), TabStatus::Closed(None));
        assert!(screen_text(&tab).contains("hello_tab"));
    }

    /// The whole way through ssh, against a private server on this Mac that
    /// only knows a throwaway key. Nothing outside the temporary folder changes.
    #[cfg(target_os = "macos")]
    #[test]
    fn ssh_login_question_input_and_resize() {
        use std::process::{Command, Stdio};
        struct Server(std::process::Child, std::path::PathBuf);
        impl Drop for Server {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
                let _ = std::fs::remove_dir_all(&self.1);
            }
        }
        let d = std::env::temp_dir().join(format!("rr-ssh-{}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        crate::winsec::make_private(&d);
        let path = |n: &str| d.join(n).to_string_lossy().into_owned();
        for k in ["host", "user"] {
            assert!(Command::new("/usr/bin/ssh-keygen").args(["-q", "-t", "ed25519", "-N", "", "-f", &path(k)]).status().unwrap().success());
        }
        std::fs::copy(path("user.pub"), path("allowed")).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        std::fs::write(
            path("conf"),
            format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {}\nAuthorizedKeysFile {}\nPasswordAuthentication no\nUsePAM no\nStrictModes no\nPidFile none\n",
                path("host"),
                path("allowed")
            ),
        )
        .unwrap();
        let child = Command::new("/usr/sbin/sshd").args(["-D", "-f", &path("conf")]).stdin(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let _server = Server(child, d.clone());
        let t = Instant::now();
        while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "sshd did not start");
            std::thread::sleep(Duration::from_millis(50));
        }

        let s = crate::store::Session {
            host: "127.0.0.1".into(),
            port,
            protocol: crate::store::Protocol::Ssh,
            ..Default::default()
        };
        let mut s = s;
        s.ssh.identity_file = path("user");
        s.ssh.extra_args = format!("-F none -o UserKnownHostsFile={} -o GlobalKnownHostsFile=/dev/null", path("known"));
        s.ssh.auto_reconnect = false;
        let user = std::env::var("USER").unwrap();
        let c = ResolvedCreds { username: user, domain: String::new(), password: String::new() };
        let ctx = egui::Context::default();
        let mut tab = SshTab::start(&s, &c, &ctx).unwrap();
        let shows = |tab: &SshTab, want: &str| {
            let t = Instant::now();
            while !screen_text(tab).replace('\n', "").contains(want) {
                assert!(t.elapsed() < Duration::from_secs(15), "no {want:?}: {}", screen_text(tab));
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        shows(&tab, "continue connecting"); // a new server: ssh asks
        assert_eq!(tab.status(), TabStatus::Connecting);
        tab.user_input(b"yes\r".to_vec());
        std::thread::sleep(Duration::from_secs(1));
        tab.user_input(b"echo in$((40+2))\r".to_vec());
        shows(&tab, "in42");
        wait_for(&tab, "the login", |s| *s == TabStatus::Connected);
        tab.apply_size(101, 31);
        tab.user_input(b"stty size\r".to_vec());
        shows(&tab, "31 101");
        tab.user_input(b"exit\r".to_vec());
        wait_for(&tab, "the end", |s| matches!(s, TabStatus::Closed(None)));
    }

    /// A stand-in for ssh: prints `message`, waits for Enter if asked to, and
    /// exits with 255.
    fn fake_ssh(message: &str, wait: bool, ctx: &egui::Context) -> SshTab {
        let cmdline: Vec<String> = if cfg!(windows) {
            let pause = if wait { "& set /p x=ready " } else { "" };
            vec!["cmd.exe".into(), "/d".into(), "/c".into(), format!("echo {message}{pause}& exit 255")]
        } else {
            let pause = if wait { "printf 'ready '; read x; " } else { "" };
            vec!["/bin/sh".into(), "-c".into(), format!("echo '{message}'; {pause}exit 255")]
        };
        SshTab::launch(Launch { cmdline, password: Zeroizing::default(), auto_reconnect: true, target: None, reports_login: true, options: None, agent: None }, ctx)
    }

    fn shows(tab: &SshTab, want: &str) {
        let t = Instant::now();
        while !screen_text(tab).contains(want) {
            assert!(t.elapsed() < Duration::from_secs(15), "no {want:?}: {}", screen_text(tab));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn a_changed_key_or_no_answer_is_not_retried() {
        let ctx = egui::Context::default();
        for (message, want) in [
            ("Host key verification failed.", Problem::HostKeyRejected),
            ("ssh: connect to host h port 22: Connection timed out", Problem::Timeout),
        ] {
            let tab = fake_ssh(message, false, &ctx);
            wait_for(&tab, "close", |s| matches!(s, TabStatus::Closed(_) | TabStatus::Reconnecting(_)));
            assert_eq!(tab.status(), TabStatus::Closed(Some(want.message().into())), "{}", screen_text(&tab));
        }
    }

    #[test]
    fn connected_only_after_login_and_a_working_session_reconnects() {
        let ctx = egui::Context::default();
        // Output alone, before the login, is not "connected".
        let mut tab = fake_ssh("Warning: something", true, &ctx);
        shows(&tab, "ready");
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(tab.status(), TabStatus::Connecting);
        tab.disconnect();

        let tab = fake_ssh("Authenticated to h.", true, &ctx);
        wait_for(&tab, "the login", |s| *s == TabStatus::Connected);
        shows(&tab, "ready");
        tab.send(b"\r".to_vec()); // the link "drops"
        wait_for(&tab, "reconnecting", |s| matches!(s, TabStatus::Reconnecting(_)));
        shows(&tab, "reconnecting in 3 s (attempt 1)");
    }

    #[test]
    fn a_login_is_typed_into_a_terminal() {
        let ctx = egui::Context::default();
        let one = |t: &str, enter| Fill::one(t.to_string().into(), enter);
        // Not logged in yet: whose question it is isn't known.
        let mut tab = fake_ssh("Warning: something", true, &ctx);
        shows(&tab, "ready");
        assert_eq!(tab.fill_target(), Err(NOT_CONNECTED.to_string()));
        assert!(tab.type_login(one("ab", true), 1).is_err());
        tab.disconnect();

        let mut tab = fake_ssh("Authenticated to h.", true, &ctx);
        wait_for(&tab, "the login", |s| *s == TabStatus::Connected);
        shows(&tab, "ready");
        let t = tab.fill_target().unwrap();
        assert_eq!((t.way, t.asks), (Way::Terminal, false));
        for bad in ["a\nb", "a\rb", "\u{1b}[A", "a\u{3}"] {
            assert!(tab.type_login(one(bad, false), t.link).is_err());
        }
        assert_eq!(tab.type_login(one("ab", false), t.link + 1), Err(LINK_CHANGED.to_string()));
        tab.type_login(one("s3cr\u{e9}t;x", false), t.link).unwrap();
        shows(&tab, "ready s3cr\u{e9}t;x"); // whole, and Enter wasn't pressed
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(tab.status(), TabStatus::Connected);
        assert!(!tab.log().join("\n").contains("s3cr"));
        tab.type_login(one("y", true), t.link).unwrap(); // Enter: the stand-in ends, the link "drops"
        wait_for(&tab, "reconnecting", |s| matches!(s, TabStatus::Reconnecting(_)));
        assert_eq!(tab.type_login(one("ab", false), t.link), Err(NOT_CONNECTED.to_string()));
        wait_for(&tab, "the next connection", |s| *s == TabStatus::Connected);
        assert_eq!(tab.type_login(one("ab", false), t.link), Err(LINK_CHANGED.to_string()));
        tab.disconnect();
    }

    #[test]
    fn questions_for_a_login() {
        for yes in ["Password:", "[sudo] password for me: ", "Username: ", "login:", "Enter passphrase for key 'k':", "Verification code: "] {
            assert!(asks_for_login(yes), "{yes}");
        }
        for no in ["", "me@host:~$ ", "PS C:\\> ", "me@host password$", "x:"] {
            assert!(!asks_for_login(no), "{no}");
        }
    }

    #[test]
    fn tab_no_reconnect_reports_255() {
        let Some(ssh) = launch::find_ssh() else { return };
        let ctx = egui::Context::default();
        let cmdline = conpty::command_line(&ssh.to_string_lossy(), &["-o".into(), "ConnectTimeout=2".into(), "test@10.255.255.1".into()]);
        let tab = SshTab::launch(Launch { cmdline, password: Zeroizing::default(), auto_reconnect: false, target: None, reports_login: false, options: None, agent: None }, &ctx);
        wait_for(&tab, "close", |s| matches!(s, TabStatus::Closed(_)));
        assert!(matches!(tab.status(), TabStatus::Closed(Some(_))));
    }

    /// A stand-in for ssh writes a password prompt and repeats what it reads.
    /// `ssh -G` (which connects to nothing) says how the session is routed.
    #[test]
    fn saved_password_is_not_typed_through_a_jump_host() {
        let Some(ssh) = launch::find_ssh() else { return };
        let dir = std::env::temp_dir().join(format!("rr-pw-{}", crate::store::new_id()));
        std::fs::create_dir(&dir).unwrap();
        // A banner that reads like the target's own prompt.
        let cmdline: Vec<String> = if cfg!(windows) {
            let bat = dir.join("fake.cmd");
            std::fs::write(&bat, "@echo off\r\necho (me@bastion) \r\nset \"x=\"\r\nset /p x=\"x@target's password: \"\r\necho GOT:%x%:\r\n").unwrap();
            vec!["cmd.exe".into(), "/d".into(), "/c".into(), bat.to_string_lossy().into_owned()]
        } else {
            vec!["/bin/sh".into(), "-c".into(), "printf \"(me@bastion) \\nx@target's password: \"; read x; echo GOT:$x:".into()]
        };
        let ctx = egui::Context::default();
        let start = |extra: &[&str]| {
            let args = ["-F", "none"].iter().chain(extra).chain(&["--", "target"]).map(|a| a.to_string()).collect();
            SshTab::launch(Launch { cmdline: cmdline.clone(), password: Zeroizing::new("sekret".into()), auto_reconnect: false, target: Some((ssh.clone(), args, "target".into())), reports_login: false, options: None, agent: None }, &ctx)
        };
        let shows = |tab: &SshTab, want: &str| {
            let t = Instant::now();
            while !screen_text(tab).contains(want) {
                assert!(t.elapsed() < Duration::from_secs(15), "no {want:?}: {}", screen_text(tab));
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        let mut proxied = start(&["-J", "me@bastion.invalid"]);
        shows(&proxied, "password:");
        std::thread::sleep(Duration::from_secs(1));
        assert!(!screen_text(&proxied).contains("GOT:") && !screen_text(&proxied).contains("sekret"), "{}", screen_text(&proxied));
        assert_eq!(*lock(&proxied.sh.notice), Some(launch::PROXY_NOTICE));
        proxied.user_input(b"typed\r".to_vec()); // typing it still works
        shows(&proxied, "GOT:typed:");
        let direct = start(&[]);
        shows(&direct, "GOT:sekret:");
        assert_eq!(*lock(&direct.sh.notice), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn selection_order() {
        assert_eq!(sel_order((3, 4), (1, 9)), ((1, 9), (3, 4)));
        assert_eq!(sel_order((1, 9), (1, 2)), ((1, 2), (1, 9)));
    }
}

/// Measurements, not tests: `cargo test --release --bin rustremote term_speed -- --ignored --nocapture`
#[cfg(test)]
pub mod term_speed {
    use super::*;

    /// A tab without a program behind it.
    pub fn tab(cols: u16, rows: u16) -> (SshTab, mpsc::Receiver<Vec<u8>>) {
        let sh = shared(cols, rows);
        sh.set_status(TabStatus::Connected);
        let wake = Wake::new(&egui::Context::default());
        let (tx, typed) = mpsc::channel();
        (SshTab { sh, wake, tx, id: egui::Id::new("speed"), sel: None, scroll_acc: 0.0, applied: (cols, rows), pending: None, laid_out: false, focused_once: false }, typed)
    }

    /// Like a build log or `ls --color`: many short coloured pieces.
    fn output(lines: usize) -> Vec<u8> {
        let mut v = String::new();
        for i in 0..lines {
            let c = 31 + i % 6;
            v += &format!("\x1b[1;{c}m{:>12}\x1b[0m crate-{i} v0.{}.{} \x1b[2m(/home/someone/project/crates/{i})\x1b[0m \x1b[48;5;{}mok\x1b[0m {}\r\n", "Compiling", i % 17, i % 5, 17 + i % 200, "text ".repeat(i % 20));
        }
        v.into_bytes()
    }

    fn times(name: &str, n: usize, mut f: impl FnMut(usize)) {
        let mut t: Vec<f64> = (0..n)
            .map(|i| {
                let at = Instant::now();
                f(i);
                at.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        t.sort_by(f64::total_cmp);
        println!("{name:<44} best {:>8.3} ms   middle {:>8.3} ms", t[0], t[t.len() / 2]);
    }

    #[cfg(windows)]
    const FLOOD: usize = 80_000;

    /// A program that prints a long build log in large pieces, as ssh does.
    /// Writes the log to `dir` first.
    #[cfg(windows)]
    pub fn start_flood(dir: &std::path::Path, ctx: &egui::Context) -> SshTab {
        let file = dir.join("output.txt");
        std::fs::write(&file, output(FLOOD)).unwrap();
        let script = format!("$b = [IO.File]::ReadAllBytes('{}'); $o = [Console]::OpenStandardOutput(); for ($i = 0; $i -lt $b.Length; $i += 16384) {{ $o.Write($b, $i, [Math]::Min(16384, $b.Length - $i)) }}", file.display());
        SshTab::start_command(&["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", &script], ctx)
    }

    /// How long a program's fast output takes to get through, and whether the
    /// window can draw meanwhile.
    #[test]
    #[cfg(windows)]
    #[ignore = "a measurement, run with --release"]
    fn a_flood() {
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir().join(format!("rr-flood-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for _ in 0..3 {
            let t = start_flood(&dir, &ctx);
            while lock(&t.sh.parser).screen().scrollback_len() == 0 {
                std::thread::sleep(Duration::from_millis(1));
            }
            let at = Instant::now(); // PowerShell takes a while to start
            let (mut longest, mut looks) = (Duration::ZERO, 0);
            while !matches!(t.status(), TabStatus::Closed(_)) {
                std::thread::sleep(Duration::from_millis(4));
                let wait = Instant::now();
                std::hint::black_box(lock(&t.sh.parser).screen().cursor_position());
                longest = longest.max(wait.elapsed());
                looks += 1;
            }
            let text = lock(&t.sh.parser).screen().contents();
            println!("terminal: {FLOOD} lines in {:.2} s; the window waited {:.1} ms at most ({looks} looks)", at.elapsed().as_secs_f64(), longest.as_secs_f64() * 1e3);
            assert!(text.contains(&format!("crate-{} ", FLOOD - 1)), "{text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "a measurement, run with --release"]
    fn drawing_and_reading() {
        let ctx = egui::Context::default();
        let size = vec2(1700.0, 950.0);
        let draw = |t: &mut SshTab| {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default() };
            let host = TabHost { parent_hwnd: 0, pixels_per_point: 1.0, full: None };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| t.ui(ui, &host));
            });
            std::hint::black_box(ctx.tessellate(out.shapes, 1.0));
        };
        let text = output(12_000);
        let (mut t, _typed) = tab(200, 50);
        draw(&mut t);
        draw(&mut t);
        times("terminal: read 1.4 MB of output", 9, |_| {
            for c in text.chunks(8192) {
                lock(&t.sh.parser).process(c);
            }
        });
        println!("   ({} KB, {:?} cells)", text.len() / 1024, t.applied);
        times("terminal: draw, nothing new", 200, |_| draw(&mut t));
        let mut at = 0;
        times("terminal: draw after 50 new lines", 200, |_| {
            let end = (at + 6000).min(text.len());
            lock(&t.sh.parser).process(&text[at..end]);
            at = if end == text.len() { 0 } else { end };
            draw(&mut t);
        });
        times("terminal: draw, scrolling far back", 200, |i| {
            t.set_scrollback(1000 + i * 15);
            draw(&mut t);
        });
    }
}
