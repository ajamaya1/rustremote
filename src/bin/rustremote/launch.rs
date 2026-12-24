//! Starting connections: VNC runs this same exe in viewer mode; RDP runs the
//! built-in Windows client (mstsc) or FreeRDP. Passwords never go on a
//! command line: stdin for our viewer/FreeRDP, the Windows credential store
//! for mstsc.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use zeroize::{Zeroize, Zeroizing};

use crate::store::{Protocol, RdpEngine, RdpNetwork, Session, Settings};
use crate::winrdp;
use rustremote::policy::Policies;

const MAX_LOG_LINES: usize = 500;

#[derive(Clone)]
pub struct ResolvedCreds {
    pub username: String,
    pub domain: String,
    pub password: String,
}

impl Drop for ResolvedCreds {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// Rejects values that could smuggle extra options or lines into ssh,
/// FreeRDP or an .rdp file. Checked once, before anything is started.
pub fn validate(s: &Session, c: &ResolvedCreds) -> Result<()> {
    let one_line = |what: &str, v: &str| {
        if v.chars().any(char::is_control) {
            bail!("{what} contains a line break or control character");
        }
        Ok(())
    };
    let name = |what: &str, v: &str| {
        one_line(what, v)?;
        if v.starts_with(['-', '/']) || v.chars().any(|c| c.is_whitespace() || "\"'`;|&<>$(){}".contains(c)) {
            bail!("{what} \"{v}\" contains characters that aren't allowed there");
        }
        Ok(())
    };
    name("The host name", &s.host)?;
    one_line("The username", &c.username)?;
    one_line("The domain", &c.domain)?;
    one_line("The password", &c.password)?;
    one_line("The session name", &s.name)?;
    match s.protocol {
        Protocol::Ssh => {
            if c.username.starts_with('-') {
                bail!("The username can't start with a dash");
            }
            // A ProxyCommand in ~/.ssh/config may put the username into a shell (%r).
            if c.username.contains(|c: char| "\"'`;|&<>(){}".contains(c)) {
                bail!("The username contains characters that aren't allowed there");
            }
            if s.port == 0 {
                bail!("The port can't be 0");
            }
            for l in s.ssh.forwards.lines() {
                one_line("A port forward", l.trim())?;
            }
            // "--" would make ssh take what follows for the machine to log in to.
            if s.ssh.extra_args.split_whitespace().any(|a| a == "--") {
                bail!("Extra ssh args can't contain \"--\"");
            }
            name("The jump host", s.ssh.jump_host.trim())?;
            name("The tmux session name", s.ssh.tmux_session.trim())?;
            one_line("The key file", &s.ssh.identity_file)?;
            one_line("The remote command", &s.ssh.remote_command)?;
            one_line("Extra ssh args", &s.ssh.extra_args)?;
        }
        Protocol::Rdp => {
            name("The RD Gateway", s.rdp.gateway.trim())?;
            one_line("Extra FreeRDP args", &s.rdp.extra_args)?;
        }
        Protocol::Vnc | Protocol::CloudPc => {}
    }
    Ok(())
}

/// Puts the administrator's rules above the session's own settings.
pub fn enforce(p: &Policies, s: &mut Session) -> Result<()> {
    const BLOCKED: &str = "aren't allowed by your organization's policy. Remove them from the session.";
    match s.protocol {
        Protocol::Rdp => {
            if p.valid_rdp_certificate {
                s.rdp.strict_cert = true;
                s.rdp.ignore_cert = false;
            }
            s.rdp.clipboard &= !p.no_clipboard;
            if (p.valid_rdp_certificate || p.no_clipboard) && !s.rdp.extra_args.trim().is_empty() {
                bail!("Extra FreeRDP args {BLOCKED}");
            }
        }
        Protocol::Vnc => {
            s.vnc.allow_public &= !p.no_public_vnc;
            s.vnc.clipboard &= !p.no_clipboard;
        }
        Protocol::Ssh if p.no_legacy_ssh => {
            s.ssh.legacy_algorithms = false;
            if !s.ssh.extra_args.trim().is_empty() {
                bail!("Extra ssh args {BLOCKED}");
            }
        }
        Protocol::Ssh | Protocol::CloudPc => {}
    }
    Ok(())
}

pub enum Status {
    Running,
    Exited(Option<i32>),
}

/// Set when the app closes while connections are still running: their
/// temporary passwords are removed, but cmd still needs its script.
pub static APP_EXITING: AtomicBool = AtomicBool::new(false);

pub struct Connection {
    pub name: String,
    pub protocol: Protocol,
    pub target: String,
    pub started: Instant,
    pub child: Child,
    pub status: Status,
    pub log: Arc<Mutex<Vec<String>>>,
    /// The session this was started from (for "Reconnect").
    pub session: Session,
    /// Cleanup to run once the process has ended.
    pub on_exit: Option<Box<dyn FnOnce() + Send>>,
}

impl Connection {
    pub fn poll(&mut self) {
        if let Status::Running = self.status {
            if let Ok(Some(st)) = self.child.try_wait() {
                self.status = Status::Exited(st.code());
                if let Some(f) = self.on_exit.take() {
                    f();
                }
            }
        }
    }
    pub fn last_line(&self) -> String {
        self.log.lock().ok().and_then(|l| l.last().cloned()).unwrap_or_default()
    }
}

fn capture<R: Read + Send + 'static>(r: R, log: Arc<Mutex<Vec<String>>>) {
    std::thread::spawn(move || {
        for line in BufReader::new(r).lines() {
            let Ok(line) = line else { break };
            let line = line.trim_end().to_string();
            if line.is_empty() {
                continue;
            }
            if let Ok(mut l) = log.lock() {
                l.push(line);
                let excess = l.len().saturating_sub(MAX_LOG_LINES);
                l.drain(..excess);
            }
        }
    });
}

