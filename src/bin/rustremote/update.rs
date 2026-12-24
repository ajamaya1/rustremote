//! "Check for updates": new versions come from the project's GitHub releases.
//!
//! A release is installed only if its SHA256SUMS.txt carries a valid
//! signature from the release key built into this program, and the download
//! matches the hash listed there. So a changed file, a fake release or a
//! hijacked download is refused, even though the download itself is public.
//!
//! Nothing in the user's data folder (vault, sessions, settings) is touched:
//! only the program itself is replaced.

use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use eframe::egui;
use std::sync::{Arc, Mutex};

pub const REPO: &str = "ajamaya1/rustremote";

/// Ed25519 public key whose private half signs releases (a GitHub secret).
const RELEASE_KEY: [u8; 32] = [
    0x90, 0x28, 0xa2, 0xd0, 0x5e, 0x32, 0x15, 0x77, 0x11, 0xa5, 0x45, 0xe8, 0x7b, 0xf3, 0xef, 0xdf, 0x0e, 0xe0, 0x93, 0x4f, 0xf6, 0x42, 0x50,
    0xf7, 0xf4, 0x2c, 0x0e, 0xac, 0x79, 0x2c, 0x9c, 0xcd,
];

pub const SUMS: &str = "SHA256SUMS.txt";
pub const SIG: &str = "SHA256SUMS.txt.sig";

