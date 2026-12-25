//! Saved sessions, shared credentials and settings. Persisted inside the
//! encrypted vault (vault.rs); passwords are accessed via secrets.rs.

use std::path::PathBuf;

use anyhow::{anyhow, Result};
use rand::RngCore;
use rustremote::tuning::Quality;
use serde::{Deserialize, Serialize};

/// Fields that a newer version of the app added, and this one doesn't know.
/// They are kept and written back, or using an older version once (or on one
/// of several synced devices) would delete them.
///
/// For whoever adds a field: older versions carry it to all synced devices
/// without knowing what it does. If it belongs to one device or could start a
/// program, begin its name with `local_`: every version leaves those behind.
pub type Extra = serde_json::Map<String, serde_json::Value>;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Protocol {
    Vnc,
    Rdp,
    Ssh,
    /// A Windows 365 Cloud PC, through Microsoft's web client.
    CloudPc,
}

impl Protocol {
    pub fn default_port(self) -> u16 {
        match self {
            Protocol::Vnc => 5900,
            Protocol::Rdp => 3389,
            Protocol::Ssh => 22,
            Protocol::CloudPc => 443,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Protocol::Vnc => "VNC",
            Protocol::Rdp => "RDP",
            Protocol::Ssh => "SSH",
            Protocol::CloudPc => "365",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VncOptions {
    pub no_swap: bool,
    pub view_only: bool,
    /// Keep the PC's and the Mac's clipboard in step.
    pub clipboard: bool,
    /// VNC is not encrypted: refuse public internet addresses unless set.
    pub allow_public: bool,
    /// Older Macs and other servers: a Mac account login that can't check that
    /// it really is the user's Mac.
    pub allow_old_login: bool,
    pub quality: Quality,
    /// Try live video first (Macs with Apple silicon).
    pub live: bool,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

impl Default for VncOptions {
    fn default() -> Self {
        Self { no_swap: false, view_only: false, clipboard: true, allow_public: false, allow_old_login: false, quality: Quality::Auto, live: true, other: Extra::new() }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SshOptions {
    /// Private key file (-i). Blank = ssh-agent / default keys / password.
    pub identity_file: String,
    /// Jump host(s) (-J), e.g. user@bastion:22.
    pub jump_host: String,
    /// Port forwards, one per line: "L 8080:localhost:80", "R 9000:localhost:9000", "D 1080".
    pub forwards: String,
    /// Compress traffic (-C). Helps on slow links.
    pub compression: bool,
    /// Keep the connection alive and notice dead links quickly.
    pub keepalive: bool,
    /// Reconnect automatically when the link drops.
    pub auto_reconnect: bool,
    /// Attach (or create) this tmux session on the server, so your shell
    /// survives disconnects. Blank = plain login shell.
    pub tmux_session: String,
    pub forward_agent: bool,
    /// Also allow old SHA-1 based algorithms (old routers, switches).
    pub legacy_algorithms: bool,
    /// Command to run instead of a login shell.
    pub remote_command: String,
    pub extra_args: String,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

impl Default for SshOptions {
    fn default() -> Self {
        Self {
            identity_file: String::new(),
            jump_host: String::new(),
            forwards: String::new(),
            compression: false,
            keepalive: true,
            auto_reconnect: true,
            tmux_session: String::new(),
            forward_agent: false,
            legacy_algorithms: false,
            remote_command: String::new(),
            extra_args: String::new(),
            other: Extra::new(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudOptions {
    /// Keep Microsoft's sign-in on this PC (off = private, sign in each time).
    pub stay_signed_in: bool,
    /// Sign in with the work account this PC is signed in with.
    pub windows_account: bool,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

/// FreeRDP network profile.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum RdpNetwork {
    /// Let FreeRDP decide.
    #[default]
    Auto,
    Lan,
    Broadband,
    /// Cellular / hotspot / high latency: visual effects off, max compression.
    Cellular,
    /// Very poor links: also 16-bit colour.
    VerySlow,
}

impl RdpOptions {
    /// Remote Desktop's "authentication level": 0 = connect without warning,
    /// 1 = refuse unverified servers, 2 = warn and let the user decide.
    pub fn auth_level(&self) -> i32 {
        match (self.strict_cert, self.ignore_cert) {
            (true, _) => 1,
            (_, true) => 0,
            _ => 2,
        }
    }
}

impl RdpNetwork {
    pub const ALL: [RdpNetwork; 5] = [RdpNetwork::Auto, RdpNetwork::Lan, RdpNetwork::Broadband, RdpNetwork::Cellular, RdpNetwork::VerySlow];
    pub fn label(self) -> &'static str {
        match self {
            RdpNetwork::Auto => "Auto",
            RdpNetwork::Lan => "LAN (best quality)",
            RdpNetwork::Broadband => "Broadband / VPN",
            RdpNetwork::Cellular => "Cellular / high latency",
            RdpNetwork::VerySlow => "Very slow (16-bit colour)",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RdpOptions {
    pub fullscreen: bool,
    pub width: u32,
    pub height: u32,
    pub dynamic_resolution: bool,
    pub multimon: bool,
    pub clipboard: bool,
    pub sound: bool,
    pub admin: bool,
    pub ignore_cert: bool,
    /// Refuse the connection unless the certificate checks out.
    pub strict_cert: bool,
    /// Mac only: also connect without Network Level Authentication, where the
    /// PC gets the password before anyone has proved who they are.
    pub allow_no_nla: bool,
    pub gateway: String,
    pub extra_args: String,
    pub network: RdpNetwork,
    pub auto_reconnect: bool,
    /// FreeRDP only: H.264 graphics (much less bandwidth; needs a FreeRDP
    /// build with H.264 support).
    pub h264: bool,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

impl Default for RdpOptions {
    fn default() -> Self {
        Self {
            fullscreen: false,
            width: 0,
            height: 0,
            dynamic_resolution: true,
            multimon: false,
            clipboard: true,
            sound: true,
            admin: false,
            ignore_cert: false,
            strict_cert: false,
            allow_no_nla: false,
            gateway: String::new(),
            extra_args: String::new(),
            network: RdpNetwork::Auto,
            auto_reconnect: true,
            h264: false,
            other: Extra::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub id: String,
    pub name: String,
    pub group: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    /// Use a shared credential instead of the fields below.
    pub credential_id: Option<String>,
    /// Use the login of the folder it is in. Without one there, as if this
    /// were off.
    pub folder_login: bool,
    pub username: String,
    pub domain: String,
    pub notes: String,
    /// Also listed at the top.
    pub favorite: bool,
    pub vnc: VncOptions,
    pub rdp: RdpOptions,
    pub ssh: SshOptions,
    pub cloud: CloudOptions,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            id: new_id(),
            name: "New session".into(),
            group: String::new(),
            protocol: Protocol::Rdp,
            host: String::new(),
            port: Protocol::Rdp.default_port(),
            credential_id: None,
            folder_login: false,
            username: String::new(),
            domain: String::new(),
            notes: String::new(),
            favorite: false,
            vnc: VncOptions::default(),
            rdp: RdpOptions::default(),
            ssh: SshOptions::default(),
            cloud: CloudOptions::default(),
            other: Extra::new(),
        }
    }
}

/// A reusable username/password (like a Royal TSX "Credential" object).
#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Credential {
    pub id: String,
    pub name: String,
    pub username: String,
    pub domain: String,
    /// The login in a password manager that has the password. Then none is
    /// kept here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<crate::pw::Link>,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

impl Default for Credential {
    fn default() -> Self {
        Self { id: new_id(), name: "New login".into(), username: String::new(), domain: String::new(), link: None, other: Extra::new() }
    }
}

/// What is known about a folder beside the sessions in it (`Session::group`).
/// A folder that is only the name on its sessions has no record.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    /// Empty: the sessions without a folder.
    pub name: String,
    /// The shared credential for the sessions that use the folder's login.
    pub credential_id: Option<String>,
    /// Folded up in the list.
    pub closed: bool,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

/// Which program handles RDP sessions.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum RdpEngine {
    /// mstsc.exe, built into Windows.
    #[default]
    Windows,
    FreeRdp,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub rdp_engine: RdpEngine,
    /// Path to wfreerdp.exe / sdl3-freerdp.exe. Empty = auto-detect.
    pub freerdp_path: String,
    /// Pass RDP arguments (including the password) through stdin with
    /// /args-from:stdin (FreeRDP 3) so they never appear on the command line.
    pub rdp_args_via_stdin: bool,
    /// Open sessions as tabs inside the main window (false = separate windows).
    pub open_in_tabs: bool,
    /// Leave the app's windows out of screenshots and shared screens (Windows).
    pub hide_from_capture: bool,
    /// A double-click on the session that is on screen ends it.
    pub double_click_ends: bool,
    /// Which password managers are used, and where they are on this computer.
    pub managers: crate::pw::Config,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

impl Default for Settings {
    fn default() -> Self {
        Self { rdp_engine: RdpEngine::Windows, freerdp_path: String::new(), rdp_args_via_stdin: true, open_in_tabs: true, double_click_ends: true, hide_from_capture: false, managers: Default::default(), other: Extra::new() }
    }
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Store {
    pub sessions: Vec<Session>,
    pub credentials: Vec<Credential>,
    pub settings: Settings,
    pub folders: Vec<Folder>,
    /// The sessions connected to last, newest first.
    pub recent: Vec<String>,
    /// See [`Extra`].
    #[serde(flatten)]
    pub other: Extra,
}

/// Data directory. `RUSTREMOTE_DATA_DIR` overrides (testing / portable use).
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("RUSTREMOTE_DATA_DIR") {
        return PathBuf::from(d);
    }
    #[cfg(not(windows))]
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let sub = if cfg!(target_vendor = "apple") { "Library/Application Support/RustRemote" } else { ".local/share/RustRemote" };
        return PathBuf::from(home).join(sub);
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("RustRemote")
}

/// The encrypted vault file.
pub fn data_file() -> PathBuf {
    crate::vault::vault_path(&data_dir())
}

impl Store {
    /// A copy of the unlocked vault's store.
    #[allow(dead_code)]
    pub fn load() -> Result<Self> {
        crate::vault::with(|v| v.store().clone()).ok_or_else(|| anyhow!("the vault is locked"))
    }

    /// Persist into the (unlocked) vault file.
    pub fn save(&self) -> Result<()> {
        crate::vault::with(|v| v.save_store(self.clone())).ok_or_else(|| anyhow!("the vault is locked"))?
    }

    pub fn credential(&self, id: &str) -> Option<&Credential> {
        self.credentials.iter().find(|c| c.id == id)
    }

    pub fn session(&self, id: &str) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn folder(&self, name: &str) -> Option<&Folder> {
        self.folders.iter().find(|f| f.name == name)
    }

    /// The record of a folder, made if there is none yet.
    pub fn folder_mut(&mut self, name: &str) -> &mut Folder {
        let at = self.folders.iter().position(|f| f.name == name).unwrap_or_else(|| {
            self.folders.push(Folder { name: name.into(), ..Folder::default() });
            self.folders.len() - 1
        });
        &mut self.folders[at]
    }

    /// Every folder there is, also empty ones, by name.
    pub fn folder_names(&self) -> Vec<String> {
        let all = self.sessions.iter().map(|s| &s.group).chain(self.folders.iter().map(|f| &f.name));
        let mut names: Vec<String> = all.filter(|n| !n.is_empty()).cloned().collect();
        names.sort_by_key(|n| (n.to_lowercase(), n.clone()));
        names.dedup();
        names
    }

    /// The shared credential of a folder.
    pub fn folder_credential(&self, name: &str) -> Option<&Credential> {
        self.folder(name)?.credential_id.as_deref().and_then(|id| self.credential(id))
    }

    /// The shared credential a session signs in with: its folder's or its own
    /// choice. None: what is typed in the session itself, or asked for.
    pub fn login_of(&self, s: &Session) -> Option<&Credential> {
        let folder = if s.folder_login { self.folder_credential(&s.group) } else { None };
        folder.or_else(|| s.credential_id.as_deref().and_then(|id| self.credential(id)))
    }
}

pub fn new_id() -> String {
    let mut b = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}