#[cfg(windows)]
fn no_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
fn no_console(_: &mut Command) {}

fn spawn(mut cmd: Command, stdin_data: Zeroizing<String>, s: &Session) -> Result<Connection> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    no_console(&mut cmd);
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_data.as_bytes());
        // dropped here -> EOF
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    if let Some(out) = child.stdout.take() {
        capture(out, log.clone());
    }
    if let Some(err) = child.stderr.take() {
        capture(err, log.clone());
    }
    Ok(Connection {
        name: s.name.clone(),
        protocol: s.protocol,
        target: format!("{}:{}", s.host, s.port),
        started: Instant::now(),
        child,
        status: Status::Running,
        log,
        session: s.clone(),
        on_exit: None,
    })
}

pub fn launch_vnc(s: &Session, c: &ResolvedCreds) -> Result<Connection> {
    let exe = std::env::current_exe().context("locating rustremote.exe")?;
    let mut cmd = Command::new(exe);
    cmd.arg("--vnc-viewer")
        .args(["--host", &s.host])
        .args(["--port", &s.port.to_string()])
        .args(["--title", &format!("{} - RustRemote", s.name)]);
    if !c.username.is_empty() {
        cmd.args(["--user", &c.username]);
    }
    if s.vnc.no_swap {
        cmd.arg("--no-swap");
    }
    if s.vnc.view_only {
        cmd.arg("--view-only");
    }
    if !s.vnc.clipboard {
        cmd.arg("--no-clipboard");
    }
    if s.vnc.allow_public {
        cmd.arg("--allow-public");
    }
    cmd.args(["--quality", s.vnc.quality.as_str()]);
    spawn(cmd, Zeroizing::new(format!("{}\n", c.password)), s)
}

/// Builds the FreeRDP argument list (FreeRDP 3 syntax).
pub fn rdp_args(s: &Session, c: &ResolvedCreds) -> Vec<String> {
    let host = if s.host.contains(':') && !s.host.starts_with('[') {
        format!("[{}]", s.host) // IPv6
    } else {
        s.host.clone()
    };
    let mut a = vec![if s.port == 3389 { format!("/v:{host}") } else { format!("/v:{host}:{}", s.port) }];
    if !c.username.is_empty() {
        a.push(format!("/u:{}", c.username));
    }
    if !c.domain.is_empty() {
        a.push(format!("/d:{}", c.domain));
    }
    a.push(format!("/p:{}", c.password));
    let r = &s.rdp;
    a.push(match r.auth_level() {
        0 => "/cert:ignore".into(),
        1 => "/cert:deny".into(),
        _ => "/cert:tofu".into(),
    });
    if r.fullscreen {
        a.push("/f".into());
    } else if r.width > 0 && r.height > 0 {
        a.push(format!("/size:{}x{}", r.width, r.height));
    }
    if r.dynamic_resolution {
        a.push("/dynamic-resolution".into());
    }
    if r.multimon {
        a.push("/multimon".into());
    }
    a.push(if r.clipboard { "+clipboard".into() } else { "-clipboard".into() });
    if r.sound {
        a.push("/sound".into());
    }
    if r.admin {
        a.push("/admin".into());
    }
    // Network profile. On slow links: drop visual effects that cost a lot of
    // bandwidth (wallpaper, themes, font smoothing, window animations), use
    // the strongest bulk compression, and wait longer before timing out.
    let slim = |a: &mut Vec<String>| {
        for f in ["-wallpaper", "-themes", "-aero", "-menu-anims", "-window-drag", "-fonts", "/compression-level:2", "/timeout:60000"] {
            a.push(f.into());
        }
    };
    match r.network {
        RdpNetwork::Auto => a.push("/network:auto".into()),
        RdpNetwork::Lan => a.push("/network:lan".into()),
        RdpNetwork::Broadband => a.push("/network:broadband-high".into()),
        RdpNetwork::Cellular => {
            a.push("/network:broadband-low".into());
            slim(&mut a);
        }
        RdpNetwork::VerySlow => {
            a.push("/network:modem".into());
            slim(&mut a);
            a.push("/bpp:16".into());
        }
    }
    if r.h264 {
        a.push("/gfx:AVC420".into());
    }
    if r.auto_reconnect {
        a.push("+auto-reconnect".into());
        a.push("/auto-reconnect-max-retries:30".into());
    }
    if !r.gateway.trim().is_empty() {
        a.push(format!("/gateway:g:{}", r.gateway.trim()));
    }
    a.push(format!("/title:{}", s.name));
    a.extend(r.extra_args.split_whitespace().map(String::from));
    a
}

