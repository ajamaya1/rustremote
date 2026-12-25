//! "Check for updates": new versions come from the project's GitHub releases.
//!
//! A release is installed only if its SHA256SUMS.txt carries a valid
//! signature from the release key built into this program, and the download
//! matches the hash listed there. So a changed file, a fake release or a
//! hijacked download is refused, even though the download itself is public.
//!
//! The vault, sessions and settings are never touched: only the program
//! itself is replaced. Downloads go in an `updates` folder of their own.

use anyhow::{bail, Context, Result};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use eframe::egui;
use rustremote::NAME;
use std::sync::{Arc, Mutex};

pub const REPO: &str = "ajamaya1/rustremote";

/// Ed25519 public key whose private half signs releases. The owner keeps it; it is never in the repository.
const RELEASE_KEY: [u8; 32] = [
    0x90, 0x28, 0xa2, 0xd0, 0x5e, 0x32, 0x15, 0x77, 0x11, 0xa5, 0x45, 0xe8, 0x7b, 0xf3, 0xef, 0xdf, 0x0e, 0xe0, 0x93, 0x4f, 0xf6, 0x42, 0x50,
    0xf7, 0xf4, 0x2c, 0x0e, 0xac, 0x79, 0x2c, 0x9c, 0xcd,
];

pub const SUMS: &str = "SHA256SUMS.txt";
pub const SIG: &str = "SHA256SUMS.txt.sig";

const MAX_JSON: u64 = 2 << 20;
const MAX_SUMS: u64 = 64 << 10;
const MAX_SIG: u64 = 4 << 10;
const MAX_ASSET: u64 = 200_000_000;

/// The only places an update is ever fetched from, redirects included.
const HOSTS: [&str; 4] = ["api.github.com", "github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];

/// Downloads go in folders of this name, with a random ending.
const WORK_PREFIX: &str = "RustRemote-update-";

/// Holds the version an install was started for, to say if it didn't happen.
const PENDING: &str = "pending-version";

/// The file this computer installs from a release.
pub fn asset_suffix() -> &'static str {
    suffix_for(cfg!(windows), std::env::consts::ARCH)
}

/// An Intel Mac must not be given the Apple-silicon app, which can't run on it.
fn suffix_for(windows: bool, arch: &str) -> &'static str {
    match (windows, arch) {
        (true, _) => "-x64.msi",
        (false, "aarch64") => "-mac-arm64.zip",
        (false, _) => "-mac-x86_64.zip",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Downloading(String),
    Ready(String),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub asset: String,
    pub asset_url: String,
    pub sums_url: String,
    pub sig_url: String,
}

struct Shared {
    state: State,
    release: Option<Release>,
    file: Option<Download>,
}

/// A download that passed the checks, and the signed hash it has to still have.
#[derive(Clone)]
struct Download {
    path: PathBuf,
    hash: [u8; 32],
    version: String,
}

#[derive(Clone)]
pub struct Updater(Arc<Mutex<Shared>>);

impl Default for Updater {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(Shared { state: State::Idle, release: None, file: None })))
    }
}

impl Updater {
    pub fn state(&self) -> State {
        self.0.lock().unwrap().state.clone()
    }

    fn set(&self, s: State, ctx: &egui::Context) {
        self.0.lock().unwrap().state = s;
        ctx.request_repaint();
    }

    pub fn check(&self, ctx: &egui::Context) {
        self.check_under(ctx, rustremote::policy::get());
    }

    fn check_under(&self, ctx: &egui::Context, p: &rustremote::policy::Policies) {
        if p.no_update_check {
            return; // nothing is found, so nothing can be downloaded or installed
        }
        if matches!(self.state(), State::Checking | State::Downloading(_)) {
            return;
        }
        self.set(State::Checking, ctx);
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            sweep(&update_root(), DAY);
            let s = match latest() {
                Ok(Some(r)) => {
                    let v = r.version.clone();
                    me.0.lock().unwrap().release = Some(r);
                    State::Available(v)
                }
                Ok(None) => State::UpToDate,
                Err(e) => State::Failed(format!("{e:#}")),
            };
            crate::audit::log("update.checked", &format!("{s:?}"));
            me.set(s, &ctx);
        });
    }

    pub fn download(&self, ctx: &egui::Context) {
        let Some(r) = self.0.lock().unwrap().release.clone() else { return };
        self.set(State::Downloading(r.version.clone()), ctx);
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
            let s = match fetch_verified(&r) {
                Ok(d) => {
                    me.0.lock().unwrap().file = Some(d);
                    crate::audit::log("update.downloaded", &format!("version={}", r.version));
                    State::Ready(r.version.clone())
                }
                Err(e) => State::Failed(format!("{e:#}")),
            };
            me.set(s, &ctx);
        });
    }

    /// Starts the installer. On success the caller closes the app; the new
    /// version starts by itself once installed.
    pub fn install(&self) -> Result<()> {
        self.install_with(&crate::store::data_dir(), &update_root(), install)
    }

    /// `log`: where the security log is. `start` gets the file, still open.
    fn install_with(&self, log: &Path, root: &Path, start: impl FnOnce(&Path, File) -> Result<()>) -> Result<()> {
        let d = self.0.lock().unwrap().file.clone().context("nothing downloaded")?;
        // Checked again, as it has been lying on the disk since the download.
        let held = lock_verified(&d.path, &d.hash).inspect_err(|e| refused(log, &d.version, e))?;
        // The version, not the path: the log holds no user names.
        crate::audit::log_in(log, "update.installing", &format!("version={}", d.version));
        let _ = std::fs::write(root.join(PENDING), &d.version);
        start(&d.path, held).inspect_err(|_| {
            let _ = std::fs::remove_file(root.join(PENDING));
        })
    }
}

