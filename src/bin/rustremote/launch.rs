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

use crate::store::{Protocol, RdpEngine, RdpNetwork, Session, Settings, SshOptions};
use crate::winrdp;
use rustremote::{policy::Policies, NAME};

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
    one_line("The user name", &c.username)?;
    one_line("The domain", &c.domain)?;
    one_line("The password", &c.password)?;
    one_line("The session name", &s.name)?;
    match s.protocol {
        Protocol::Ssh => {
            if c.username.starts_with('-') {
                bail!("The user name can't start with a dash");
            }
            // A ProxyCommand in ~/.ssh/config may put the username into a shell (%r).
            if c.username.contains(|c: char| "\"'`;|&<>(){}".contains(c)) {
                bail!("The user name contains characters that aren't allowed there");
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
            one_line("Extra FreeRDP arguments", &s.rdp.extra_args)?;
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
                s.rdp.allow_no_nla = false;
            }
            s.rdp.clipboard &= !p.no_clipboard;
            if (p.valid_rdp_certificate || p.no_clipboard) && !s.rdp.extra_args.trim().is_empty() {
                bail!("Extra FreeRDP arguments {BLOCKED}");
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
            // As the policy says. (Without it, `JumpRules` covers jump hosts.)
            if !s.ssh.jump_host.trim().is_empty() || config_jumps(s) {
                bail!("Jump hosts (also ProxyJump in the ssh config file) {BLOCKED}");
            }
        }
        Protocol::Ssh | Protocol::CloudPc => {}
    }
    Ok(())
}

/// Does ~/.ssh/config send this session through a jump host?
fn config_jumps(s: &Session) -> bool {
    let nobody = ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() };
    // Only ask ssh about values that are safe to give it.
    !s.host.is_empty()
        && validate(s, &nobody).is_ok()
        && find_ssh().is_some_and(|ssh| ssh_route(&ssh, &ssh_args(s, &nobody), &s.host).jump)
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
pub fn no_console(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}
#[cfg(not(windows))]
pub fn no_console(_: &mut Command) {}