pub fn launch_rdp(s: &Session, c: &ResolvedCreds, settings: &Settings) -> Result<Connection> {
    match settings.rdp_engine {
        RdpEngine::Windows => launch_mstsc(s, c),
        RdpEngine::FreeRdp => launch_freerdp(s, c, settings),
    }
}

/// Built-in Windows Remote Desktop client: always available, and the best
/// choice on high-latency links (UDP transport, network auto-detect).
fn launch_mstsc(s: &Session, c: &ResolvedCreds) -> Result<Connection> {
    let exe = winrdp::mstsc_path().ok_or_else(|| anyhow!("mstsc.exe (Windows Remote Desktop) was not found"))?;
    let rdp = winrdp::write_rdp_file(s, c)?;
    let target = winrdp::credential_target(&s.host);
    let mut created = false;
    if !c.password.is_empty() {
        let user = if c.domain.is_empty() { c.username.clone() } else { format!("{}\\{}", c.domain, c.username) };
        created = !winrdp::store_credential(&target, &user, &c.password)?;
    }
    let mut cmd = Command::new(exe);
    cmd.arg(&rdp);
    let mut conn = spawn(cmd, Zeroizing::default(), s)?;
    if let Ok(mut l) = conn.log.lock() {
        l.push(format!("Started Windows Remote Desktop with {}", rdp.display()));
    }
    conn.on_exit = Some(Box::new(move || {
        if created {
            winrdp::delete_credential(&target);
        }
        let _ = std::fs::remove_file(&rdp);
    }));
    Ok(conn)
}

fn launch_freerdp(s: &Session, c: &ResolvedCreds, settings: &Settings) -> Result<Connection> {
    let exe = find_freerdp(settings).ok_or_else(|| {
        anyhow!("FreeRDP was not found. Install FreeRDP 3 or switch Settings > RDP engine to \"Windows Remote Desktop\".")
    })?;
    let mut args = rdp_args(s, c);
    if !settings.rdp_args_via_stdin {
        // Command lines are visible to other programs: let FreeRDP ask instead.
        args.retain(|a| !a.starts_with("/p:"));
    }
    let mut cmd = Command::new(exe);
    let stdin_data = if settings.rdp_args_via_stdin {
        cmd.arg("/args-from:stdin");
        Zeroizing::new(args.join("\n") + "\n")
    } else {
        cmd.args(&args);
        Zeroizing::default()
    };
    for a in args.iter_mut().filter(|a| a.starts_with("/p:")) {
        a.zeroize();
    }
    spawn(cmd, stdin_data, s)
}

const FREERDP_NAMES: &[&str] = &["wfreerdp.exe", "sdl3-freerdp.exe", "sdl-freerdp.exe", "xfreerdp", "sdl-freerdp"];

pub fn find_freerdp(settings: &Settings) -> Option<PathBuf> {
    let p = settings.freerdp_path.trim().trim_matches('"');
    if !p.is_empty() {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for base in ["C:\\Program Files\\FreeRDP", "C:\\Program Files (x86)\\FreeRDP"] {
        dirs.push(PathBuf::from(base).join("bin"));
        dirs.push(PathBuf::from(base));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(d) = exe.parent() {
            dirs.push(d.to_path_buf());
            dirs.push(d.join("freerdp"));
        }
    }
    dirs.iter()
        .filter(|d| d.is_absolute()) // never the current folder
        .flat_map(|d| FREERDP_NAMES.iter().map(move |n| d.join(n)))
        .find(|p: &PathBuf| Path::is_file(p))
}

// ---------------------------------------------------------------- SSH ----

pub const NO_SSH: &str = if cfg!(windows) {
    "ssh.exe not found. Turn on Windows Settings > System > Optional features > OpenSSH Client."
} else {
    "The ssh program was not found."
};

/// "DOMAIN\\user" typed into the username field means domain + user, as in
/// the Remote Desktop app. "user@domain" (UPN / Microsoft account) is kept whole.
pub fn split_user(user: &str, domain: &str) -> (String, String) {
    let (user, domain) = (user.trim(), domain.trim());
    if domain.is_empty() {
        if let Some((d, u)) = user.split_once('\\') {
            if !u.is_empty() && d != "." {
                return (u.to_string(), d.to_string());
            }
        }
    }
    (user.to_string(), domain.to_string())
}

pub fn find_ssh() -> Option<PathBuf> {
    if !cfg!(windows) {
        let p = PathBuf::from("/usr/bin/ssh");
        return p.is_file().then_some(p);
    }
    let builtin = crate::winsec::system32().join("OpenSSH").join("ssh.exe");
    if builtin.is_file() {
        return Some(builtin);
    }
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.is_absolute())
        .map(|d| d.join("ssh.exe"))
        .find(|p| p.is_file())
}