fn refused(log: &Path, version: &str, why: &anyhow::Error) {
    crate::audit::log_in(log, "update.refused", &format!("version={version} reason={why}"));
}

/// The version of an update that was started but, going by the version now
/// running, didn't happen. Says so once.
pub fn not_installed() -> Option<String> {
    not_installed_in(&update_root(), env!("CARGO_PKG_VERSION"))
}

fn not_installed_in(root: &Path, current: &str) -> Option<String> {
    let p = root.join(PENDING);
    let v = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(p);
    is_newer(&v, current).then(|| v.trim().to_string())
}

// ---------------------------------------------------------------- checking

/// (major, minor, patch) of "v1.2.3" or "1.2.3"; anything after '-' or '+' is ignored.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches('v');
    let s = s.split(['-', '+']).next()?;
    let mut it = s.split('.').map(|p| p.parse::<u64>().ok());
    let v = (it.next()??, it.next()??, it.next().unwrap_or(Some(0))?);
    it.next().is_none().then_some(v)
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// The newest release, if it is newer than this program and has everything
/// this computer needs.
fn latest() -> Result<Option<Release>> {
    let body = curl(&format!("https://api.github.com/repos/{REPO}/releases/latest"), true, MAX_JSON)?;
    release_from_json(&body, asset_suffix(), env!("CARGO_PKG_VERSION"))
}

/// `None` if the release isn't newer than `current`: an older or equal one is
/// never offered, whatever else is wrong with it.
pub fn release_from_json(body: &[u8], suffix: &str, current: &str) -> Result<Option<Release>> {
    if body.len() as u64 > MAX_JSON {
        bail!("GitHub sent too much");
    }
    let j: serde_json::Value = serde_json::from_slice(body).context("GitHub sent something unexpected")?;
    if j["draft"].as_bool() == Some(true) || j["prerelease"].as_bool() == Some(true) {
        return Ok(None);
    }
    let tag = j["tag_name"].as_str().context("the release has no version")?;
    let version = tag.trim_start_matches('v').to_string();
    if parse_version(&version).is_none() {
        bail!("the release version \"{tag}\" isn't a version number");
    }
    if !is_newer(&version, current) {
        return Ok(None);
    }
    let assets = j["assets"].as_array().context("the release has no files")?;
    let find = |wanted: &str| {
        assets.iter().find_map(|a| {
            let url = a["browser_download_url"].as_str()?;
            (a["name"].as_str()? == wanted && safe_name(wanted) && release_url(url)).then(|| url.to_string())
        })
    };
    // The exact name, because the signed hash list names files: an old signed
    // installer can't be passed off as a newer version.
    let asset = format!("{NAME}-{version}{suffix}");
    let Some(asset_url) = find(&asset) else {
        bail!("version {version} has no download for this computer yet");
    };
    let sums_url = find(SUMS).context("the release has no SHA256SUMS.txt")?;
    let sig_url = find(SIG).context("the release isn't signed")?;
    Ok(Some(Release { version, asset, asset_url, sums_url, sig_url }))
}

/// An https address on one of GitHub's hosts, with no port or user name.
fn allowed_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    url.len() < 4096 && url.bytes().all(|b| b.is_ascii_graphic() && !b"\\\"<>".contains(&b)) && HOSTS.iter().any(|h| host.eq_ignore_ascii_case(h))
}

/// A file of this project's releases, which is what the API may point to.
fn release_url(url: &str) -> bool {
    let start = format!("https://github.com/{REPO}/releases/download/");
    allowed_url(url) && url.get(..start.len()).is_some_and(|s| s.eq_ignore_ascii_case(&start))
}

fn safe_name(n: &str) -> bool {
    !n.is_empty() && n.len() < 128 && !n.starts_with('.') && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

// ---------------------------------------------------------------- verifying

/// Checks the signature on SHA256SUMS.txt and returns the hash it lists for `name`.
pub fn signed_hash(sums: &[u8], sig: &[u8], key: &[u8; 32], name: &str) -> Result<[u8; 32]> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let sig: [u8; 64] = sig.try_into().ok().context("the release signature is damaged")?;
    let key = VerifyingKey::from_bytes(key).context("bad release key")?;
    key.verify_strict(sums, &Signature::from_bytes(&sig))
        .ok()
        .with_context(|| format!("the release signature is not valid: this download didn't come from {NAME}'s release key, so it was not installed"))?;
    let text = std::str::from_utf8(sums).context("SHA256SUMS.txt is damaged")?;
    for line in text.lines() {
        let Some((hex, file)) = line.trim().split_once(char::is_whitespace) else { continue };
        if file.trim().trim_start_matches('*') == name {
            return parse_hex32(hex).context("SHA256SUMS.txt is damaged");
        }
    }
    bail!("{name} isn't listed in the signed SHA256SUMS.txt")
}

fn parse_hex32(h: &str) -> Option<[u8; 32]> {
    let h = h.as_bytes();
    if h.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        let s = std::str::from_utf8(&h[i * 2..i * 2 + 2]).ok()?;
        *o = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

fn fetch_verified(r: &Release) -> Result<Download> {
    let sums = curl(&r.sums_url, false, MAX_SUMS)?;
    let sig = curl(&r.sig_url, false, MAX_SIG)?;
    let data = curl(&r.asset_url, false, MAX_ASSET)?;
    let hash = verify(&crate::store::data_dir(), r, &sums, &sig, &data, &RELEASE_KEY)?;
    let path = save(&update_root(), &r.asset, &data)?;
    Ok(Download { path, hash, version: r.version.clone() })
}

/// The signature and the hash. A failure is the one sign of tampering there
/// is, so it goes in the security log in `log`.
fn verify(log: &Path, r: &Release, sums: &[u8], sig: &[u8], data: &[u8], key: &[u8; 32]) -> Result<[u8; 32]> {
    signed_hash(sums, sig, key, &r.asset)
        .and_then(|hash| {
            // Also what catches a download that was cut short.
            if Sha256::digest(data).as_slice() != hash {
                bail!("the download doesn't match the signed hash, so it was not installed");
            }
            Ok(hash)
        })
        .inspect_err(|e| refused(log, &r.version, e))
}

const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 3600);