/// For tests: a program without a console window. Each window would stay open
/// in Windows Terminal, unseen, when it is the default one.
#[cfg(test)]
pub fn unseen(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(exe);
    no_console(&mut c);
    c
}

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
    // The separate window only has the standard mode, which doesn't encrypt the
    // screen. Never use it instead of the one asked for.
    if s.vnc.live {
        bail!("Live video only works in tabs, so nothing was sent. Turn on opening sessions in tabs (Settings), or turn Live video off for this session.");
    }
    let exe = std::env::current_exe().context("locating rustremote.exe")?;
    let mut cmd = Command::new(exe);
    cmd.arg("--vnc-viewer")
        .args(["--host", &s.host])
        .args(["--port", &s.port.to_string()])
        .args(["--title", &format!("{} - {NAME}", s.name)]);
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
    if s.vnc.allow_old_login {
        cmd.arg("--allow-old-login");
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

/// Starts `cmd`; `cleanup` runs when it ends, or at once if it can't start.
fn start_then_clean(cmd: Command, s: &Session, cleanup: impl FnOnce() + Send + 'static) -> Result<Connection> {
    match spawn(cmd, Zeroizing::default(), s) {
        Ok(mut conn) => {
            conn.on_exit = Some(Box::new(cleanup));
            Ok(conn)
        }
        Err(e) => {
            cleanup();
            Err(e)
        }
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
        match winrdp::store_credential(&target, &user, &c.password) {
            Ok(existed) => created = !existed,
            Err(e) => {
                let _ = std::fs::remove_file(&rdp);
                return Err(e);
            }
        }
    }
    let mut cmd = Command::new(exe);
    cmd.arg(&rdp);
    let note = format!("Started Windows Remote Desktop with {}", rdp.display());
    let conn = start_then_clean(cmd, s, move || {
        if created {
            winrdp::delete_credential(&target);
        }
        let _ = std::fs::remove_file(&rdp);
    })?;
    if let Ok(mut l) = conn.log.lock() {
        l.push(note);
    }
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
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    search_dirs(std::env::var_os("PATH"), exe_dir.as_deref())
        .iter()
        .flat_map(|d| FREERDP_NAMES.iter().map(move |n| d.join(n)))
        .find(|p: &PathBuf| Path::is_file(p))
}

/// Where FreeRDP is looked for: Program Files, then PATH. Never the current
/// folder or beside this program, where a download could plant one.
fn search_dirs(path: Option<std::ffi::OsString>, exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for base in ["C:\\Program Files\\FreeRDP", "C:\\Program Files (x86)\\FreeRDP"] {
        dirs.push(PathBuf::from(base).join("bin"));
        dirs.push(PathBuf::from(base));
    }
    dirs.extend(path_dirs(path, exe_dir));
    dirs.retain(|d| d.is_absolute());
    dirs
}

fn path_dirs(path: Option<std::ffi::OsString>, exe_dir: Option<&Path>) -> Vec<PathBuf> {
    let beside = |d: &Path| exe_dir.is_some_and(|e| d.to_string_lossy().to_lowercase().starts_with(&e.to_string_lossy().to_lowercase()));
    path.map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter(|d| d.is_absolute() && !beside(d))
        .collect()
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
    let exe_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    path_dirs(std::env::var_os("PATH"), exe_dir.as_deref())
        .into_iter()
        .map(|d| d.join("ssh.exe"))
        .find(|p| p.is_file())
}

/// The secure defaults of a session, for its own machine and any jump host.
fn safety_options(o: &SshOptions) -> Vec<(&'static str, &'static str)> {
    let mut v = vec![("StrictHostKeyChecking", "ask")];
    if !o.forward_agent {
        v.push(("ForwardAgent", "no"));
    }
    if !o.legacy_algorithms {
        // Remove SHA-1, 64-bit MACs and DSA; keep whatever else ssh offers.
        v.push(("KexAlgorithms", "-*sha1"));
        v.push(("MACs", "-hmac-sha1*,umac-64*"));
        v.push(("HostKeyAlgorithms", "-ssh-rsa*,ssh-dss*"));
        // Signing in with a key, too. This older name of PubkeyAcceptedAlgorithms
        // is understood by every version.
        v.push(("PubkeyAcceptedKeyTypes", "-ssh-rsa*,ssh-dss*"));
    }
    v
}

/// A config file with the session's secure defaults, for as long as the session
/// runs. ssh reaches a jump host through a second ssh, which gets none of the
/// options on the command line, but does get the config file ("-F").
pub struct JumpRules(PathBuf);

impl Drop for JumpRules {
    fn drop(&mut self) {
        // An SSH window that stays open still needs it to reconnect.
        if !APP_EXITING.load(Ordering::Relaxed) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

impl JumpRules {
    /// Writes the file and has the ssh arguments in `args`, from `at` on, use it.
    pub fn apply(o: &SshOptions, args: &mut Vec<String>, at: usize) -> Result<Self> {
        let dir = ssh_temp_dir();
        std::fs::create_dir_all(&dir)?;
        crate::winsec::make_private(&dir);
        let dir = plain_path(&dir).with_context(|| {
            format!("The jump host can't be given this session's safety settings, because the name of your temporary folder has a space or special character in it ({})", dir.display())
        })?;
        let path = format!("{dir}/ssh-{}.conf", crate::store::new_id());
        let rules = Self(PathBuf::from(&path));
        crate::winsec::write_private(&rules.0, jump_config(o, take_config(args, at)).as_bytes())?;
        // First, so that a "-F" that was missed still wins.
        args.splice(at..at, ["-F".to_string(), path]);
        Ok(rules)
    }
}

/// The secure defaults, then what ssh would read by itself: for ssh the first
/// value of an option counts.
fn jump_config(o: &SshOptions, own: Option<String>) -> String {
    let mut text: String = safety_options(o).iter().map(|(k, v)| format!("{k} {v}\n")).collect();
    let files = match own {
        Some(f) if f.eq_ignore_ascii_case("none") => vec![],
        Some(f) => vec![std::path::absolute(&f).map_or(f, |p| p.to_string_lossy().into_owned())],
        None if cfg!(windows) => {
            let system = std::env::var("ProgramData").unwrap_or_else(|_| "C:/ProgramData".into());
            vec!["~/.ssh/config".into(), format!("{system}/ssh/ssh_config")]
        }
        None => vec!["~/.ssh/config".into(), "/etc/ssh/ssh_config".into()],
    };
    for f in files {
        // ssh skips files that don't exist.
        text += &format!("Include \"{}\"\n", slashes(&f));
    }
    text
}

/// Takes the user's own "-F file" (from "Extra ssh args") out of `args`.
pub fn take_config(args: &mut Vec<String>, at: usize) -> Option<String> {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let i = (at..end).rev().find(|&i| args[i].starts_with("-F"))?;
    let flag = args.remove(i);
    match flag.strip_prefix("-F") {
        Some("") if i + 1 < end => Some(args.remove(i)),
        Some(f) => Some(f.to_string()),
        None => None,
    }
}

fn slashes(path: &str) -> String {
    if cfg!(windows) { path.replace('\\', "/") } else { path.to_string() }
}

/// The folder's path if ssh can hand it to its second ssh, which it does
/// without quotes. On Windows the short name of a folder will do.
fn plain_path(dir: &Path) -> Option<String> {
    let plain = |p: &str| p.chars().all(|c| c.is_alphanumeric() || "/:._-+~".contains(c)).then(|| p.to_string());
    let long = slashes(&dir.to_string_lossy());
    plain(&long).or_else(|| plain(&slashes(&crate::winsec::short_path(dir)?)))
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
    for (key, value) in safety_options(o) {
        opt(&mut a, &format!("{key}={value}"));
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

/// How ssh will get there (`ssh -G`, which connects to nothing), since
/// ~/.ssh/config can rename hosts and add jump hosts.
pub struct Route {
    /// The machine ssh logs in to: its password prompts use this name.
    pub host: String,
    /// A jump host or proxy command is in between. It writes to the same
    /// terminal and can imitate the machine's prompt, so a saved password is
    /// never given out by itself then.
    pub proxied: bool,
    /// It is a jump host (ProxyJump), which is a second ssh.
    pub jump: bool,
}

/// Shown when that stops a saved password.
pub const PROXY_NOTICE: &str = "Type the password yourself: saved passwords aren't sent through a jump host or proxy, which could imitate the prompt.";

pub fn ssh_route(ssh: &Path, args: &[String], host: &str) -> Route {
    let mut cmd = Command::new(ssh);
    cmd.arg("-G").args(args).stdin(Stdio::null());
    no_console(&mut cmd);
    let out = cmd.output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    // No answer: assume the worst.
    let Some(out) = out else { return Route { host: host.to_string(), proxied: true, jump: false } };
    let value = |key: &str| out.lines().find_map(|l| l.strip_prefix(key).map(str::trim));
    let set = |k: &str| value(k).is_some_and(|v| !v.eq_ignore_ascii_case("none"));
    let jump = set("proxyjump ");
    Route { host: value("hostname ").unwrap_or(host).to_string(), proxied: jump || set("proxycommand "), jump }
}

/// Has ssh say "Authenticated to ..." once the login has really succeeded (its
/// VERBOSE level). False, with nothing changed, if the session's extra
/// arguments set how much it says.
pub fn add_login_report(args: &mut Vec<String>, s: &Session) -> bool {
    let extra = s.ssh.extra_args.to_ascii_lowercase();
    if extra.split_whitespace().any(|a| a.starts_with("-q") || a.contains("loglevel")) {
        return false;
    }
    // Last before "--", so that "-v" from the user still wins. No shared
    // connections: a second ssh over one never logs in itself.
    let at = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let more = ["-o", "LogLevel=VERBOSE", "-o", "ControlMaster=no", "-o", "ControlPath=none"];
    args.splice(at..at, more.map(String::from));
    true
}

/// How the line that says so starts.
pub const LOGGED_IN: &str = "Authenticated to ";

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
pub fn ssh_temp_dir() -> PathBuf {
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

/// Is this ssh's own question for the passphrase of `key_file`? ssh puts
/// "(user@host) " in front of anything a server asks.
fn passphrase_for(prompt: &str, key_file: &str) -> bool {
    let norm = |p: &str| p.replace('\\', "/").to_lowercase();
    let lower = prompt.trim().to_lowercase();
    let asked = lower.strip_prefix("enter passphrase for key '").and_then(|r| r.rsplit_once('\'')).map(|(p, _)| norm(p));
    let mine = norm(key_file.trim().trim_matches('"').trim_start_matches('~'));
    !mine.is_empty() && asked.is_some_and(|a| a.ends_with(&mine))
}

/// What an SSH_ASKPASS prompt is asking for. `host` is the only machine the
/// password may go to (without it none is given out), `key_file` the session's.
pub fn askpass_kind(prompt: &str, host: Option<&str>, key_file: Option<&str>) -> Askpass {
    let lower = prompt.trim().to_lowercase();
    if lower.contains("(yes/no") {
        Askpass::HostKey
    } else if key_file.is_some_and(|k| passphrase_for(prompt, k)) {
        Askpass::Passphrase
    } else if lower.contains("password") && !lower.contains("passphrase") && host.is_some_and(|h| prompt_names_host(prompt, h)) {
        Askpass::Password
    } else {
        Askpass::Refuse
    }
}

/// As in a tab, the saved password is only given this soon after ssh starts.
/// The window script writes `stamp` before every start.
pub fn started_lately(stamp: &Path) -> bool {
    let age = std::fs::metadata(stamp).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    age.is_some_and(|a| a.as_secs() < 120)
}

/// `started_lately` for the askpass key `id`.
pub fn askpass_in_time(id: &str) -> bool {
    started_lately(&ssh_temp_dir().join(format!("ssh-{id}.start")))
}

/// The user turned down the host key: the SSH window must not reconnect and ask again.
pub fn askpass_stop(id: &str) {
    let _ = std::fs::write(ssh_temp_dir().join(format!("ssh-{id}.stop")), b"");
}

/// Marks an mstsc login as made by this app, in the entry's comment.
const MSTSC_MARK: &str = "RustRemote";

/// Saves the password askpass will read: kept only until you sign out of
/// Windows, unlike what the `keyring` crate writes.
#[cfg(windows)]
fn write_temp_password(service: &str, key: &str, password: &str) -> Result<()> {
    use windows_sys::Win32::Security::Credentials::{CredWriteW, CREDENTIALW, CRED_PERSIST_SESSION, CRED_TYPE_GENERIC};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    // The names `keyring` uses, so that it reads and deletes this entry.
    let (mut target, mut user) = (wide(&format!("{key}.{service}")), wide(key));
    let blob: Zeroizing<Vec<u8>> = Zeroizing::new(password.encode_utf16().flat_map(u16::to_le_bytes).collect());
    // SAFETY: an all-zero CREDENTIALW is valid; the pointers outlive the call.
    let ok = unsafe {
        let mut cred: CREDENTIALW = std::mem::zeroed();
        cred.Type = CRED_TYPE_GENERIC;
        cred.TargetName = target.as_mut_ptr();
        cred.UserName = user.as_mut_ptr();
        cred.CredentialBlobSize = blob.len() as u32;
        cred.CredentialBlob = blob.as_ptr() as *mut u8;
        cred.Persist = CRED_PERSIST_SESSION;
        CredWriteW(&cred, 0)
    };
    if ok == 0 {
        bail!("could not hand the password to ssh: {}", std::io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(windows))]
fn write_temp_password(_: &str, key: &str, password: &str) -> Result<()> {
    crate::secrets::set(key, password)
}

/// Deletes the credentials matching `filter` that `ours` accepts.
/// `ours` gets the type, target, user name and comment.
#[cfg(windows)]
fn delete_credentials(filter: &str, ours: impl Fn(u32, &str, &str, &str) -> bool) {
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CredEnumerateW, CredFree, CREDENTIALW};
    let filter: Vec<u16> = filter.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Windows returns `count` valid entries, freed once with CredFree;
    // their strings are null or zero-terminated.
    unsafe {
        let text = |p: *const u16| {
            if p.is_null() {
                return String::new();
            }
            let n = (0..).take_while(|&i| *p.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        };
        let (mut count, mut list) = (0u32, std::ptr::null_mut::<*mut CREDENTIALW>());
        if CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut list) == 0 {
            return;
        }
        for &c in std::slice::from_raw_parts(list, count as usize) {
            let c = &*c;
            if ours(c.Type, &text(c.TargetName), &text(c.UserName), &text(c.Comment)) {
                CredDeleteW(c.TargetName, c.Type, 0);
            }
        }
        CredFree(list.cast());
    }
}

#[cfg(windows)]
fn forget_temp_passwords(service: &str) {
    use windows_sys::Win32::Security::Credentials::CRED_TYPE_GENERIC;
    delete_credentials("temp:*", |kind, target, user, _| {
        kind == CRED_TYPE_GENERIC && askpass_id(user).is_some() && target == format!("{user}.{service}")
    });
}

#[cfg(windows)]
fn forget_mstsc_logins(mark: &str) {
    use windows_sys::Win32::Security::Credentials::CRED_TYPE_DOMAIN_PASSWORD;
    delete_credentials("TERMSRV/*", |kind, _, _, comment| kind == CRED_TYPE_DOMAIN_PASSWORD && comment == mark);
}

/// Removes what a crash or sign-out left behind: temporary passwords, mstsc
/// logins marked as ours, and old files. Called at start-up, when no other
/// copy is running.
pub fn forget_leftover_passwords() {
    #[cfg(windows)]
    {
        forget_temp_passwords("RustRemote");
        forget_mstsc_logins(MSTSC_MARK);
    }
    remove_leftover_files(&ssh_temp_dir());
}

fn remove_leftover_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some((_, ext)) = name.strip_prefix("ssh-").and_then(|n| n.split_once('.')) else { continue };
        // A window still open reads its script as it goes: only old ones go.
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if matches!(ext, "stop" | "log" | "start" | "sock") || (matches!(ext, "cmd" | "conf") && old.is_some_and(|a| a.as_secs() > 30 * 24 * 3600)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// The script of the SSH window: runs ssh, and again after a dropped link,
/// waiting 3 s longer each time (30 s at most). ssh writes its errors to `log`
/// (-E), which is shown after it ends and says whether trying again is any use.
#[allow(clippy::too_many_arguments)]
fn window_script(title: &str, line: &str, auto: &str, stop: &str, log: &str, start: &str, notice: Option<&str>, login_known: bool) -> Result<String> {
    // Full paths: cmd would take a program from the current folder or PATH first.
    let tool = |n: &str| batch_quote(&crate::winsec::system32().join(n).to_string_lossy());
    let (timeout, findstr) = (tool("timeout.exe")?, tool("findstr.exe")?);
    let notice = notice.map_or(String::new(), |n| format!("echo [{NAME}] {n}\r\n"));
    // Only a session that was working reconnects; if ssh can't tell, any may.
    let up = u8::from(!login_known);
    Ok(format!(
        "@echo off\r\n\
         set up={up}\r\n\
         title {title}\r\n\
         set n=0\r\n\
         :loop\r\n\
         if exist {log} del {log}\r\n\
         {notice}\
         echo x>{start}\r\n\
         {line}\r\n\
         set rc=%errorlevel%\r\n\
         if exist {log} type {log}\r\n\
         if %rc%==0 exit /b 0\r\n\
         if not %rc%==255 goto done\r\n\
         if exist {stop} goto done\r\n\
         {findstr} /c:\"Host key verification failed\" {log} >nul 2>nul && goto hostkey\r\n\
         {findstr} /c:\"Permission denied (\" /c:\"Too many authentication failures\" {log} >nul 2>nul && goto refused\r\n\
         {findstr} /c:\"Unable to negotiate with\" {log} >nul 2>nul && goto done\r\n\
         if not \"{auto}\"==\"1\" goto done\r\n\
         {findstr} /c:\"Authenticated to \" {log} >nul 2>nul && set up=1\r\n\
         if not \"%up%\"==\"1\" goto never\r\n\
         set /a n+=1\r\n\
         if %n% geq 30 goto done\r\n\
         set /a w=n*3\r\n\
         if %w% gtr 30 set w=30\r\n\
         echo.\r\n\
         echo [{NAME}] Connection failed or lost. Reconnecting in %w% seconds (attempt %n%, Ctrl+C to stop)...\r\n\
         {timeout} /t %w% /nobreak >nul\r\n\
         goto loop\r\n\
         :never\r\n\
         echo.\r\n\
         echo [{NAME}] Never got connected, so not trying again.\r\n\
         goto done\r\n\
         :hostkey\r\n\
         echo.\r\n\
         echo [{NAME}] This server's host key has changed or was not accepted. Not reconnecting.\r\n\
         goto done\r\n\
         :refused\r\n\
         echo.\r\n\
         echo [{NAME}] Login refused: check the user name, password or key. Not trying again, so the account isn't locked.\r\n\
         :done\r\n\
         echo.\r\n\
         echo [{NAME}] SSH ended (exit code %rc%).\r\n\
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
    let mut args = ssh_args(s, c);
    let agent = crate::ssh_agent::for_session(s, &c.username)?;
    if let Some(a) = &agent {
        a.fit(&mut args);
    }
    let route = ssh_route(&ssh, &args, &s.host);
    let rules = if route.jump { Some(JumpRules::apply(&s.ssh, &mut args, 0)?) } else { None };
    // Through a jump host or proxy, ssh asks in its window and you type.
    let (route, notice) = match route {
        _ if c.password.is_empty() => (None, None),
        r if r.proxied => (None, Some(PROXY_NOTICE)),
        r => (Some(r), None),
    };
    let title = format!("{} - {NAME} SSH", s.name).replace(['&', '|', '<', '>', '^', '%', '"'], " ");
    let auto = if s.ssh.auto_reconnect { "1" } else { "0" };
    let dir = ssh_temp_dir();
    std::fs::create_dir_all(&dir)?;
    crate::winsec::make_private(&dir);
    let id = crate::store::new_id();
    let file = |ext: &str| dir.join(format!("ssh-{id}.{ext}"));
    let (batch, stop, log_file, start) = (file("cmd"), file("stop"), file("log"), file("start"));
    let (stop_q, log_q) = (batch_quote(&stop.to_string_lossy())?, batch_quote(&log_file.to_string_lossy())?);
    let login_known = add_login_report(&mut args, s);
    let mut line = format!("{} -E {log_q}", batch_quote(&ssh.to_string_lossy())?);
    for arg in &args {
        line.push(' ');
        line.push_str(&batch_quote(arg)?);
    }
    let script = window_script(&title, &line, auto, &stop_q, &log_q, &batch_quote(&start.to_string_lossy())?, notice, login_known)?;
    crate::winsec::write_private(&batch, script.as_bytes())?;

    let mut cmd = Command::new(crate::winsec::system32().join("cmd.exe"));
    cmd.arg("/d").arg("/c").arg(&batch); // /d: no AutoRun commands from the registry

    let temp_key = match route {
        None => None,
        Some(route) => {
            let key = format!("temp:{id}");
            let exe = std::env::current_exe().context("locating rustremote.exe")?;
            write_temp_password("RustRemote", &key, &c.password)?;
            cmd.env("SSH_ASKPASS", exe)
                .env("SSH_ASKPASS_REQUIRE", "force")
                .env("DISPLAY", "localhost:0")
                .env(ASKPASS_ENV, &key)
                .env(ASKPASS_HOST_ENV, route.host)
                .env(ASKPASS_KEY_ENV, s.ssh.identity_file.trim());
            Some(key)
        }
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
                let _ = crate::secrets::delete(k); // tried again at the next start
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
            drop((rules, agent));
            if let Some(k) = temp_key {
                let _ = crate::secrets::delete(&k); // tried again at the next start
            }
            if !APP_EXITING.load(Ordering::Relaxed) {
                let _ = std::fs::remove_file(&batch);
                let _ = std::fs::remove_file(&log_file);
                let _ = std::fs::remove_file(&start);
                let _ = std::fs::remove_file(&stop);
            }
        })),
    })
}

/// Environment variable naming the credential-store entry askpass reads.
pub const ASKPASS_ENV: &str = "RUSTREMOTE_ASKPASS";
/// The only machine askpass may give that password to.
pub const ASKPASS_HOST_ENV: &str = "RUSTREMOTE_ASKPASS_HOST";
/// The session's key file: the only one whose passphrase askpass answers.
pub const ASKPASS_KEY_ENV: &str = "RUSTREMOTE_ASKPASS_KEY";

impl Connection {
    /// Ends the connection, including child processes (e.g. ssh under cmd).
    pub fn disconnect(&mut self) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let ok = Command::new(taskkill_path())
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

#[cfg(windows)]
fn taskkill_path() -> PathBuf {
    crate::winsec::system32().join("taskkill.exe")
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
            let o = unseen(&exe).arg("-G").args(&a).stdin(Stdio::null()).output().unwrap();
            let t = String::from_utf8_lossy(&o.stdout).to_lowercase();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            for l in t.lines().filter(|l| l.starts_with("macs ") || l.starts_with("kexalgorithms ") || l.starts_with("hostkeyalgorithms ")) {
                assert!(!l.contains("sha1") && !l.contains("umac-64") && !l.contains("ssh-rsa,") && !l.ends_with("ssh-rsa"), "{l}");
            }
            let r = ssh_route(&exe, &["-F".into(), "none".into(), "--".into(), "h".into()], "?");
            assert!(r.host == "h" && !r.proxied);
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
        let o = unseen(&exe).arg("-G").args(&a).stdin(Stdio::null()).output().unwrap();
        let t = String::from_utf8_lossy(&o.stdout).to_lowercase();
        assert!(t.lines().any(|l| l.trim() == "user me"), "{t}");
    }

    #[test]
    fn askpass_only_answers_what_it_should() {
        use Askpass::*;
        let ask = |p: &str| askpass_kind(p, Some("host"), Some("\"C:\\keys\\id\""));
        assert_eq!(ask("Are you sure you want to continue connecting (yes/no/[fingerprint])? "), HostKey);
        assert_eq!(ask("me@host's password: "), Password);
        assert_eq!(ask("(me@host) Password: "), Password);
        assert_eq!(ask("Enter passphrase for key 'C:\\keys\\id': "), Passphrase);
        // A jump host wording its own question, with or without line breaks.
        for p in [
            "(me@bastion) Passphrase:",
            "(me@bastion) Enter passphrase for key 'C:\\keys\\id': ",
            "(me@bastion) Password or passphrase: ",
            "(me@bastion) \r\nx@host's password: ",
            "Enter passphrase",
            "Enter passphrase for key 'C:\\other': ",
            "Please type 'yes', 'no' or the fingerprint: ",
        ] {
            assert_eq!(ask(p), Refuse, "{p}");
        }
        assert_eq!(askpass_kind("me@host's password: ", None, None), Refuse);
        assert_eq!(askpass_kind("Enter passphrase for key 'C:\\keys\\id': ", Some("host"), Some("")), Refuse);
        assert!(passphrase_for("Enter passphrase for key '/Users/me/.ssh/id': ", "~/.ssh/id"));
        assert_eq!(askpass_id("temp:0a1b"), Some("0a1b"));
        for k in ["session:0a", "temp:", "temp:..\\x", "temp:a/b"] {
            assert_eq!(askpass_id(k), None, "{k}");
        }
    }

    /// `ssh -G` only reads settings; nothing is connected.
    #[test]
    fn jump_hosts_and_proxies_are_noticed() {
        let Some(exe) = find_ssh() else { return };
        let route = |extra: &[&str]| {
            let a: Vec<String> = ["-F", "none"].iter().chain(extra).chain(&["--", "h"]).map(|a| a.to_string()).collect();
            ssh_route(&exe, &a, "h").proxied
        };
        assert!(!route(&[]) && !route(&["-o", "ProxyCommand=none"]));
        assert!(route(&["-J", "me@bastion.invalid"]));
        assert!(route(&["-o", "ProxyJump=bastion.invalid"]));
        assert!(route(&["-o", "ProxyCommand=nc %h %p"]));
        assert!(route(&["-o", "NoSuchOption=1"]), "no answer counts as proxied");
        // From a config file, as in ~/.ssh/config.
        let conf = std::env::temp_dir().join(format!("rr-conf-{}", crate::store::new_id()));
        std::fs::write(&conf, "Host h\n  ProxyJump bastion.invalid\n").unwrap();
        let a = ["-F".to_string(), conf.to_string_lossy().into_owned(), "--".into(), "h".into()];
        assert!(ssh_route(&exe, &a, "h").proxied);
        let _ = std::fs::remove_file(&conf);
    }

    #[test]
    fn live_video_never_falls_back_to_a_separate_window() {
        let mut s = Session { host: "mac.invalid".into(), ..Session::default() };
        s.vnc.live = true;
        let e = launch_vnc(&s, &creds("me", "x")).err().expect("refused").to_string();
        assert!(e.contains("nothing was sent"), "{e}");
    }

    #[test]
    fn helpers_are_not_taken_from_beside_the_app() {
        let root = if cfg!(windows) { "C:\\apps" } else { "/apps" };
        let app = Path::new(root).join("rr");
        let path = std::env::join_paths([app.clone(), app.join("freerdp"), PathBuf::from("."), Path::new(root).join("ok")]).unwrap();
        assert_eq!(path_dirs(Some(path.clone()), Some(&app)), [Path::new(root).join("ok")]);
        assert!(!search_dirs(Some(path), Some(&app)).iter().any(|d| d.starts_with(&app)));
        #[cfg(windows)]
        assert!(taskkill_path().is_absolute() && taskkill_path().starts_with(crate::winsec::system32()) && taskkill_path().is_file());
    }

    #[test]
    fn a_failed_start_cleans_up_at_once() {
        let done = Arc::new(AtomicBool::new(false));
        let d = done.clone();
        let s = Session::default();
        assert!(start_then_clean(Command::new("rr-no-such-program"), &s, move || d.store(true, Ordering::SeqCst)).is_err());
        assert!(done.load(Ordering::SeqCst));
    }

    /// Uses made-up entry names, removed again; never the app's real ones.
    #[cfg(windows)]
    #[test]
    fn leftover_passwords_are_session_only_and_removed() {
        use windows_sys::Win32::Security::Credentials::*;
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let persist = |target: &str, kind| unsafe {
            let mut p: *mut CREDENTIALW = std::ptr::null_mut();
            (CredReadW(wide(target).as_ptr(), kind, 0, &mut p) != 0).then(|| {
                let v = (*p).Persist;
                CredFree(p.cast());
                v
            })
        };
        let id = crate::store::new_id();
        let service = format!("RustRemoteTest-{id}");
        let key = format!("temp:{id}");
        let (temp, other) = (format!("{key}.{service}"), format!("{key}.{service}-other"));
        write_temp_password(&service, &key, "dummy").unwrap();
        write_temp_password(&format!("{service}-other"), &key, "dummy").unwrap();
        assert_eq!(keyring::Entry::new(&service, &key).unwrap().get_password().unwrap(), "dummy", "askpass can read it");
        assert_eq!(persist(&temp, CRED_TYPE_GENERIC), Some(CRED_PERSIST_SESSION));
        forget_temp_passwords(&service);
        assert_eq!(persist(&temp, CRED_TYPE_GENERIC), None);
        assert!(persist(&other, CRED_TYPE_GENERIC).is_some(), "other entries stay");
        unsafe { CredDeleteW(wide(&other).as_ptr(), CRED_TYPE_GENERIC, 0) };

        // An mstsc login with this test's own mark, and one without.
        let targets = [format!("TERMSRV/rr-test-{id}.invalid"), format!("TERMSRV/rr-test-{id}-mine.invalid")];
        for (i, t) in targets.iter().enumerate() {
            let (mut tw, mut user, mut mark) = (wide(t), wide("nobody"), wide(&service));
            unsafe {
                let mut c: CREDENTIALW = std::mem::zeroed();
                c.Type = CRED_TYPE_DOMAIN_PASSWORD;
                c.TargetName = tw.as_mut_ptr();
                c.UserName = user.as_mut_ptr();
                if i == 0 {
                    c.Comment = mark.as_mut_ptr();
                }
                c.Persist = CRED_PERSIST_SESSION;
                assert!(CredWriteW(&c, 0) != 0);
            }
        }
        forget_mstsc_logins(&service);
        assert_eq!(persist(&targets[0], CRED_TYPE_DOMAIN_PASSWORD), None);
        assert!(persist(&targets[1], CRED_TYPE_DOMAIN_PASSWORD).is_some(), "the user's own stays");
        unsafe { CredDeleteW(wide(&targets[1]).as_ptr(), CRED_TYPE_DOMAIN_PASSWORD, 0) };
    }

    #[test]
    fn the_password_window_closes() {
        let p = std::env::temp_dir().join(format!("rr-start-{}", crate::store::new_id()));
        assert!(!started_lately(&p), "no stamp, no password");
        std::fs::write(&p, b"x").unwrap();
        assert!(started_lately(&p));
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(121);
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
        assert!(!started_lately(&p));
        let _ = std::fs::remove_file(&p);
    }

    /// ssh says which command it runs to reach a jump host; nothing answers at
    /// that address. What that second ssh would use is asked with `-G`.
    #[test]
    fn a_jump_host_gets_the_sessions_safety_settings() {
        let Some(exe) = find_ssh() else { return };
        let conf = std::env::temp_dir().join(format!("rr-conf-{}", crate::store::new_id()));
        crate::winsec::write_private(&conf, b"StrictHostKeyChecking no\nForwardAgent yes\nHost 127.0.0.1\n  User fred\n  KexAlgorithms +diffie-hellman-group1-sha1\n  MACs +hmac-sha1\n").unwrap();
        let second = |s: &Session| {
            let mut a = vec!["-v".to_string()];
            a.extend(ssh_args(s, &creds("me", "")));
            assert!(ssh_route(&exe, &a, "h").jump);
            let rules = JumpRules::apply(&s.ssh, &mut a, 0).unwrap();
            assert!(ssh_route(&exe, &a, "h").jump, "still through the jump host");
            let o = unseen(&exe).args(&a).stdin(Stdio::null()).output().unwrap();
            let said = String::from_utf8_lossy(&o.stderr).into_owned();
            let line = said.lines().find(|l| l.contains("Executing proxy command")).unwrap_or_else(|| panic!("{said}")).to_string();
            let file = line.split(" -F ").nth(1).map(|r| r.split(' ').next().unwrap().to_string());
            let mut a = vec!["-G".to_string()];
            a.extend(file.into_iter().flat_map(|f| ["-F".to_string(), f]));
            a.push("127.0.0.1".into());
            let o = unseen(&exe).args(&a).stdin(Stdio::null()).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            let path = rules.0.clone();
            drop(rules);
            assert!(!path.exists());
            String::from_utf8_lossy(&o.stdout).to_lowercase()
        };
        let mut s = ssh("h.invalid");
        s.ssh.jump_host = "127.0.0.1:1".into();
        s.ssh.extra_args = format!("-F {}", slashes(&conf.to_string_lossy()));
        if s.ssh.extra_args.split_whitespace().count() == 2 {
            let t = second(&s);
            assert!(!t.contains("sha1") && !t.contains("umac-64") && !t.contains("ssh-rsa,"), "{t}");
            assert!(t.contains("stricthostkeychecking ask") && t.contains("forwardagent no"), "{t}");
            assert!(t.contains("user fred"), "the rest of the user's config still counts: {t}");
            s.ssh.legacy_algorithms = true;
            assert!(second(&s).contains("diffie-hellman-group1-sha1"), "\"Allow old algorithms\" covers the jump host too");
        }
        // With the config files ssh reads by itself.
        s.ssh.extra_args.clear();
        s.ssh.legacy_algorithms = false;
        let t = second(&s);
        assert!(!t.contains("sha1") && t.contains("stricthostkeychecking ask"), "{t}");
        let _ = std::fs::remove_file(&conf);
    }

    #[test]
    fn the_users_own_config_file_is_kept() {
        let take = |a: &[&str]| {
            let mut a: Vec<String> = a.iter().map(|a| a.to_string()).collect();
            let f = take_config(&mut a, 1);
            (f, a.join(" "))
        };
        assert_eq!(take(&["ssh", "-v", "-F", "x", "--", "h"]), (Some("x".into()), "ssh -v -- h".into()));
        assert_eq!(take(&["ssh", "-Fx", "--", "h"]), (Some("x".into()), "ssh -- h".into()));
        assert_eq!(take(&["ssh", "-v", "--", "-F"]), (None, "ssh -v -- -F".into()));
        let o = SshOptions::default();
        assert!(!jump_config(&o, Some("none".into())).contains("Include"));
        assert!(jump_config(&o, None).contains("Include \"~/.ssh/config\""));
    }

    #[test]
    fn a_folder_with_a_space_still_works_or_is_refused() {
        let d = std::env::temp_dir().join(format!("rr sp {}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        let p = plain_path(&d);
        assert!(p.as_ref().is_none_or(|p| !p.contains(' ') && Path::new(p).is_dir()), "{p:?}");
        assert!(cfg!(windows) || p.is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// `ssh -G` with the app's arguments and a config that asks for SHA-1.
    #[test]
    fn sha1_signatures_stay_off_and_jump_hosts_are_noticed() {
        let Some(exe) = find_ssh() else { return };
        let conf = std::env::temp_dir().join(format!("rr-conf-{}", crate::store::new_id()));
        std::fs::write(&conf, "PubkeyAcceptedAlgorithms +ssh-rsa\nHost far\n  ProxyJump bastion.invalid\n").unwrap();
        let mut s = ssh("h");
        let accepted = |s: &Session| {
            let mut a = vec!["-F".to_string(), conf.to_string_lossy().into_owned()];
            a.extend(ssh_args(s, &creds("me", "")));
            let o = unseen(&exe).arg("-G").args(&a).stdin(Stdio::null()).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            let t = String::from_utf8_lossy(&o.stdout).to_lowercase();
            let line = t.lines().find(|l| l.starts_with("pubkeyaccepted")).unwrap().to_string();
            line.split([' ', ',']).any(|x| x == "ssh-rsa")
        };
        assert!(!accepted(&s));
        s.ssh.legacy_algorithms = true;
        assert!(accepted(&s), "\"Allow old algorithms\" leaves the config's choice");
        let a = ["-F".to_string(), conf.to_string_lossy().into_owned(), "--".into(), "far".into()];
        assert!(ssh_route(&exe, &a, "far").jump);
        let _ = std::fs::remove_file(&conf);
    }

    #[test]
    fn login_report_is_asked_for_before_the_destination() {
        let mut s = ssh("h");
        let mut a = ssh_args(&s, &creds("me", ""));
        assert!(add_login_report(&mut a, &s));
        let at = |t: &str| a.iter().position(|x| x == t).unwrap();
        assert!(at("LogLevel=VERBOSE") < at("--"));
        for extra in ["-q", "-o LogLevel=QUIET"] {
            s.ssh.extra_args = extra.into();
            let mut a = ssh_args(&s, &creds("me", ""));
            let before = a.clone();
            assert!(!add_login_report(&mut a, &s) && a == before, "{extra}");
        }
        // ssh accepts what was added (`-G` connects to nothing).
        if let Some(exe) = find_ssh() {
            let s = ssh("h");
            let mut a = vec!["-F".to_string(), "none".into()];
            a.extend(ssh_args(&s, &creds("me", "")));
            add_login_report(&mut a, &s);
            let o = unseen(&exe).arg("-G").args(&a).stdin(Stdio::null()).output().unwrap();
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        }
    }

    #[test]
    fn leftover_files_are_removed() {
        let d = std::env::temp_dir().join(format!("rr-left-{}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        for n in ["ssh-ab12.cmd", "ssh-ab12.conf", "ssh-ab12.log", "ssh-ab12.stop", "other.log"] {
            std::fs::write(d.join(n), b"").unwrap();
        }
        remove_leftover_files(&d);
        assert!(d.join("ssh-ab12.cmd").exists() && d.join("ssh-ab12.conf").exists() && d.join("other.log").exists(), "a running window keeps its script");
        assert!(!d.join("ssh-ab12.log").exists() && !d.join("ssh-ab12.stop").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The real window script, with a harmless stand-in for ssh.
    #[cfg(windows)]
    #[test]
    fn window_script_quotes_and_stops() {
        assert_eq!(batch_quote("C:\\keys\\").unwrap(), "\"C:\\keys\\\\\"");
        assert_eq!(batch_quote("50%").unwrap(), "\"50%%\"");
        let d = std::env::temp_dir().join(format!("rr-scr-{}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        let q = |n: &str| batch_quote(&d.join(n).to_string_lossy()).unwrap();
        let run = |messages: &[&str]| {
            // Says one message per run, the last one from then on.
            let mut fake = String::from("@echo off\r\nset /a k+=1\r\n");
            for (i, m) in messages.iter().enumerate() {
                let test = if i + 1 == messages.len() { "geq" } else { "equ" };
                fake += &format!("if %k% {test} {} echo {m}>>{}\r\n", i + 1, q("s.log"));
            }
            fake += "echo ran\r\nexit /b 255\r\n";
            std::fs::write(d.join("fake.cmd"), fake).unwrap();
            let line = format!("call {}", q("fake.cmd"));
            let script = window_script("t", &line, "1", &q("s.stop"), &q("s.log"), &q("s.start"), Some("a notice"), true).unwrap();
            std::fs::write(d.join("t.cmd"), script).unwrap();
            let o = unseen(crate::winsec::system32().join("cmd.exe")).arg("/d").arg("/c").arg(d.join("t.cmd")).stdin(Stdio::null()).output().unwrap();
            let t = String::from_utf8_lossy(&o.stdout).into_owned();
            assert!(started_lately(&d.join("s.start")));
            assert!(t.contains("a notice") && t.contains("SSH ended (exit code 255)") && t.contains(&messages[messages.len() - 1].replace('^', "")), "{t}");
            (t.matches("ran\r\n").count(), t)
        };
        let (runs, t) = run(&["Host key verification failed."]);
        assert!(runs == 1 && t.contains("host key has changed"), "{t}");
        let (runs, t) = run(&["me@h: Permission denied ^(publickey,password^)."]);
        assert!(runs == 1 && t.contains("Login refused"), "{t}");
        // No answer the first time: not retried.
        let (runs, t) = run(&["ssh: connect to host h port 22: Connection timed out"]);
        assert!(runs == 1 && t.contains("Never got connected"), "{t}");
        // A working session that dropped is; a refusal on the retry ends it.
        let (runs, t) = run(&["Authenticated to h.", "me@h: Permission denied ^(password^)."]);
        assert!(runs == 2 && t.contains("Reconnecting"), "{t}");
        std::fs::write(d.join("s.stop"), b"").unwrap();
        let (runs, t) = run(&["declined"]);
        assert!(runs == 1 && !t.contains("Reconnecting"), "{t}");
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
        s.ssh.extra_args.clear();
        s.ssh.jump_host = "me@bastion".into();
        assert!(enforce(&all, &mut s).is_err(), "a jump host would not get the rules");
        assert!(enforce(&Policies::default(), &mut s).is_ok());
        s.ssh.jump_host.clear();
        s.ssh.extra_args = "-o HostKeyAlgorithms=+ssh-rsa".into();
        assert!(enforce(&Policies::default(), &mut s).is_ok(), "no policy, no limits");
    }
}