/// Builds the ssh arguments (OpenSSH syntax).
pub fn ssh_args(s: &Session, c: &ResolvedCreds) -> Vec<String> {
    let o = &s.ssh;
    let mut a: Vec<String> = Vec::new();
    let opt = |a: &mut Vec<String>, kv: &str| {
        a.push("-o".into());
        a.push(kv.into());
    };
    if s.port != 22 {
        a.push("-p".into());
        a.push(s.port.to_string());
    }
    if !c.username.is_empty() {
        a.push("-l".into());
        a.push(c.username.clone());
    }
    if !o.identity_file.trim().is_empty() {
        a.push("-i".into());
        a.push(o.identity_file.trim().trim_matches('"').to_string());
        opt(&mut a, "IdentitiesOnly=yes");
    }
    if !o.jump_host.trim().is_empty() {
        a.push("-J".into());
        a.push(o.jump_host.trim().to_string());
    }
    for line in o.forwards.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (kind, spec) = line.split_once(char::is_whitespace).unwrap_or(("L", line));
        let flag = match kind.to_ascii_uppercase().as_str() {
            "R" => "-R",
            "D" => "-D",
            _ => "-L",
        };
        a.push(flag.into());
        a.push(spec.trim().to_string());
    }
    if o.keepalive {
        // Notice a dead link within ~1 minute and keep carrier NAT mappings open.
        opt(&mut a, "ServerAliveInterval=15");
        opt(&mut a, "ServerAliveCountMax=4");
        opt(&mut a, "TCPKeepAlive=yes");
    }
    opt(&mut a, "ConnectTimeout=30");
    if o.compression {
        a.push("-C".into());
    }
    if o.forward_agent {
        a.push("-A".into());
    }
    if !c.password.is_empty() {
        // One attempt with the saved password; never loop on a wrong one.
        opt(&mut a, "NumberOfPasswordPrompts=1");
    }
    // ssh uses the first value it sees for an option, so what the user typed
    // under "Extra ssh args" wins over the secure defaults after it.
    a.extend(o.extra_args.split_whitespace().map(String::from));
    opt(&mut a, "StrictHostKeyChecking=ask");
    if !o.forward_agent {
        opt(&mut a, "ForwardAgent=no");
    }
    if !o.legacy_algorithms {
        // Remove SHA-1, 64-bit MACs and DSA; keep whatever else ssh offers.
        opt(&mut a, "KexAlgorithms=-*sha1");
        opt(&mut a, "MACs=-hmac-sha1*,umac-64*");
        opt(&mut a, "HostKeyAlgorithms=-ssh-rsa*,ssh-dss*");
    }
    let tmux = o.tmux_session.trim();
    let command = if !tmux.is_empty() {
        format!("tmux new-session -A -s {tmux}")
    } else {
        o.remote_command.trim().to_string()
    };
    if !command.is_empty() {
        a.push("-t".into());
    }
    a.push("--".into());
    a.push(s.host.clone());
    if !command.is_empty() {
        a.push(command);
    }
    a
}

/// The machine ssh will really log in to (`ssh -G`, which connects to nothing),
/// since ~/.ssh/config can rename hosts. Its password prompts use that name.
pub fn ssh_real_host(ssh: &Path, args: &[String], host: &str) -> String {
    let mut cmd = Command::new(ssh);
    cmd.arg("-G").args(args).stdin(Stdio::null());
    no_console(&mut cmd);
    cmd.output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("hostname ").map(|h| h.trim().to_string()))
        })
        .unwrap_or_else(|| host.to_string())
}

/// Does this ssh prompt ("me@host's password:", "(me@host) Password:") belong
/// to `host`, rather than to a jump host or some program on the server?
pub fn prompt_names_host(prompt: &str, host: &str) -> bool {
    let (p, at_host) = (prompt.trim().to_lowercase(), format!("@{}", host.to_lowercase()));
    let who = match p.strip_prefix('(') {
        Some(rest) => rest.split_once(')'),
        None => p.split_once("'s password"),
    };
    who.is_some_and(|(who, _)| !who.contains(char::is_whitespace) && who.ends_with(&at_host))
}