/// The app's own folder for downloads. On Windows the local one, so that the
/// installer doesn't travel with a roaming profile.
fn update_root() -> PathBuf {
    #[cfg(windows)]
    if std::env::var_os("RUSTREMOTE_DATA_DIR").is_none() {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("RustRemote").join("updates");
        }
    }
    crate::store::data_dir().join("updates")
}

fn random_hex() -> String {
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new folder that only this user can use. Fails if it is already there.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    #[allow(unused_mut)]
    let mut make = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
    make.create(dir)?;
    crate::winsec::make_private(dir);
    Ok(())
}

/// Writes `data` into a new folder under `root`. The name can't be guessed and
/// an existing folder is never used, so nobody can set one up first.
fn save(root: &Path, name: &str, data: &[u8]) -> Result<PathBuf> {
    std::fs::create_dir_all(root).context("couldn't make a folder for the download")?;
    crate::winsec::make_private(root);
    sweep(root, DAY);
    let dir = root.join(format!("{WORK_PREFIX}{}", random_hex()));
    private_dir(&dir).context("couldn't make a folder for the download")?;
    let path = dir.join(name);
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut f| {
        f.write_all(data)?;
        f.sync_all()
    });
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e).context("couldn't save the download");
    }
    Ok(path)
}

/// Removes the folders of earlier updates. Ones in use stay.
fn sweep(root: &Path, older_than: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for e in entries.flatten() {
        if !e.file_name().to_string_lossy().starts_with(WORK_PREFIX) {
            continue;
        }
        // `metadata` of a directory entry doesn't follow links.
        let old = e.metadata().is_ok_and(|m| m.is_dir() && m.modified().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age >= older_than));
        if old {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Opens the download and checks that it still has the signed hash. On Windows
/// nothing can change, rename or delete it while the returned handle is open.
fn lock_verified(path: &Path, want: &[u8; 32]) -> Result<File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 1); // FILE_SHARE_READ only
    let mut f = o.open(path).context("the download is gone: check for updates again")?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).context("couldn't read the download")?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    if h.finalize().as_slice() != want {
        bail!("the download was changed after it was checked, so it was not installed");
    }
    Ok(f)
}

// ---------------------------------------------------------------- downloading

/// What one request got back.
struct Reply {
    body: Vec<u8>,
    /// Where it redirects to; empty if it doesn't.
    next: String,
}

/// Follows redirects one at a time, so that every address is checked before
/// anything connects to it.
fn follow(url: &str, mut get: impl FnMut(&str) -> Result<Reply>) -> Result<Vec<u8>> {
    let mut url = url.to_string();
    for _ in 0..6 {
        if !allowed_url(&url) {
            bail!("refusing a download that isn't https from GitHub");
        }
        let r = get(&url)?;
        if r.next.is_empty() {
            return Ok(r.body);
        }
        url = r.next;
    }
    bail!("GitHub redirected too many times")
}

/// Printed by curl after the body, followed by the redirect address.
const MARK: &[u8] = b"\nRUSTREMOTE-NEXT ";

/// Splits curl's output into the body and the redirect address.
fn split_reply(mut out: Vec<u8>, max: u64) -> Result<Reply> {
    let at = out.windows(MARK.len()).rposition(|w| w == MARK).context("curl sent something unexpected")?;
    let next = String::from_utf8_lossy(&out[at + MARK.len()..]).trim().to_string();
    out.truncate(at);
    if out.len() as u64 > max {
        bail!("the download is larger than expected");
    }
    Ok(Reply { body: out, next })
}

fn curl_command(url: &str, api: bool, max: u64) -> Command {
    #[cfg(windows)]
    let exe = crate::winsec::system32().join("curl.exe");
    #[cfg(not(windows))]
    let exe = PathBuf::from("/usr/bin/curl");
    let mut c = Command::new(exe);
    // -q comes first: a .curlrc could otherwise turn off certificate checks.
    c.args(["-q", "-fsS", "--globoff", "--proto", "=https", "--tlsv1.2", "--connect-timeout", "30"])
        .args(["--max-time", if max > MAX_JSON { "900" } else { "60" }])
        .arg("--max-filesize")
        .arg(max.to_string())
        .args(["-w", "\\nRUSTREMOTE-NEXT %{redirect_url}"])
        .args(["-H", concat!("User-Agent: RustRemote/", env!("CARGO_PKG_VERSION"))]);
    if api {
        c.args(["-H", "Accept: application/vnd.github+json"]);
    }
    c.arg("--").arg(url);
    no_window(&mut c);
    c
}

fn curl(url: &str, api: bool, max: u64) -> Result<Vec<u8>> {
    follow(url, |url| {
        let mut child = curl_command(url, api, max)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("couldn't run curl")?;
        // Not all of it is read if the server sends more than it may: curl
        // doesn't always know the size in advance.
        let mut out = Vec::new();
        let read = child.stdout.take().context("no output")?.take(max + 8192).read_to_end(&mut out);
        if out.len() as u64 >= max + 8192 {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the download is larger than expected");
        }
        let done = child.wait_with_output()?;
        read?;
        if !done.status.success() {
            let why = String::from_utf8_lossy(&done.stderr);
            bail!("couldn't reach GitHub: {}", why.trim().trim_start_matches("curl: "));
        }
        split_reply(out, max)
    })
}