/// The file this computer installs from a release.
pub fn asset_suffix() -> &'static str {
    if cfg!(windows) {
        "-x64.msi"
    } else {
        "-mac-arm64.zip"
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
    file: Option<PathBuf>,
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
        if matches!(self.state(), State::Checking | State::Downloading(_)) {
            return;
        }
        self.set(State::Checking, ctx);
        let (me, ctx) = (self.clone(), ctx.clone());
        std::thread::spawn(move || {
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
                Ok(path) => {
                    me.0.lock().unwrap().file = Some(path);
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
        let file = self.0.lock().unwrap().file.clone().context("nothing downloaded")?;
        crate::audit::log("update.installing", &file.display().to_string());
        install(&file)
    }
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
    let body = curl(&format!("https://api.github.com/repos/{REPO}/releases/latest"), true)?;
    let r = release_from_json(&body, asset_suffix())?;
    Ok(r.filter(|r| is_newer(&r.version, env!("CARGO_PKG_VERSION"))))
}

pub fn release_from_json(body: &[u8], suffix: &str) -> Result<Option<Release>> {
    let j: serde_json::Value = serde_json::from_slice(body).context("GitHub sent something unexpected")?;
    if j["draft"].as_bool() == Some(true) || j["prerelease"].as_bool() == Some(true) {
        return Ok(None);
    }
    let tag = j["tag_name"].as_str().context("the release has no version")?;
    let version = tag.trim_start_matches('v').to_string();
    if parse_version(&version).is_none() {
        bail!("the release version \"{tag}\" isn't a version number");
    }
    let assets = j["assets"].as_array().context("the release has no files")?;
    let find = |pred: &dyn Fn(&str) -> bool| {
        assets.iter().find_map(|a| {
            let name = a["name"].as_str()?;
            let url = a["browser_download_url"].as_str()?;
            (pred(name) && safe_name(name) && url.starts_with("https://")).then(|| (name.to_string(), url.to_string()))
        })
    };
    let Some((asset, asset_url)) = find(&|n| n.starts_with("RustRemote-") && n.ends_with(suffix)) else {
        bail!("version {version} has no download for this computer yet");
    };
    let (_, sums_url) = find(&|n| n == SUMS).context("the release has no SHA256SUMS.txt")?;
    let (_, sig_url) = find(&|n| n == SIG).context("the release isn't signed")?;
    Ok(Some(Release { version, asset, asset_url, sums_url, sig_url }))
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
        .context("the release signature is not valid: this download didn't come from RustRemote's release key, so it was not installed")?;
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

fn fetch_verified(r: &Release) -> Result<PathBuf> {
    let sums = curl(&r.sums_url, false)?;
    let sig = curl(&r.sig_url, false)?;
    let want = signed_hash(&sums, &sig, &RELEASE_KEY, &r.asset)?;
    let dir = std::env::temp_dir().join(format!("RustRemote-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&r.asset);
    let data = curl(&r.asset_url, false)?;
    if Sha256::digest(&data).as_slice() != want {
        bail!("the download doesn't match the signed hash, so it was not installed");
    }
    std::fs::write(&path, &data)?;
    Ok(path)
}

// ---------------------------------------------------------------- downloading

fn curl(url: &str, api: bool) -> Result<Vec<u8>> {
    if !url.starts_with("https://") {
        bail!("refusing a download that isn't https");
    }
    #[cfg(windows)]
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32\\curl.exe");
    #[cfg(not(windows))]
    let exe = PathBuf::from("/usr/bin/curl");
    let mut c = Command::new(exe);
    c.args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--tlsv1.2", "--max-time", "900", "--max-filesize", "200000000"])
        .args(["-H", concat!("User-Agent: RustRemote/", env!("CARGO_PKG_VERSION"))]);
    if api {
        c.args(["-H", "Accept: application/vnd.github+json"]);
    }
    c.arg("--").arg(url);
    no_window(&mut c);
    let out = c.output().context("couldn't run curl")?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        bail!("couldn't reach GitHub: {}", why.trim().trim_start_matches("curl: "));
    }
    Ok(out.stdout)
}

fn no_window(_c: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        _c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
}

// ---------------------------------------------------------------- installing

#[cfg(windows)]
fn install(msi: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe()?;
    let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("System32");
    // Wait for the installer (Windows asks for permission first), then start the new version.
    let line = format!(
        "/d /c start \"\" /wait \"{}\" /i \"{}\" /passive /norestart && start \"\" \"{}\"",
        sys.join("msiexec.exe").display(),
        msi.display(),
        exe.display()
    );
    if line.matches('"').count() != 8 {
        bail!("unexpected characters in a file path");
    }
    let mut c = Command::new(sys.join("cmd.exe"));
    c.raw_arg(line);
    no_window(&mut c);
    c.spawn().context("couldn't start the installer")?;
    Ok(())
}

#[cfg(not(windows))]
fn install(zip: &Path) -> Result<()> {
    let exe = std::env::current_exe()?;
    let bundle = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .context("this copy isn't inside RustRemote.app, so it can't replace itself")?
        .to_path_buf();
    let work = zip.with_extension("unpacked");
    let _ = std::fs::remove_dir_all(&work);
    run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(zip).arg(&work), "unpacking")?;
    let new_app = work.join("RustRemote.app");
    if !new_app.join("Contents/MacOS").is_dir() {
        bail!("the download has no RustRemote.app");
    }
    run(Command::new("/usr/bin/codesign").args(["--verify", "--strict"]).arg(&new_app), "checking the new app")?;
    let old = zip.with_extension("old.app");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&bundle, &old).context("couldn't move the old version aside")?;
    if let Err(e) = std::fs::rename(&new_app, &bundle)
        .or_else(|_| run(Command::new("/usr/bin/ditto").arg(&new_app).arg(&bundle), "copying").map_err(std::io::Error::other))
    {
        let _ = std::fs::remove_dir_all(&bundle);
        let _ = std::fs::rename(&old, &bundle);
        bail!("couldn't put the new version in place: {e}");
    }
    let _ = std::fs::remove_dir_all(&old);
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
        let assets: Vec<_> = names
            .iter()
            .map(|n| serde_json::json!({"name": n, "browser_download_url": format!("https://github.com/x/releases/download/{tag}/{n}")}))
            .collect();
        serde_json::to_vec(&serde_json::json!({"tag_name": tag, "draft": false, "prerelease": false, "assets": assets})).unwrap()
    }

    #[test]
    fn finds_the_right_files_in_a_release() {
        let all = ["RustRemote-0.7.0-x64.msi", "RustRemote-0.7.0-mac-arm64.zip", SUMS, SIG];
        let r = release_from_json(&release_json("v0.7.0", &all), "-x64.msi").unwrap().unwrap();
        assert_eq!(r.version, "0.7.0");
        assert_eq!(r.asset, "RustRemote-0.7.0-x64.msi");
        assert!(r.sig_url.ends_with(SIG));
        let r = release_from_json(&release_json("v0.7.0", &all), "-mac-arm64.zip").unwrap().unwrap();
        assert_eq!(r.asset, "RustRemote-0.7.0-mac-arm64.zip");
        // Unsigned or missing files: refused.
        assert!(release_from_json(&release_json("v0.7.0", &all[..3]), "-x64.msi").is_err());
        assert!(release_from_json(&release_json("v0.7.0", &[SUMS, SIG]), "-x64.msi").is_err());
        // A path in a file name: refused.
        assert!(release_from_json(&release_json("v0.7.0", &["RustRemote-../../x-x64.msi", SUMS, SIG]), "-x64.msi").is_err());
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
        let body = curl(&format!("https://api.github.com/repos/{REPO}/releases/latest"), true).unwrap();
        for suffix in ["-x64.msi", "-mac-arm64.zip"] {
            match release_from_json(&body, suffix) {
                Ok(Some(r)) => {
                    let path = fetch_verified(&r).unwrap();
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