fn batch_quote(a: &str) -> Result<String> {
    if a.contains('"') || a.contains('\n') || a.contains('\r') {
        anyhow::bail!("SSH settings can't contain double quotes or line breaks ({a})");
    }
    // Backslashes just before the closing quote would escape it: double them.
    let tail = a.len() - a.trim_end_matches('\\').len();
    Ok(format!("\"{}{}\"", a.replace('%', "%%"), "\\".repeat(tail)))
}

/// Where the SSH window's script and its small state files live.
fn ssh_temp_dir() -> PathBuf {
    std::env::temp_dir().join("RustRemote")
}

/// The id in an askpass key ("temp:<id>"); anything else is refused.
pub fn askpass_id(key: &str) -> Option<&str> {
    key.strip_prefix("temp:").filter(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric()))
}

#[derive(Debug, PartialEq)]
pub enum Askpass {
    /// ssh asks whether to trust a new host key: only the user may answer.
    HostKey,
    /// The passphrase of a key file on this computer.
    Passphrase,
    /// The password of the session's own machine.
    Password,
    Refuse,
}

/// What an SSH_ASKPASS prompt is asking for. `host` is the only machine the
/// password may go to; without it none is given out. A server can word its own
/// questions, but ssh puts "(user@host) " in front of those.
pub fn askpass_kind(prompt: &str, host: Option<&str>) -> Askpass {
    let lower = prompt.trim().to_lowercase();
    if lower.contains("(yes/no") {
        Askpass::HostKey
    } else if lower.starts_with("enter passphrase for ") {
        Askpass::Passphrase
    } else if lower.contains("password") && host.is_some_and(|h| prompt_names_host(prompt, h)) {
        Askpass::Password
    } else {
        Askpass::Refuse
    }
}

/// A wrong saved password must not be sent again and again by the reconnect
/// loop (accounts get locked): at most two answers in two minutes. Two, since a
/// server may ask both "keyboard-interactive" and "password".
pub fn may_send_password(stamp: &Path, now: u64) -> bool {
    let mut recent: Vec<u64> = std::fs::read_to_string(stamp)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.parse().ok())
        .filter(|t| now.saturating_sub(*t) < 120)
        .collect();
    if recent.len() >= 2 {
        return false;
    }
    recent.push(now);
    let text: Vec<String> = recent.iter().map(u64::to_string).collect();
    let _ = std::fs::write(stamp, text.join("\n"));
    true
}

/// `may_send_password` for the askpass key `id`.
pub fn askpass_may_send(id: &str) -> bool {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    may_send_password(&ssh_temp_dir().join(format!("ssh-{id}.asked")), now)
}

/// The user turned down the host key: the SSH window must not reconnect and ask again.
pub fn askpass_stop(id: &str) {
    let _ = std::fs::write(ssh_temp_dir().join(format!("ssh-{id}.stop")), b"");
}

/// After a crash the temporary passwords of SSH windows would stay in the
/// credential store. Called at start-up, when no other copy is running.
pub fn forget_leftover_passwords() {
    forget_leftovers_in(&ssh_temp_dir(), crate::secrets::delete);
}

fn forget_leftovers_in(dir: &Path, mut delete: impl FnMut(&str)) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some((id, ext)) = name.strip_prefix("ssh-").and_then(|n| n.split_once('.')) else { continue };
        match ext {
            "cmd" => {
                let key = format!("temp:{id}");
                if askpass_id(&key).is_some() {
                    delete(&key);
                }
                // A window still open reads its script as it goes: only old ones go.
                let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
                if old.is_some_and(|a| a.as_secs() > 30 * 24 * 3600) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
            "asked" | "stop" => {
                let _ = std::fs::remove_file(e.path());
            }
            _ => {}
        }
    }
}

/// The script of the SSH window: runs ssh, and again after a dropped link,
/// waiting 3 s longer each time (30 s at most).
fn window_script(title: &str, line: &str, auto: &str, stop: &str) -> Result<String> {
    // Full path: cmd would take a "timeout" from the current folder or PATH first.
    let timeout = batch_quote(&crate::winsec::system32().join("timeout.exe").to_string_lossy())?;
    Ok(format!(
        "@echo off\r\n\
         title {title}\r\n\
         set n=0\r\n\
         :loop\r\n\
         {line}\r\n\
         set rc=%errorlevel%\r\n\
         if %rc%==0 exit /b 0\r\n\
         if not %rc%==255 goto done\r\n\
         if exist {stop} goto done\r\n\
         if not \"{auto}\"==\"1\" goto done\r\n\
         set /a n+=1\r\n\
         if %n% geq 30 goto done\r\n\
         set /a w=n*3\r\n\
         if %w% gtr 30 set w=30\r\n\
         echo.\r\n\
         echo [RustRemote] Connection failed or lost. Reconnecting in %w% seconds (attempt %n%, Ctrl+C to stop)...\r\n\
         {timeout} /t %w% /nobreak >nul\r\n\
         goto loop\r\n\
         :done\r\n\
         echo.\r\n\
         echo [RustRemote] SSH ended (exit code %rc%).\r\n\
         pause\r\n"
    ))
}