fn no_window(_c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        _c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

// ---------------------------------------------------------------- installing

/// Where the MSI puts the program. This never changes: older versions start it
/// from here after an update, and so do pins on the taskbar.
#[cfg(windows)]
fn installed_exe() -> PathBuf {
    let files = std::env::var_os("ProgramW6432").unwrap_or_else(|| "C:\\Program Files".into());
    PathBuf::from(files).join("RustRemote").join("rustremote.exe")
}

/// True for a Windows copy running from its own folder: an update installs
/// into Program Files, and that copy is the one started afterwards.
pub fn other_copy() -> bool {
    #[cfg(windows)]
    return std::env::current_exe().is_ok_and(|e| !same_path(&e, &installed_exe()));
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// cmd waits for the installer, run directly: `&&` doesn't see the exit code of
/// one run through `start /wait`.
///
/// What cmd runs: wait a moment for this program to close, install, then start
/// the installed program; if the installer didn't succeed (refused, failed, or
/// waiting for a restart) start this one again. The paths are passed as
/// variables, which cmd reads once, so `%`, `&` or `^` in them mean nothing.
#[cfg(windows)]
fn installer_line(start: &str) -> String {
    format!(
        "/d /v:off /s /c \"\"%RR_PING%\" -n 4 127.0.0.1 >nul & \"%RR_SETUP%\" /i \"%RR_MSI%\" /passive /norestart && {start} \"\" \"%RR_NEW%\" || {start} \"\" \"%RR_EXE%\"\""
    )
}

/// `new`: what to start after a successful install; `old`: otherwise.
#[cfg(windows)]
fn installer_command(line: String, setup: &Path, msi: &Path, new: &Path, old: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    let sys = crate::winsec::system32();
    let mut c = Command::new(sys.join("cmd.exe"));
    c.raw_arg(line)
        .env("RR_PING", sys.join("ping.exe"))
        .env("RR_SETUP", setup)
        .env("RR_MSI", msi)
        .env("RR_NEW", new)
        .env("RR_EXE", old)
        .current_dir(&sys);
    no_window(&mut c);
    c
}

/// Lets programs we start keep `f` open, so the download stays unchangeable
/// after this program has closed, while the installer reads it.
#[cfg(windows)]
fn hand_down(f: &File) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
    // SAFETY: the handle is open for as long as `f` is borrowed.
    if unsafe { SetHandleInformation(f.as_raw_handle() as _, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
        return Err(std::io::Error::last_os_error()).context("couldn't hold on to the download");
    }
    Ok(())
}

#[cfg(windows)]
fn install(msi: &Path, held: File) -> Result<()> {
    let exe = std::env::current_exe()?;
    hand_down(&held)?;
    let setup = crate::winsec::system32().join("msiexec.exe");
    installer_command(installer_line("start"), &setup, msi, &installed_exe(), &exe).spawn().context("couldn't start the installer")?;
    Ok(())
}

/// Swaps two folders in one step, where the system and the disk can.
#[cfg(target_os = "macos")]
fn atomic_swap(a: &Path, b: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (Ok(a), Ok(b)) = (c(a), c(b)) else { return false };
    // SAFETY: two strings ending in 0, alive for the call.
    unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) == 0 }
}
#[cfg(all(not(windows), not(target_os = "macos")))]
fn atomic_swap(_: &Path, _: &Path) -> bool {
    false
}

/// Puts the app at `new` where `bundle` is, and returns where the old one went.
/// With `swap` there is no moment without an app. Without it, two renames on the
/// same disk; if the second fails the old app goes back.
#[cfg(any(not(windows), test))]
fn swap_bundle(new: &Path, bundle: &Path, swap: impl Fn(&Path, &Path) -> bool) -> Result<PathBuf> {
    if swap(new, bundle) {
        return Ok(new.to_path_buf());
    }
    let old = bundle.with_file_name(format!(".RustRemote-old-{}.app", random_hex()));
    std::fs::rename(bundle, &old).context("couldn't move the old version aside")?;
    if let Err(e) = std::fs::rename(new, bundle) {
        std::fs::rename(&old, bundle).with_context(|| format!("couldn't put the old version back: it is in {}", old.display()))?;
        bail!("couldn't put the new version in place: {e}");
    }
    Ok(old)
}

/// The app keeps the folder it is in, whatever that is called: the Dock and
/// login items point to it. Copies from before the new name are still in
/// "RustRemote.app", which the Mac shows under the new name (release-mac.sh).
#[cfg(not(windows))]
fn install(zip: &Path, _held: File) -> Result<()> {
    let exe = std::env::current_exe()?;
    let bundle = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .context("this copy isn't inside an app folder, so it can't replace itself")?
        .to_path_buf();
    // Unpacked and checked next to the app: on the same disk, ready to swap.
    let stage = bundle.with_file_name(format!(".RustRemote-new-{}", random_hex()));
    private_dir(&stage).context("can't write next to the app, so it can't replace itself")?;
    let new_app = stage.join(format!("{NAME}.app"));
    let swapped = run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(zip).arg(&stage), "unpacking")
        .and_then(|()| if new_app.join("Contents/MacOS").is_dir() { Ok(()) } else { Err(anyhow::anyhow!("the download has no {NAME}.app")) })
        .and_then(|()| run(Command::new("/usr/bin/codesign").args(["--verify", "--strict"]).arg(&new_app), "checking the new app"))
        .and_then(|()| swap_bundle(&new_app, &bundle, atomic_swap));
    // The old app: in the stage folder after a swap, beside it after renames.
    if let Ok(old) = &swapped {
        let _ = std::fs::remove_dir_all(old);
    }
    let _ = std::fs::remove_dir_all(&stage);
    swapped?;
    // Start the new version once this one has quit (it would otherwise find
    // the data folder still in use), waiting at most a minute.
    Command::new("/bin/sh")
        .args(["-c", "i=0; while kill -0 \"$1\" 2>/dev/null && [ $i -lt 300 ]; do sleep 0.2; i=$((i+1)); done; exec /usr/bin/open -n \"$0\""])
        .arg(&bundle)
        .arg(std::process::id().to_string())
        .spawn()?;
    Ok(())
}