/// Opens an SSH session in its own terminal window. If a password is given it
/// is handed to ssh through SSH_ASKPASS (this exe reads it back from the
/// Windows credential store), so it never appears on a command line.
pub fn launch_ssh(s: &Session, c: &ResolvedCreds) -> Result<Connection> {
    let ssh = find_ssh().ok_or_else(|| {
        anyhow!(NO_SSH)
    })?;
    let mut line = batch_quote(&ssh.to_string_lossy())?;
    let args = ssh_args(s, c);
    for arg in &args {
        line.push(' ');
        line.push_str(&batch_quote(arg)?);
    }
    let title = format!("{} - RustRemote SSH", s.name).replace(['&', '|', '<', '>', '^', '%', '"'], " ");
    let auto = if s.ssh.auto_reconnect { "1" } else { "0" };
    let dir = ssh_temp_dir();
    std::fs::create_dir_all(&dir)?;
    crate::winsec::make_private(&dir);
    let id = crate::store::new_id();
    let batch = dir.join(format!("ssh-{id}.cmd"));
    let (asked, stop) = (dir.join(format!("ssh-{id}.asked")), dir.join(format!("ssh-{id}.stop")));
    let script = window_script(&title, &line, auto, &batch_quote(&stop.to_string_lossy())?)?;
    crate::winsec::write_private(&batch, script.as_bytes())?;

    let mut cmd = Command::new(crate::winsec::system32().join("cmd.exe"));
    cmd.arg("/d").arg("/c").arg(&batch); // /d: no AutoRun commands from the registry

    let temp_key = if c.password.is_empty() {
        None
    } else {
        let key = format!("temp:{id}");
        let exe = std::env::current_exe().context("locating rustremote.exe")?;
        crate::secrets::set(&key, &c.password)?;
        cmd.env("SSH_ASKPASS", exe)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env("DISPLAY", "localhost:0")
            .env(ASKPASS_ENV, &key)
            .env(ASKPASS_HOST_ENV, ssh_real_host(&ssh, &args, &s.host));
        Some(key)
    };

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    let child = match cmd.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            if let Some(k) = &temp_key {
                crate::secrets::delete(k);
            }
            let _ = std::fs::remove_file(&batch);
            return Err(anyhow!(e).context("starting the SSH terminal"));
        }
    };
    let log = Arc::new(Mutex::new(vec![format!("SSH terminal opened ({})", ssh.display())]));
    Ok(Connection {
        name: s.name.clone(),
        protocol: s.protocol,
        target: format!("{}:{}", s.host, s.port),
        started: Instant::now(),
        child,
        status: Status::Running,
        log,
        session: s.clone(),
        on_exit: Some(Box::new(move || {
            if let Some(k) = temp_key {
                crate::secrets::delete(&k);
            }
            if !APP_EXITING.load(Ordering::Relaxed) {
                let _ = std::fs::remove_file(&batch);
                let _ = std::fs::remove_file(&asked);
                let _ = std::fs::remove_file(&stop);
            }
        })),
    })
}

/// Environment variable naming the credential-store entry askpass reads.
pub const ASKPASS_ENV: &str = "RUSTREMOTE_ASKPASS";
/// The only machine askpass may give that password to.
pub const ASKPASS_HOST_ENV: &str = "RUSTREMOTE_ASKPASS_HOST";

impl Connection {
    /// Ends the connection, including child processes (e.g. ssh under cmd).
    pub fn disconnect(&mut self) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let ok = Command::new(crate::winsec::system32().join("taskkill.exe"))
                .args(["/PID", &self.child.id().to_string(), "/T", "/F"])
                .creation_flags(0x0800_0000)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                return;
            }
        }
        let _ = self.child.kill();
    }
}

#[cfg(test)]
mod security_tests {
    use super::*;

    fn creds(u: &str, p: &str) -> ResolvedCreds {
        ResolvedCreds { username: u.into(), domain: String::new(), password: p.into() }
    }
    fn ssh(host: &str) -> Session {
        Session { host: host.into(), protocol: Protocol::Ssh, port: 22, ..Session::default() }
    }