#[cfg(not(windows))]
fn run(c: &mut Command, what: &str) -> Result<()> {
    let out = c.output().with_context(|| format!("{what} failed"))?;
    if !out.status.success() {
        bail!("{what} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn versions_compare_by_number() {
        assert!(is_newer("v0.6.10", "0.6.9"));
        assert!(is_newer("0.7.0", "0.6.99"));
        assert!(is_newer("1.0", "0.9.9"));
        assert!(!is_newer("v0.6.5", "0.6.5"));
        assert!(!is_newer("0.6.4", "0.6.5"));
        assert!(!is_newer("garbage", "0.6.5"));
        assert!(!is_newer("0.6.5.1", "0.6.5"), "four parts aren't a version");
        assert_eq!(parse_version("v1.2.3-beta"), Some((1, 2, 3)));
    }

    fn release_json(tag: &str, names: &[&str]) -> Vec<u8> {
        release_json_at(&format!("https://github.com/{REPO}/releases/download/{tag}/"), tag, names)
    }

    fn release_json_at(base: &str, tag: &str, names: &[&str]) -> Vec<u8> {
        let assets: Vec<_> = names
            .iter()
            .map(|n| serde_json::json!({"name": n, "browser_download_url": format!("{base}{n}")}))
            .collect();
        serde_json::to_vec(&serde_json::json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": assets})).unwrap()
    }

    #[test]
    fn finds_the_right_files_in_a_release() {
        let (msi, zip) = (format!("{NAME}-0.7.0-x64.msi"), format!("{NAME}-0.7.0-mac-arm64.zip"));
        // The second pair is for versions up to 0.6.9, which know no other name.
        let all = [&msi, &zip, SUMS, SIG, "RustRemote-0.7.0-x64.msi", "RustRemote-0.7.0-mac-arm64.zip"];
        let get = |tag: &str, names: &[&str], suffix| release_from_json(&release_json(tag, names), suffix, "0.6.8");
        let r = get("v0.7.0", &all, "-x64.msi").unwrap().unwrap();
        assert_eq!(r.version, "0.7.0");
        assert_eq!(r.asset, msi);
        assert!(r.sig_url.ends_with(SIG));
        let r = get("v0.7.0", &all, "-mac-arm64.zip").unwrap().unwrap();
        assert_eq!(r.asset, zip);
        // Unsigned or missing files: refused.
        assert!(get("v0.7.0", &all[..3], "-x64.msi").is_err());
        assert!(get("v0.7.0", &[SUMS, SIG], "-x64.msi").is_err());
        // A path in a file name: refused.
        assert!(get("v0.7.0", &[&format!("{NAME}-../../x-x64.msi"), SUMS, SIG], "-x64.msi").is_err());
    }

    #[test]
    fn only_newer_versions_are_offered() {
        let all = [&format!("{NAME}-0.6.8-x64.msi"), SUMS, SIG];
        for tag in ["v0.6.8", "v0.6.7", "v0.1.0"] {
            assert_eq!(release_from_json(&release_json(tag, &all), "-x64.msi", "0.6.8").unwrap(), None, "{tag}");
        }
        // The installed version has no download for this computer: no error.
        assert_eq!(release_from_json(&release_json("v0.6.8", &[]), "-mac-arm64.zip", "0.6.8").unwrap(), None);
    }

    /// A real old installer and its real signed list, reposted under a newer
    /// tag by someone without the signing key, must not be installed.
    #[test]
    fn an_old_signed_file_under_a_newer_tag_is_refused() {
        let k = SigningKey::from_bytes(&[7u8; 32]);
        let key = k.verifying_key().to_bytes();
        for suffix in ["-x64.msi", "-mac-arm64.zip"] {
            let old = format!("{NAME}-0.6.7{suffix}");
            let sums = format!("{}  {old}\n", "ab".repeat(32));
            let sig = k.sign(sums.as_bytes()).to_bytes();
            let names = [old.as_str(), SUMS, SIG];
            // The release as it really was is accepted.
            let r = release_from_json(&release_json("v0.6.7", &names), suffix, "0.6.6").unwrap().unwrap();
            assert_eq!((r.version.as_str(), r.asset.as_str()), ("0.6.7", old.as_str()));
            assert!(signed_hash(sums.as_bytes(), &sig, &key, &r.asset).is_ok());
            // Under a newer tag it isn't offered at all, listed first or second.
            let renamed = format!("{NAME}-0.7.0{suffix}");
            assert!(release_from_json(&release_json("v0.7.0", &names), suffix, "0.6.8").is_err(), "{suffix}");
            let both = [old.as_str(), renamed.as_str(), SUMS, SIG];
            let r = release_from_json(&release_json("v0.7.0", &both), suffix, "0.6.8").unwrap().unwrap();
            assert_eq!(r.asset, renamed);
            // Renamed in the release to fit the tag: the signed list doesn't have it.
            assert!(signed_hash(sums.as_bytes(), &sig, &key, &r.asset).is_err(), "{suffix}");
        }
    }

    #[test]
    fn each_processor_gets_its_own_download() {
        assert_eq!(suffix_for(true, "x86_64"), "-x64.msi");
        assert_eq!(suffix_for(false, "aarch64"), "-mac-arm64.zip");
        assert_eq!(suffix_for(false, "x86_64"), "-mac-x86_64.zip");
    }

    #[test]
    fn only_github_addresses_are_used() {
        for ok in ["https://api.github.com/repos/a/b", "https://github.com/a?x=1&y=%20", "https://objects.githubusercontent.com/x", "https://release-assets.githubusercontent.com/x"] {
            assert!(allowed_url(ok), "{ok}");
        }
        for bad in [
            "http://github.com/a",
            "file:///etc/passwd",
            "https://github.com.evil.example/a",
            "https://evil.example/https://github.com/",
            "https://github.com@evil.example/a",
            "https://evil.example\\@github.com/a",
            "https://github.com:444/a",
            "https://github.com/a b",
            "https://github.com/a\nb",
            "-o",
        ] {
            assert!(!allowed_url(bad), "{bad}");
        }
        assert!(!release_url("https://github.com/someone/else/releases/download/v9/x"));
        for base in ["https://evil.example/", "https://github.com/someone/else/releases/download/v9.0.0/"] {
            let names = [&format!("{NAME}-9.0.0-x64.msi"), SUMS, SIG];
            assert!(release_from_json(&release_json_at(base, "v9.0.0", &names), "-x64.msi", "0.6.8").is_err(), "{base}");
        }
        assert!(release_from_json(&vec![b' '; MAX_JSON as usize + 1], "-x64.msi", "0.6.8").is_err());
    }

    #[test]
    fn redirects_are_checked_before_they_are_followed() {
        let reply = |next: &str| Ok(Reply { body: b"data".to_vec(), next: next.into() });
        let mut asked = Vec::new();
        let got = follow("https://github.com/a", |u| {
            asked.push(u.to_string());
            reply(if asked.len() == 1 { "https://objects.githubusercontent.com/b" } else { "" })
        });
        assert_eq!(got.unwrap(), b"data");
        assert_eq!(asked.len(), 2);
        for bad in ["http://github.com/a", "https://evil.example/a"] {
            let mut n = 0;
            assert!(follow("https://github.com/a", |_| {
                n += 1;
                reply(bad)
            })
            .is_err());
            assert_eq!(n, 1, "{bad} was not contacted");
        }
        assert!(follow("https://github.com/a", |_| reply("https://github.com/a")).is_err(), "a loop ends");
    }

    #[test]
    fn curl_output_is_split_and_limited() {
        let out = [b"body\nRUSTREMOTE-NEXT x".as_slice(), MARK, b"https://github.com/n"].concat();
        let r = split_reply(out, 100).unwrap();
        assert_eq!((r.body.as_slice(), r.next.as_str()), (b"body\nRUSTREMOTE-NEXT x".as_slice(), "https://github.com/n"));
        assert!(split_reply([b"12345".as_slice(), MARK].concat(), 4).is_err());
        assert!(split_reply(b"no marker".to_vec(), 100).is_err());
    }

    /// The system's curl takes these options. Nothing listens on port 1.
    #[test]
    fn curl_ignores_the_users_settings() {
        let mut c = curl_command("https://127.0.0.1:1/x", false, 10);
        let args: Vec<_> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[0], "-q");
        assert_eq!(args[args.len() - 2..], ["--", "https://127.0.0.1:1/x"]);
        assert!(!args.iter().any(|a| a == "-L" || a == "-k"));
        #[cfg(windows)]
        assert_eq!(Path::new(c.get_program()), crate::winsec::system32().join("curl.exe"));
        let out = c.env_remove("https_proxy").env_remove("HTTPS_PROXY").env_remove("ALL_PROXY").output().unwrap();
        // 7: couldn't connect (2 would be an option it doesn't know).
        assert_eq!(out.status.code(), Some(7), "{}", String::from_utf8_lossy(&out.stderr));
    }

    fn scratch() -> PathBuf {
        let d = std::env::temp_dir().join(format!("rr-up-{}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        d
    }

    #[test]
    fn each_download_gets_a_new_folder() {
        let base = scratch();
        let root = base.join("updates");
        let a = save(&root, "x.msi", b"one").unwrap();
        let b = save(&root, "x.msi", b"two").unwrap();
        assert_ne!(a.parent(), b.parent());
        assert_eq!(std::fs::read(&a).unwrap(), b"one");
        assert!(private_dir(a.parent().unwrap()).is_err(), "an existing folder is never taken");
        std::fs::create_dir(root.join("other")).unwrap();
        sweep(&root, DAY);
        assert!(a.exists(), "recent ones stay");
        sweep(&root, std::time::Duration::ZERO);
        assert!(!a.exists() && !b.exists() && root.join("other").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    fn ready(path: &Path, content: &[u8]) -> Updater {
        let u = Updater::default();
        u.0.lock().unwrap().file = Some(Download { path: path.into(), hash: Sha256::digest(content).into(), version: "9.9.9".into() });
        u
    }

    #[test]
    fn a_policy_turns_update_checks_off() {
        let p = rustremote::policy::Policies::from(|n| (n == "DisableUpdateCheck").then_some(1));
        let u = Updater::default();
        u.check_under(&egui::Context::default(), &p);
        assert_eq!(u.state(), State::Idle);
        assert!(p.any());
    }

    #[test]
    fn a_changed_download_is_not_installed() {
        let base = scratch();
        let p = save(&base.join("updates"), "x.msi", b"checked").unwrap();
        let u = ready(&p, b"checked");
        u.install_with(&base, &base, |_, _held| {
            #[cfg(windows)]
            {
                assert!(std::fs::write(&p, b"swapped").is_err());
                assert!(std::fs::remove_file(&p).is_err());
                assert!(std::fs::rename(p.parent().unwrap(), base.join("moved")).is_err());
                assert_eq!(std::fs::read(&p).unwrap(), b"checked", "the installer can read it");
            }
            Ok(())
        })
        .unwrap();
        std::fs::write(&p, b"checkee").unwrap(); // one byte
        assert!(u.install_with(&base, &base, |_, _| panic!("must not start")).is_err());
        let (log, intact) = crate::audit::read(&base);
        let events: Vec<_> = log.iter().map(|e| e.event.as_str()).collect();
        assert_eq!(events, ["update.installing", "update.refused"]);
        assert!(intact);
        let name = base.to_string_lossy().into_owned();
        assert!(log.iter().all(|e| !e.detail.contains(&name) && !e.detail.contains('\\')), "no paths in the log");
        std::fs::remove_dir_all(&base).unwrap();
        assert!(u.install_with(&base, &base, |_, _| panic!("must not start")).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_refused_download_is_logged() {
        let base = scratch();
        let k = SigningKey::from_bytes(&[7u8; 32]);
        let key = k.verifying_key().to_bytes();
        let r = Release { version: "9.9.9".into(), asset: "a.msi".into(), asset_url: String::new(), sums_url: String::new(), sig_url: String::new() };
        let hex: String = Sha256::digest(b"good").iter().map(|b| format!("{b:02x}")).collect();
        let sums = format!("{hex}  a.msi\n");
        let sig = k.sign(sums.as_bytes()).to_bytes();
        assert!(verify(&base, &r, sums.as_bytes(), &sig, b"good", &key).is_ok());
        assert!(crate::audit::read(&base).0.is_empty());
        assert!(verify(&base, &r, sums.as_bytes(), &sig, b"bad", &key).is_err(), "wrong hash");
        assert!(verify(&base, &r, sums.as_bytes(), &[0; 64], b"good", &key).is_err(), "wrong signature");
        let log = crate::audit::read(&base).0;
        assert_eq!(log.len(), 2);
        assert!(log.iter().all(|e| e.event == "update.refused" && e.detail.starts_with("version=9.9.9 reason=")));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_update_that_did_not_happen_is_noticed_once() {
        let base = scratch();
        let p = save(&base.join("updates"), "x.msi", b"checked").unwrap();
        ready(&p, b"checked").install_with(&base, &base, |_, _| Ok(())).unwrap();
        assert_eq!(not_installed_in(&base, "0.6.8").as_deref(), Some("9.9.9"));
        assert_eq!(not_installed_in(&base, "0.6.8"), None);
        ready(&p, b"checked").install_with(&base, &base, |_, _| Ok(())).unwrap();
        assert_eq!(not_installed_in(&base, "9.9.9"), None, "it did happen");
        // The installer didn't even start: the error is shown right away.
        assert!(ready(&p, b"checked").install_with(&base, &base, |_, _| bail!("no")).is_err());
        assert_eq!(not_installed_in(&base, "0.6.8"), None);
        std::fs::remove_dir_all(&base).unwrap();
    }

    /// The installer keeps the file unchangeable after this program closes it.
    #[cfg(windows)]
    #[test]
    fn a_started_program_keeps_the_download_locked() {
        let base = scratch();
        let p = save(&base.join("updates"), "x.msi", b"checked").unwrap();
        let held = lock_verified(&p, &Sha256::digest(b"checked").into()).unwrap();
        hand_down(&held).unwrap();
        // Waits until its input is closed.
        let mut child = crate::launch::unseen(crate::winsec::system32().join("sort.exe")).stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        drop(held);
        assert!(std::fs::write(&p, b"swapped").is_err());
        drop(child.stdin.take());
        child.wait().unwrap();
        // Not checked: a program another test starts at this moment holds it too.
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Stand-ins for the app: `whoami` prints "domain\user", `hostname` doesn't
    /// have a backslash. `input` is what a `cmd` standing in for the installer
    /// reads. /b: no new console windows during the test.
    #[cfg(windows)]
    fn run_installer(setup: &Path, msi: &Path, new: &Path, old: &Path, input: &str) -> (String, String) {
        let mut child = installer_command(installer_line("start /b"), setup, msi, new, old)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        (String::from_utf8_lossy(&out.stdout).to_string(), String::from_utf8_lossy(&out.stderr).to_string())
    }

    /// The real command line, with a program that exits like msiexec would.
    #[cfg(windows)]
    #[test]
    fn the_app_comes_back_whatever_the_installer_says() {
        let base = scratch();
        let sys = crate::winsec::system32();
        let (new, old) = (base.join("new.exe"), base.join("old.exe"));
        std::fs::copy(sys.join("whoami.exe"), &new).unwrap();
        std::fs::copy(sys.join("hostname.exe"), &old).unwrap();
        let who = |p: &Path| String::from_utf8_lossy(&crate::launch::unseen(p).output().unwrap().stdout).trim().to_string();
        let (installed, previous) = (who(&new), who(&old));
        for code in [0, 1602, 1603, 3010] {
            let (out, err) = run_installer(&sys.join("cmd.exe"), &base.join("x.msi"), &new, &old, &format!("@exit {code}\r\n"));
            let (want, not) = if code == 0 { (&installed, &previous) } else { (&previous, &installed) };
            assert!(out.lines().any(|l| l.trim() == want) && !out.lines().any(|l| l.trim() == not), "{code}: {out} {err}");
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Folders with cmd's special characters in their names.
    #[cfg(windows)]
    #[test]
    fn the_installer_line_takes_any_path() {
        let base = scratch();
        let dir = base.join("a & b ^ %TEMP% 100% !x! (y)");
        std::fs::create_dir(&dir).unwrap();
        let sys = crate::winsec::system32();
        let (setup, exe) = (dir.join("set & up.exe"), dir.join("ap %OS% p.exe"));
        std::fs::copy(sys.join("cmd.exe"), &setup).unwrap();
        std::fs::copy(sys.join("whoami.exe"), &exe).unwrap();
        let me = String::from_utf8_lossy(&crate::launch::unseen(&exe).output().unwrap().stdout).trim().to_string();
        let (out, err) = run_installer(&setup, &dir.join("x.msi"), &exe, &dir.join("none.exe"), "@echo installer_ran\r\n@exit 0\r\n");
        assert!(out.contains("installer_ran"), "the installer ran: {out} {err}");
        assert!(out.lines().any(|l| l.trim() == me), "the app started: {out} {err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn there_is_always_an_app_after_a_swap() {
        let base = scratch();
        let (app, new) = (base.join("RustRemote.app"), base.join("new.app"));
        std::fs::create_dir(&app).unwrap();
        std::fs::write(app.join("v"), "1").unwrap();
        let version = |p: &Path| std::fs::read_to_string(p.join("v")).unwrap();
        let no_swap = |_: &Path, _: &Path| false;
        // Nothing to move in: the old app is back where it was.
        assert!(swap_bundle(&new, &app, no_swap).is_err());
        assert_eq!(version(&app), "1");
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1);
        std::fs::create_dir(&new).unwrap();
        std::fs::write(new.join("v"), "2").unwrap();
        let old = swap_bundle(&new, &app, no_swap).unwrap();
        assert_eq!((version(&app), version(&old)), ("2".into(), "1".into()));
        // Swapped in one step: the old one is where the new one was.
        assert_eq!(swap_bundle(&new, &app, |_, _| true).unwrap(), new);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn only_a_correctly_signed_hash_is_accepted() {
        let k = SigningKey::from_bytes(&[7u8; 32]);
        let key = k.verifying_key().to_bytes();
        let h = "ab".repeat(32);
        let sums = format!("{h}  RustRemote-0.7.0-x64.msi\n{}  RustRemote-0.7.0-mac-arm64.zip\n", "cd".repeat(32));
        let sig = k.sign(sums.as_bytes()).to_bytes();
        assert_eq!(signed_hash(sums.as_bytes(), &sig, &key, "RustRemote-0.7.0-x64.msi").unwrap(), [0xab; 32]);
        assert_eq!(signed_hash(sums.as_bytes(), &sig, &key, "RustRemote-0.7.0-mac-arm64.zip").unwrap(), [0xcd; 32]);
        assert!(signed_hash(sums.as_bytes(), &sig, &key, "other.msi").is_err());
        // Changed list, wrong key, damaged signature: all refused.
        let changed = sums.replace("ab", "ac");
        assert!(signed_hash(changed.as_bytes(), &sig, &key, "RustRemote-0.7.0-x64.msi").is_err());
        assert!(signed_hash(sums.as_bytes(), &sig, &RELEASE_KEY, "RustRemote-0.7.0-x64.msi").is_err());
        assert!(signed_hash(sums.as_bytes(), &sig[..63], &key, "RustRemote-0.7.0-x64.msi").is_err());
    }

    #[test]
    fn the_built_in_key_is_a_valid_key() {
        assert!(ed25519_dalek::VerifyingKey::from_bytes(&RELEASE_KEY).is_ok());
    }

    /// A list signed the way GitHub signs releases (deploy/sign-sums.sh,
    /// openssl, the real release key) is accepted with the built-in key.
    #[test]
    fn a_list_signed_by_the_release_script_is_accepted() {
        let sums = b"86addef47ef3d897d2eb81e0dcc2f91634bf88b0746abfddbb34fb868fcd6f78  RustRemote-9.9.9-x64.msi\n";
        let sig = parse_hex32("c78d905f47c1259883f601f4da58096d09724c30485563bc582ddc347351bdd6")
            .into_iter()
            .chain(parse_hex32("327aec18ce1b19b37d716a5523bdd7359c3f5799914c943b0f862a22999cba0b"))
            .flatten()
            .collect::<Vec<u8>>();
        let want = Sha256::digest(b"test vector");
        assert_eq!(signed_hash(sums, &sig, &RELEASE_KEY, "RustRemote-9.9.9-x64.msi").unwrap(), want.as_slice());
        let mut bad = sums.to_vec();
        bad[0] = b'9';
        assert!(signed_hash(&bad, &sig, &RELEASE_KEY, "RustRemote-9.9.9-x64.msi").is_err());
    }

    /// The release posted on GitHub passes the checks the app makes before
    /// installing it (signature and hash). Downloads it, so needs the internet.
    #[test]
    #[ignore = "needs internet"]
    fn the_posted_release_verifies() {
        let body = curl(&format!("https://api.github.com/repos/{REPO}/releases/latest"), true, MAX_JSON).unwrap();
        for suffix in ["-x64.msi", "-mac-arm64.zip"] {
            match release_from_json(&body, suffix, "0.0.0") {
                Ok(Some(r)) => {
                    let path = fetch_verified(&r).unwrap().path;
                    eprintln!("{} {} verified", r.version, r.asset);
                    let _ = std::fs::remove_dir_all(path.parent().unwrap());
                }
                Ok(None) => panic!("the latest release is a draft or prerelease"),
                Err(e) if suffix == "-mac-arm64.zip" => eprintln!("no Mac download yet: {e:#}"),
                Err(e) => panic!("{e:#}"),
            }
        }
    }
}