    #[test]
    fn option_injection_is_refused() {
        let ok = creds("me", "p w;$(x)");
        assert!(validate(&ssh("server.example.com"), &ok).is_ok());
        assert!(validate(&ssh("fe80::1%12"), &ok).is_ok());
        for h in ["-oProxyCommand=calc", "/v:evil", "a b", "host\nusername:s:x", "h;calc", "h\"&calc"] {
            assert!(validate(&ssh(h), &ok).is_err(), "{h}");
        }
        assert!(validate(&ssh("h"), &creds("-x", "")).is_err());
        assert!(validate(&ssh("h"), &creds("a\r\nb", "")).is_err());
        let mut s = ssh("h");
        s.ssh.jump_host = "-oProxyCommand=calc".into();
        assert!(validate(&s, &ok).is_err());
        s.ssh.jump_host = "me@bastion:2222,other".into();
        assert!(validate(&s, &ok).is_ok());
        s.ssh.tmux_session = "x; rm -rf ~".into();
        assert!(validate(&s, &ok).is_err());
        let mut r = Session { host: "pc".into(), ..Session::default() };
        r.rdp.gateway = "gw\r\nalternate shell:s:calc".into();
        assert!(validate(&r, &ok).is_err());
    }

    #[test]
    fn ssh_defaults_are_strict_and_overridable() {
        let mut s = ssh("h");
        s.ssh.extra_args = "-o StrictHostKeyChecking=accept-new".into();
        let a = ssh_args(&s, &creds("me", ""));
        let pos = |t: &str| a.iter().position(|x| x == t).unwrap_or_else(|| panic!("{t}: {a:?}"));
        assert!(pos("StrictHostKeyChecking=accept-new") < pos("StrictHostKeyChecking=ask"));
        assert!(a.contains(&"ForwardAgent=no".to_string()) && a.contains(&"KexAlgorithms=-*sha1".to_string()));
        assert_eq!(a[a.len() - 2..], ["--".to_string(), "h".to_string()]);
        // Windows' own ssh accepts every option we pass.
        if let Some(exe) = find_ssh() {
            s.ssh.extra_args.clear();
            let a = ssh_args(&s, &creds("me", "x"));
            let o = Command::new(&exe).arg("-G").args(&a).stdin(Stdio::null()).output().unwrap();
            let t = String::from_utf8_lossy(&o.stdout).to_lowercase();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            for l in t.lines().filter(|l| l.starts_with("macs ") || l.starts_with("kexalgorithms ") || l.starts_with("hostkeyalgorithms ")) {
                assert!(!l.contains("sha1") && !l.contains("umac-64") && !l.contains("ssh-rsa,") && !l.ends_with("ssh-rsa"), "{l}");
            }
            assert_eq!(ssh_real_host(&exe, &a, "?"), "h");
        }
    }

    #[test]
    fn passwords_only_go_to_the_right_host() {
        assert!(prompt_names_host("me@Host.example's password: ", "host.example"));
        assert!(prompt_names_host("(me@host) Password:", "host"));
        assert!(!prompt_names_host("me@bastion's password: ", "host"));
        assert!(!prompt_names_host("me@nothost's password: ", "host"));
        assert!(!prompt_names_host("Password:", "host"));
        assert!(!prompt_names_host("[sudo] password for me@host:", "host"));
    }

    #[test]
    fn ssh_values_cannot_become_options() {
        let ok = creds("CORP\\john smith$", "");
        assert!(validate(&ssh("h"), &ok).is_ok());
        assert!(validate(&ssh("h"), &creds("a;calc", "")).is_err());
        assert!(validate(&ssh("h"), &creds("a`id`", "")).is_err());
        let mut s = ssh("h");
        s.port = 0;
        assert!(validate(&s, &ok).is_err());
        let mut s = ssh("h");
        s.ssh.extra_args = "-v -- evil".into();
        assert!(validate(&s, &ok).is_err());
        s.ssh.extra_args.clear();
        s.ssh.forwards = "L 1:a:2\r\nD 1080".into();
        assert!(validate(&s, &ok).is_ok());
        s.ssh.forwards = "L 1:a\u{1b}:2".into();
        assert!(validate(&s, &ok).is_err());
    }

    /// `ssh -G` only prints the settings it would use; nothing is connected.
    #[test]
    fn a_remote_command_is_never_read_as_options() {
        let Some(exe) = find_ssh() else { return };
        let mut s = ssh("h");
        s.ssh.remote_command = "-oUser=intruder".into();
        let a = ssh_args(&s, &creds("me", ""));
        let o = Command::new(&exe).arg("-G").args(&a).stdin(Stdio::null()).output().unwrap();
        let t = String::from_utf8_lossy(&o.stdout).to_lowercase();
        assert!(t.lines().any(|l| l.trim() == "user me"), "{t}");
    }

    #[test]
    fn askpass_only_answers_what_it_should() {
        use Askpass::*;
        let h = Some("host");
        assert_eq!(askpass_kind("Are you sure you want to continue connecting (yes/no/[fingerprint])? ", h), HostKey);
        assert_eq!(askpass_kind("me@host's password: ", h), Password);
        assert_eq!(askpass_kind("Enter passphrase for key '/k': ", h), Passphrase);
        // A jump host wording its own question.
        assert_eq!(askpass_kind("(me@bastion) Enter passphrase for key: ", h), Refuse);
        assert_eq!(askpass_kind("(me@bastion) Password or passphrase: ", h), Refuse);
        assert_eq!(askpass_kind("me@host's password: ", None), Refuse);
        assert_eq!(askpass_kind("Please type 'yes', 'no' or the fingerprint: ", h), Refuse);
        assert_eq!(askpass_id("temp:0a1b"), Some("0a1b"));
        for k in ["session:0a", "temp:", "temp:..\\x", "temp:a/b"] {
            assert_eq!(askpass_id(k), None, "{k}");
        }
    }

    #[test]
    fn a_wrong_password_is_not_hammered() {
        let p = std::env::temp_dir().join(format!("rr-asked-{}", crate::store::new_id()));
        assert!(may_send_password(&p, 1000) && may_send_password(&p, 1001));
        assert!(!may_send_password(&p, 1005) && !may_send_password(&p, 1119));
        assert!(may_send_password(&p, 1120), "a later drop reconnects");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn leftover_temporary_passwords_are_forgotten() {
        let d = std::env::temp_dir().join(format!("rr-left-{}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        for n in ["ssh-ab12.cmd", "ssh-ab12.asked", "ssh-ab12.stop", "other.cmd"] {
            std::fs::write(d.join(n), b"").unwrap();
        }
        let mut gone = Vec::new();
        forget_leftovers_in(&d, |k| gone.push(k.to_string()));
        assert_eq!(gone, ["temp:ab12"]);
        assert!(d.join("ssh-ab12.cmd").exists() && d.join("other.cmd").exists(), "a running window keeps its script");
        assert!(!d.join("ssh-ab12.asked").exists() && !d.join("ssh-ab12.stop").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn window_script_quotes_and_stops() {
        assert_eq!(batch_quote("C:\\keys\\").unwrap(), "\"C:\\keys\\\\\"");
        assert_eq!(batch_quote("50%").unwrap(), "\"50%%\"");
        // The real script, with a harmless command in place of ssh.
        let d = std::env::temp_dir().join(format!("rr-scr-{}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        let stop = d.join("s.stop");
        std::fs::write(&stop, b"").unwrap();
        let script = window_script("t", "cmd /c exit 255", "1", &batch_quote(&stop.to_string_lossy()).unwrap()).unwrap();
        let bat = d.join("t.cmd");
        std::fs::write(&bat, script).unwrap();
        let o = Command::new(crate::winsec::system32().join("cmd.exe")).arg("/d").arg("/c").arg(&bat).stdin(Stdio::null()).output().unwrap();
        let t = String::from_utf8_lossy(&o.stdout).into_owned();
        assert!(t.contains("SSH ended (exit code 255)") && !t.contains("Reconnecting"), "{t}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn freerdp_certificate_modes() {
        let mut s = Session { host: "pc".into(), ..Session::default() };
        assert!(rdp_args(&s, &creds("u", "p")).contains(&"/cert:tofu".to_string()));
        s.rdp.strict_cert = true;
        s.rdp.ignore_cert = true;
        assert!(rdp_args(&s, &creds("u", "p")).contains(&"/cert:deny".to_string()), "strict wins");
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;

    #[test]
    fn policies_win_over_the_session() {
        let all = Policies::from(|_| Some(1));
        let mut s = Session { protocol: Protocol::Rdp, ..Session::default() };
        s.rdp.ignore_cert = true;
        enforce(&all, &mut s).unwrap();
        assert!(s.rdp.auth_level() == 1 && !s.rdp.clipboard);
        s.rdp.extra_args = "/cert:ignore".into();
        assert!(enforce(&all, &mut s).is_err());
        s.protocol = Protocol::Vnc;
        s.vnc.allow_public = true;
        enforce(&all, &mut s).unwrap();
        assert!(!s.vnc.allow_public && !s.vnc.clipboard);
        s.protocol = Protocol::Ssh;
        s.ssh.legacy_algorithms = true;
        enforce(&all, &mut s).unwrap();
        assert!(!s.ssh.legacy_algorithms);
        s.ssh.extra_args = "-o HostKeyAlgorithms=+ssh-rsa".into();
        assert!(enforce(&all, &mut s).is_err());
        assert!(enforce(&Policies::default(), &mut s).is_ok(), "no policy, no limits");
    }
}
