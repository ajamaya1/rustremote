//! The connection-manager window.

mod full_screen;
mod list;
mod logins;
mod overview;
mod own_windows;
mod quit;

use list::{List, Rename, Row, Typed, Undo};
use std::collections::HashMap;
use std::time::Duration;

use eframe::egui;
use zeroize::Zeroize;

use crate::launch::{self, Connection, ResolvedCreds, Status};
use crate::audit;
use crate::secrets;
use crate::tabs::{TabHost, TabSession, TabStatus};
use crate::theme::{self, Button, Entry, Form, Icon, Kind, Light, Look};
use crate::transfer::Transfer;
use crate::vault_ui::{self, VaultGate};
#[cfg(test)]
use crate::store;
use crate::store::{Credential, Protocol, RdpEngine, RdpNetwork, Session, Settings, Store};
use std::path::PathBuf;
use rustremote::hp;
use rustremote::tuning::Quality;

/// The menu bar, and closing and quitting as on every Mac.
#[cfg(target_os = "macos")]
#[path = "mac_app.rs"]
mod mac_app;

#[derive(Clone, PartialEq)]
enum Selection {
    None,
    Session(String),
    Credential(String),
    Settings,
}

/// Sessions that only work in a tab. The separate VNC window has no live video:
/// it would quietly use the standard mode, which doesn't encrypt the screen.
fn needs_tab(s: &Session) -> bool {
    !cfg!(windows) || s.protocol == Protocol::CloudPc || (s.protocol == Protocol::Vnc && s.vnc.live)
}

/// Asks for whatever is missing (username/password) right before connecting.
struct LoginPrompt {
    session: Session,
    username: String,
    domain: String,
    password: String,
    remember: bool,
    /// Keychain key the password would be remembered under, if the session is saved.
    remember_key: Option<String>,
    focus_requested: bool,
    /// Show the password being typed.
    show: bool,
    /// The last login was refused.
    refused: bool,
    /// Sessions that wait to connect with the same shared credential, and
    /// whether they get this login too.
    others: usize,
    share: bool,
}

impl LoginPrompt {
    /// Where the password would be kept. Not for a name typed over that of a
    /// shared login: every session using it would send the wrong password.
    fn keep_key(&self, store: &Store) -> Option<&String> {
        // By the key: the login can also be the folder's, or picked just for now.
        let shared = store.credentials.iter().find(|c| self.remember_key.as_deref() == Some(&secrets::credential_key(&c.id)));
        self.remember_key.as_ref().filter(|_| shared.is_none_or(|c| (&c.username, &c.domain) == (&self.username, &self.domain)))
    }
}

impl Drop for LoginPrompt {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// A session open as a tab in the main window.
struct OpenTab {
    session: Session,
    inner: Box<dyn TabSession>,
    /// Last state written to the security log.
    logged: &'static str,
    /// The host of the saved session when this was opened (empty if it wasn't
    /// saved). `session.host` differs from it when opened over Tailscale.
    saved_host: String,
}

#[allow(clippy::large_enum_variant)]
enum Action {
    Select(Selection),
    Connect(Session),
    Duplicate(String),
    Delete(Vec<String>),
    /// Show the session's settings, also when a connection is in front.
    Edit(String),
    NewSession(Option<String>),
    NewCredential,
    /// Open the editor with this new, not yet saved session.
    EditNew(Session),
    /// End the session on screen (double-click). May ask first.
    End(String),
    Disconnect(Vec<String>),
    Reconnect(String),
    /// Ask for the login, then connect.
    ConnectAs(Session),
    /// Connect with this shared credential, this time.
    ConnectWith(Session, String),
    /// Bring the session's tab to the front.
    Show(String),
    /// Open its editor, waiting for a second click to delete.
    AskDeleteCredential(String),
    /// Put sessions in a folder ("" = no folder).
    Move(Vec<String>, String),
    ConnectMany(Vec<String>),
    /// Start typing a new name in the list, and what was typed.
    Rename(Row),
    Renamed(Rename),
    /// Make a folder with these sessions in it.
    NewFolder(Vec<String>),
    DeleteFolder(String),
    /// Close (true) or open a folder.
    Fold(String, bool),
    /// The shared credential for a folder.
    FolderLogin(String, Option<String>),
    /// Every session in the folder uses its login.
    FolderLoginAll(String),
    Favorite(Vec<String>, bool),
    /// Forget the key this session's computer is known by. Asks first.
    ForgetKey(String),
    Lock,
    /// What the button beside the message brings back.
    Undo,
}

pub struct App {
    gate: VaultGate,
    store: Store,
    selection: Selection,
    edit_session: Option<Session>,
    edit_cred: Option<Credential>,
    edit_settings: Settings,
    pw_buffer: String,
    confirm_delete: bool,
    search: String,
    list: List,
    logins: logins::Logins,
    /// Sessions waiting to connect, one after the other ("Connect all").
    queue: std::collections::VecDeque<Session>,
    quick_proto: Protocol,
    quick_host: String,
    connections: Vec<Connection>,
    prompt: Option<LoginPrompt>,
    log_view: Option<usize>,
    status: (String, bool), // (message, is_error)
    status_at: std::time::Instant,
    pw_cache: HashMap<String, bool>,
    /// (path text it was computed for, result): avoids probing the disk on
    /// every repaint of the Settings page.
    freerdp_cache: Option<(String, Option<PathBuf>)>,
    tabs: Vec<OpenTab>,
    /// None = the Home (connection manager) tab.
    active_tab: Option<usize>,
    /// Hide the manager panels and go full screen around the active tab.
    focus_mode: bool,
    /// The bar at the top edge in full screen.
    edge: full_screen::Edge,
    /// "Quit?" is on screen, because sessions are open.
    asks_to_quit: bool,
    show_tree: bool,
    parent_hwnd: isize,
    tab_log: Option<usize>,
    updater: crate::update::Updater,
    /// A right-click menu is open this frame.
    menu_open: bool,
    /// Show the password being typed in the editor.
    show_pw: bool,
    /// The shortcut for Quick connect was pressed.
    quick_asked: bool,
    look: Look,
    /// The app draws the window's title bar.
    own_title: bool,
    #[cfg_attr(not(windows), allow(dead_code))]
    strip: Option<Strip>,
    #[cfg(test)]
    shown_tailscale: Option<crate::tailscale::State>,
    transfer: Transfer,
    tailscale: crate::tailscale::Tailscale,
    nearby: crate::nearby::Nearby,
    sync: crate::sync_ui::Sync,
    key_box: crate::ssh_key_ui::KeyBox,
    #[cfg(windows)]
    last_frame: std::time::Instant,
    ctx: egui::Context,
}

/// Where the parts of the title bar are, from the left.
#[cfg_attr(not(windows), allow(dead_code))]
struct Strip {
    height: f32,
    tabs: (f32, f32),
    buttons: f32,
    maximize: (f32, f32),
}

/// The width of a form, in the middle of the window.
fn page<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = theme::of(ui.ctx()).column();
    theme::column(ui, width, 28.0, |ui| {
        let r = add(ui);
        ui.add_space(28.0);
        r
    })
}

fn domain_field(ui: &mut egui::Ui, f: &mut Form, domain: &mut String) {
    f.field(ui, "Domain", false, |ui, w| theme::Field::new(domain, "Domain").hint("optional").width(w).show(ui));
}

fn update_busy(ui: &mut egui::Ui, text: &str) {
    theme::small(ui, text);
    theme::spinner(ui);
}

fn vnc_options(ui: &mut egui::Ui, s: &mut Session) {
    let o = &mut s.vnc;
    let slow = matches!(o.quality, Quality::Cellular | Quality::VerySlow);
    theme::row(ui, "Connection", if slow { "Fewer colours and a capped frame rate keep it responsive on slow links." } else { "How fast the line is." }, 300.0, |ui| {
        theme::pick_box(ui, "Connection", o.quality.label(), 300.0, |ui| {
            for q in Quality::ALL {
                if theme::item(ui, o.quality == q, q.label()).clicked() {
                    o.quality = q;
                }
            }
        });
    });
    if hp::SUPPORTED {
        let here = if on_windows() { "an NVIDIA graphics card in this computer (RTX 20 series or newer) or Microsoft's HEVC Video Extensions" } else { "Apple silicon in this computer too" };
        theme::switch_row(ui, "Live video", &format!("For Macs with Apple silicon. Needs your Mac user name, and {here}. Off: the standard VNC mode."), &mut o.live);
    }
    if !theme::mac_skin() {
        let mut swap = !o.no_swap;
        theme::switch_row(ui, "Use Ctrl as Command", "The Windows key becomes Control.", &mut swap);
        o.no_swap = !swap;
    }
    theme::switch_row(ui, "View only", "Don't send the keyboard and mouse.", &mut o.view_only);
    theme::switch_row(ui, "Share clipboard", "Both ways.", &mut o.clipboard);
    theme::switch_row(ui, "Allow unencrypted VNC over the internet", "Not recommended.", &mut o.allow_public);
    if !(hp::SUPPORTED && o.live) {
        theme::switch_row(ui, "Allow the old Mac login", "It can't check that it's really your Mac. Only for a Mac that is refused without it: someone who answers in its place could get your password.", &mut o.allow_old_login);
    }
    ui.add_space(6.0);
    theme::wrap(ui);
    let plain = if hp::SUPPORTED && o.live { "The standard VNC mode" } else { "VNC" };
    theme::small(ui, format!("{plain} doesn't encrypt the screen or your keystrokes. Away from your own network, use a VPN or an SSH port forward."));
}

fn ssh_options(ui: &mut egui::Ui, s: &mut Session) {
    let o = &mut s.ssh;
    let field = |ui: &mut egui::Ui, name: &str, about: &str, hint: &str, text: &mut String| {
        theme::row(ui, name, about, 300.0, |ui| theme::Field::new(text, name).hint(hint).width(300.0).show(ui));
    };
    field(ui, "Key file", "Optional. Stays on this computer, and is used instead of a key in the vault.", if on_windows() { "C:\\Users\\you\\.ssh\\id_ed25519" } else { "/Users/you/.ssh/id_ed25519" }, &mut o.identity_file);
    field(ui, "Jump host", "Optional.", "me@bastion.example.com", &mut o.jump_host);
    ui.add_space(6.0);
    theme::above(ui, "Port forwards, one per line");
    ui.add_space(6.0);
    theme::Field::new(&mut o.forwards, "Port forwards, one per line").hint("L 8080:localhost:80\nR 9000:localhost:9000\nD 1080").rows(3).show(ui);
    ui.add_space(6.0);
    field(ui, "tmux session", "Optional. Your shell survives a dropped connection.", "main", &mut o.tmux_session);
    ui.add_enabled_ui(o.tmux_session.trim().is_empty(), |ui| field(ui, "Remote command", "Optional. Runs instead of a shell.", "", &mut o.remote_command));
    field(ui, "Extra ssh arguments", "Optional.", "-o StrictHostKeyChecking=accept-new", &mut o.extra_args);
    theme::switch_row(ui, "Keepalives", "Notices dead links fast and keeps mobile connections open.", &mut o.keepalive);
    let tip = if o.auto_reconnect && o.tmux_session.trim().is_empty() { "If the connection drops. Set a tmux session too, and your running programs survive it." } else { "If the connection drops." };
    theme::switch_row(ui, "Reconnect automatically", tip, &mut o.auto_reconnect);
    theme::switch_row(ui, "Compress traffic", "Good for slow or mobile links.", &mut o.compression);
    theme::switch_row(ui, "Forward ssh-agent (-A)", "Only to servers you fully trust.", &mut o.forward_agent);
    theme::switch_row(ui, "Allow old, weak algorithms (SHA-1)", "For old routers and switches.", &mut o.legacy_algorithms);
}

/// The lines of a connection's log in a window. False once it was closed.
fn log_lines(ctx: &egui::Context, name: &str, lines: &[String]) -> bool {
    let mut open = true;
    egui::Window::new(format!("Log: {name}")).open(&mut open).default_size([640.0, 360.0]).show(ctx, |ui| {
        egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink(false).show(ui, |ui| {
            if lines.is_empty() {
                theme::quiet(ui, "Nothing yet.");
            }
            for l in lines {
                ui.monospace(l);
            }
        });
    });
    open
}

/// Where a session goes to, e.g. "RDP  pc.example.com:3389".
fn address(s: &Session) -> String {
    if s.protocol == Protocol::CloudPc {
        return "Windows 365".into();
    }
    format!("{}  {}:{}", s.protocol.label(), s.host, s.port)
}

fn found_by(s: &Session, lower: &str) -> bool {
    format!("{} {} {}", s.name, s.host, s.group).to_lowercase().contains(lower)
}

/// Offer what only the Windows version has? (Tests draw the Mac's look on
/// Windows too.)
fn on_windows() -> bool {
    cfg!(windows) && !theme::mac_skin()
}

/// The shortcut key's name on this system.
fn mod_key() -> &'static str {
    if theme::mac_skin() { "Cmd" } else { "Ctrl" }
}

const ONLY_WINDOWS: &str = "Windows only for now.";
use rustremote::policy::MANAGED;
/// How much of a status fits beside the tabs, in characters.
const SHORT: usize = 24;
/// How long news stays on screen, and with something to take back.
const NEWS: Duration = Duration::from_secs(5);
const NEWS_UNDO: Duration = Duration::from_secs(15);
/// How many of the last sessions are remembered.
const RECENT: usize = 8;

/// A session as text, to tell whether it was changed.
fn json(s: &impl serde::Serialize) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// "host", "host:port" or "[v6 address]:port", as typed in Quick connect.
/// A bare IPv6 address has no port.
fn host_port(text: &str, default: u16) -> (String, u16) {
    let text = text.trim();
    if let Some((host, rest)) = text.strip_prefix('[').and_then(|t| t.split_once(']')) {
        let port = rest.strip_prefix(':').and_then(|p| p.parse().ok()).filter(|p| *p != 0);
        if rest.is_empty() || port.is_some() {
            return (host.to_string(), port.unwrap_or(default));
        }
    }
    match text.rsplit_once(':').and_then(|(h, p)| Some((h, p.parse::<u16>().ok().filter(|p| *p != 0)?))) {
        Some((h, p)) if !h.contains(':') => (h.to_string(), p),
        _ => (text.to_string(), default),
    }
}

/// An address Tailscale gives out (100.64.0.0/10).
fn is_tailscale(host: &str) -> bool {
    host.parse::<std::net::Ipv4Addr>().is_ok_and(|a| a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64)
}

/// The main window (Windows) or its view (Mac), for hosting native controls
/// (RDP, Windows 365).
fn main_hwnd(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr() as isize,
        _ => 0,
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let look = Look::load();
        theme::install(&cc.egui_ctx);
        look.apply(&cc.egui_ctx);
        audit::log("app.started", concat!("version=", env!("CARGO_PKG_VERSION")));
        vault_ui::watch_windows_lock(cc.egui_ctx.clone());
        // Real data arrives when the vault is unlocked (see VaultGate).
        crate::passkey::WINDOW.store(main_hwnd(cc), std::sync::atomic::Ordering::Relaxed);
        #[cfg(any(windows, target_os = "macos"))]
        crate::cloudpc::finish_forgetting();
        let mut app = Self::with_window(cc.egui_ctx.clone(), main_hwnd(cc));
        app.look = look;
        #[cfg(windows)]
        {
            app.own_title = crate::wintitle::install(app.parent_hwnd, &app.ctx);
            crate::winkeys::watch(app.parent_hwnd, &app.ctx);
            crate::place::start(app.parent_hwnd);
        }
        #[cfg(target_os = "macos")]
        mac_app::start(cc);
        if let Some(v) = crate::update::not_installed() {
            app.error(format!("The update to {v} was not installed. Use \"Check for updates\" to try again."));
        }
        app
    }

    fn with_window(ctx: egui::Context, parent_hwnd: isize) -> Self {
        let store = Store::default();
        let status = (String::new(), false);
        let edit_settings = store.settings.clone();
        Self {
            gate: VaultGate::new(),
            store,
            selection: Selection::None,
            edit_session: None,
            edit_cred: None,
            edit_settings,
            pw_buffer: String::new(),
            confirm_delete: false,
            search: String::new(),
            list: List::default(),
            logins: logins::Logins::new(),
            queue: Default::default(),
            quick_proto: Protocol::Rdp,
            quick_host: String::new(),
            connections: Vec::new(),
            prompt: None,
            log_view: None,
            status,
            status_at: std::time::Instant::now(),
            pw_cache: HashMap::new(),
            freerdp_cache: None,
            tabs: Vec::new(),
            active_tab: None,
            focus_mode: false,
            edge: Default::default(),
            asks_to_quit: false,
            show_tree: true,
            parent_hwnd,
            tab_log: None,
            updater: Default::default(),
            menu_open: false,
            show_pw: false,
            quick_asked: false,
            look: Look::default(),
            own_title: false,
            strip: None,
            #[cfg(test)]
            shown_tailscale: None,
            transfer: Transfer::default(),
            tailscale: Default::default(),
            nearby: Default::default(),
            sync: Default::default(),
            key_box: Default::default(),
            #[cfg(windows)]
            last_frame: std::time::Instant::now(),
            ctx,
        }
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.status = (msg.into(), false);
        self.status_at = std::time::Instant::now();
        self.list.undo = None;
    }
    fn error(&mut self, msg: impl Into<String>) {
        self.list.undo = None;
        self.status = (msg.into(), true);
    }

    fn has_password(&mut self, key: &str) -> bool {
        *self.pw_cache.entry(key.to_string()).or_insert_with(|| secrets::has(key))
    }

    fn save_store(&mut self) -> bool {
        match self.store.save() {
            Ok(()) => true,
            Err(e) => {
                self.error(format!("Save failed: {e:#}"));
                false
            }
        }
    }

    fn select(&mut self, sel: Selection) {
        if sel == self.selection && (self.edit_session.is_some() || self.edit_cred.is_some() || sel == Selection::Settings) {
            return; // keep what is being typed
        }
        self.autosave();
        self.pw_buffer.zeroize();
        self.show_pw = false;
        self.confirm_delete = false;
        self.edit_session = None;
        self.edit_cred = None;
        self.list.host_missing = false;
        if sel != Selection::None {
            self.list.marked.clear();
        }
        match &sel {
            Selection::Session(id) => {
                self.edit_session = self.store.sessions.iter().find(|s| &s.id == id).cloned();
            }
            Selection::Credential(id) => self.edit_cred = self.store.credential(id).cloned(),
            Selection::Settings => self.edit_settings = self.store.settings.clone(),
            Selection::None => {}
        }
        self.selection = sel;
    }

    /// The tab of a saved session, if one is open.
    fn tab_of(&self, id: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.session.id == id)
    }

    /// Unsaved edits of a saved session or credential, or a new one worth
    /// keeping, are saved before the editor shows something else.
    fn autosave(&mut self) {
        match self.selection {
            Selection::Session(_) => self.autosave_session(),
            Selection::Credential(_) => self.autosave_credential(),
            Selection::Settings => {
                self.ctx.memory_mut(|m| m.surrender_focus(path_field()));
                self.save_settings(&self.ctx.clone());
            }
            Selection::None => {}
        }
    }

    fn autosave_session(&mut self) {
        if let Some(mut s) = self.unsaved_session() {
            self.save_session(&mut s);
        }
    }

    fn autosave_credential(&mut self) {
        if let Some(c) = self.unsaved_credential() {
            self.save_credential(&c);
        }
    }

    fn unsaved_session(&self) -> Option<Session> {
        let s = self.edit_session.as_ref()?;
        let worth = match self.store.sessions.iter().find(|x| x.id == s.id).map(json) {
            Some(old) => old != json(s) || !self.pw_buffer.is_empty(),
            // A new one: once anything was typed.
            None => !self.pw_buffer.is_empty() || self.list.blank.as_ref() != Some(&json(s)),
        };
        worth.then(|| s.clone())
    }

    fn unsaved_credential(&self) -> Option<Credential> {
        let c = self.edit_cred.as_ref()?;
        let typed = !self.pw_buffer.is_empty();
        let worth = match self.store.credential(&c.id) {
            Some(old) => typed || json(old) != json(c),
            None => typed || !c.username.trim().is_empty() || !c.domain.trim().is_empty() || c.name != Credential::default().name,
        };
        worth.then(|| c.clone())
    }

    /// What `autosave` would save now, for a vault that locks by itself.
    fn draft(&self) -> Option<crate::vault::Draft> {
        let mut d = crate::vault::Draft::default();
        let key = match self.selection {
            Selection::Session(_) => {
                let mut s = self.unsaved_session()?;
                self.tidy(&mut s);
                d.session = Some(s);
                d.session.as_ref().filter(|s| self.store.login_of(s).is_none()).map(|s| secrets::session_key(&s.id))
            }
            Selection::Credential(_) => {
                d.credential = Some(self.unsaved_credential()?);
                d.credential.as_ref().filter(|c| c.link.is_none()).map(|c| secrets::credential_key(&c.id))
            }
            Selection::Settings if json(&self.edit_settings) != json(&self.store.settings) => {
                d.settings = Some(self.edit_settings.clone());
                None
            }
            _ => return None,
        };
        d.password = key.filter(|_| !self.pw_buffer.is_empty()).map(|k| (k, self.pw_buffer.clone().into()));
        Some(d)
    }

    /// The session as it is now: unsaved edits of it are saved first. A host
    /// that differs from the saved one (Tailscale) is kept.
    fn current(&mut self, session: Session) -> Session {
        if self.edit_session.as_ref().is_none_or(|e| e.id != session.id) {
            return session;
        }
        let before = self.store.sessions.iter().find(|s| s.id == session.id).map(|s| s.host.clone());
        self.autosave();
        let Some(mut now) = self.store.sessions.iter().find(|s| s.id == session.id).cloned() else { return session };
        if before.is_some_and(|h| h != session.host) {
            now.host = session.host;
        }
        now
    }

    /// The vault's contents were changed from outside the editor (an import):
    /// an editor without edits of its own shows the new ones, or autosave
    /// would put the old ones back.
    fn reload(&mut self, store: Store) {
        if let Some(e) = self.edit_session.as_mut() {
            if self.store.sessions.iter().any(|s| s.id == e.id && json(s) == json(e)) {
                if let Some(new) = store.sessions.iter().find(|s| s.id == e.id) {
                    *e = new.clone();
                }
            }
        }
        if let Some(e) = self.edit_cred.as_mut() {
            if self.store.credential(&e.id).is_some_and(|c| json(c) == json(e)) {
                if let Some(new) = store.credential(&e.id) {
                    *e = new.clone();
                }
            }
        }
        if json(&self.edit_settings) == json(&self.store.settings) {
            self.edit_settings = store.settings.clone();
        }
        self.store = store;
        self.pw_cache.clear();
    }

    /// Another device changed something. An open editor whose session or
    /// credential was deleted there closes, unless there are changes in it.
    fn take_synced(&mut self, store: Store) {
        let gone = |id: &str| self.store.sessions.iter().any(|s| s.id == id) && !store.sessions.iter().any(|s| s.id == id);
        if self.edit_session.as_ref().is_some_and(|s| gone(&s.id)) && self.unsaved_session().is_none() {
            (self.edit_session, self.selection, self.confirm_delete) = (None, Selection::None, false);
        }
        let gone = |id: &str| self.store.credential(id).is_some() && store.credential(id).is_none();
        if self.edit_cred.as_ref().is_some_and(|c| gone(&c.id)) && self.unsaved_credential().is_none() {
            (self.edit_cred, self.selection, self.confirm_delete) = (None, Selection::None, false);
        }
        // It holds where everything was: more than one change by now.
        self.list.undo.take_if(|u| matches!(u, list::Undo::Places(..)));
        self.reload(store);
    }

    /// Everything decrypted goes; open tabs keep running.
    fn wipe(&mut self) {
        self.store = Store::default();
        self.edit_settings = self.store.settings.clone();
        self.edit_session = None;
        self.edit_cred = None;
        self.pw_buffer.zeroize();
        self.show_pw = false;
        self.pw_cache.clear();
        self.prompt = None;
        // "Connect all" must not carry on after the next unlock.
        self.queue.clear();
        // Which login an open session uses is only the id of a credential.
        let with = std::mem::take(&mut self.list.with);
        self.list = List::default();
        self.list.with = with;
        self.status = Default::default();
        self.logins.wipe();
        self.transfer = Transfer::default();
        self.key_box = Default::default();
        self.selection = Selection::None;
    }

    // ---------- connecting ----------

    /// The saved settings of an earlier copy of a session (which may have been
    /// opened over Tailscale: that address is kept).
    fn fresh(&self, old: Session) -> Session {
        let Some(mut now) = self.store.sessions.iter().find(|s| s.id == old.id).cloned() else { return old };
        if is_tailscale(&old.host) {
            now.host = old.host;
        }
        now
    }

    /// The next of "Connect all", as saved now; deleted ones are left out.
    fn connect_queued(&mut self) -> bool {
        let Some(s) = self.queue.pop_front() else { return false };
        if let Some(now) = self.store.sessions.iter().find(|x| x.id == s.id).cloned() {
            self.connect(now);
        }
        true
    }

    /// An open session comes to the front instead of opening twice.
    fn connect(&mut self, session: Session) {
        if let Some(i) = self.tab_of(&session.id) {
            if matches!(self.tabs[i].inner.status(), TabStatus::Closed(_)) {
                self.again(i);
            } else {
                self.front(i);
            }
            return;
        }
        self.list.with.remove(&session.id);
        self.connect_with(session, false);
    }

    /// With another shared credential than its own, until it is closed.
    fn connect_as(&mut self, session: Session, credential: String) {
        self.list.with.insert(session.id.clone(), credential);
        match self.tab_of(&session.id) {
            Some(i) => self.reconnect_tab(i, false),
            None => self.connect_with(session, false),
        }
    }

    /// Reconnects. A login that was refused is asked for again instead of sent
    /// again: many computers lock an account after a few wrong ones.
    fn again(&mut self, i: usize) {
        let why = match self.tabs.get(i).map(|t| t.inner.status()) {
            Some(TabStatus::Closed(why)) => why.unwrap_or_default(),
            _ => String::new(),
        };
        if crate::term_tab::Problem::HostKeyChanged.is(&why) {
            self.list.ask = Some(list::Ask::Forget(self.tabs[i].session.id.clone(), true));
            self.raise_main();
            return;
        }
        let refused = login_refused(&why);
        self.reconnect_tab(i, refused);
        if let Some(p) = self.prompt.as_mut().filter(|_| refused) {
            p.refused = true;
            // The saved password is wrong, so the new one takes its place.
            p.remember = p.remember_key.as_deref().is_some_and(secrets::has);
        }
    }

    /// The shared credential a session signs in with now.
    fn credential_for(&self, s: &Session) -> Option<&Credential> {
        self.list.with.get(&s.id).and_then(|c| self.store.credential(c)).or_else(|| self.store.login_of(s))
    }

    /// `force_prompt`: ask for the login even if a password is saved
    /// ("Reconnect as…", e.g. after a rejected password).
    fn connect_with(&mut self, session: Session, force_prompt: bool) {
        let mut session = self.current(session);
        session.host = session.host.trim().to_string();
        if session.protocol == Protocol::CloudPc {
            // Microsoft's own page asks for the login.
            self.launch(&session, ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() });
            return;
        }
        if session.host.trim().is_empty() {
            // Where it can be typed.
            self.apply(Action::Edit(session.id));
            (self.list.host_missing, self.list.focus_host) = (true, true);
            return;
        }
        let saved = self.store.sessions.iter().any(|s| s.id == session.id);
        let (username, domain, key) = match self.credential_for(&session) {
            Some(c) => match c.link.clone().filter(|_| !force_prompt) {
                Some(link) => {
                    let (user, domain) = (c.username.clone(), c.domain.clone());
                    return self.connect_linked(session, user, domain, link);
                }
                None => (c.username.clone(), c.domain.clone(), c.link.is_none().then(|| secrets::credential_key(&c.id))),
            },
            None => (session.username.clone(), session.domain.clone(), saved.then(|| secrets::session_key(&session.id))),
        };
        // Live video logs in with a Mac account: ask for its name.
        let needs_user = session.protocol == Protocol::Vnc && session.vnc.live && hp::SUPPORTED && username.is_empty();
        if let Some(pw) = key.as_deref().filter(|_| !force_prompt && !needs_user).and_then(secrets::get) {
            self.launch(&session, ResolvedCreds { username, domain, password: pw });
            return;
        }
        // Typed a moment ago for all that wait with the same credential.
        if let Some((u, d, p)) = key.as_deref().filter(|_| !force_prompt && !needs_user).and_then(|k| self.list.typed.get(k)) {
            let creds = ResolvedCreds { username: u.clone(), domain: d.clone(), password: p.to_string() };
            self.launch(&session, creds);
            return;
        }
        // SSH with a key file (or agent) needs no password prompt.
        if !force_prompt && session.protocol == Protocol::Ssh && (!session.ssh.identity_file.trim().is_empty() || secrets::ssh_key_for(&session).is_some()) {
            self.launch(&session, ResolvedCreds { username, domain, password: String::new() });
            return;
        }
        let same = |s: &&Session| self.credential_for(s).is_some_and(|c| Some(secrets::credential_key(&c.id)) == key);
        let others = self.queue.iter().filter(same).count();
        self.prompt = Some(LoginPrompt {
            session,
            username,
            domain,
            password: String::new(),
            remember: false,
            remember_key: key,
            focus_requested: false,
            show: false,
            refused: false,
            others,
            share: true,
        });
    }

    /// Keeps it on the list of last used sessions, if it is a saved one.
    fn used(&mut self, id: &str) {
        if self.store.session(id).is_none() {
            return;
        }
        self.store.recent.retain(|r| r != id);
        self.store.recent.insert(0, id.to_string());
        self.store.recent.truncate(RECENT);
        self.save_store();
    }

    fn launch(&mut self, s: &Session, creds: ResolvedCreds) {
        // One tab per session: reconnecting replaces the old one. Looked up
        // now, as tabs may have closed while the login prompt was open.
        let slot = self.tab_of(&s.id);
        let saved_host = self.store.sessions.iter().find(|x| x.id == s.id).map(|x| x.host.clone()).unwrap_or_default();
        let what = format!("session={} protocol={}", s.id, s.protocol.label());
        let mut managed = s.clone();
        let allowed = launch::enforce(rustremote::policy::get(), &mut managed);
        // "Connect with": the SSH key is then that login's too.
        let mut with = managed.clone();
        if let Some(c) = self.credential_for(s) {
            (with.credential_id, with.folder_login) = (Some(c.id.clone()), false);
        }
        let s = &managed;
        if let Err(e) = allowed.and_then(|()| launch::validate(s, &creds)) {
            audit::log("session.refused", &what);
            self.error(format!("Not connected: {e:#}"));
            return;
        }
        audit::log("session.opened", &what);
        self.logins.restarted(&s.id);
        if needs_tab(s) || self.store.settings.open_in_tabs {
            match self.open_tab(&with, &creds) {
                Ok(inner) => {
                    let inner = own_windows::keep(slot.and_then(|i| self.tabs.get(i)), s, inner);
                    let tab = OpenTab { session: s.clone(), inner, logged: "", saved_host };
                    let i = match slot {
                        Some(i) => {
                            self.tabs[i] = tab;
                            i
                        }
                        None => {
                            if s.protocol == Protocol::Rdp && s.rdp.fullscreen {
                                self.set_focus_mode(true);
                            }
                            self.tabs.push(tab);
                            self.tabs.len() - 1
                        }
                    };
                    self.front(i);
                    self.info(format!("Opened {} session \"{}\"", s.protocol.label(), s.name));
                    self.used(&s.id);
                }
                Err(e) => self.error(format!("{e:#}")),
            }
            return;
        }
        let res = match s.protocol {
            Protocol::Vnc => launch::launch_vnc(s, &creds),
            Protocol::Rdp => launch::launch_rdp(s, &creds, &self.store.settings),
            Protocol::Ssh => launch::launch_ssh(&with, &creds),
            Protocol::CloudPc => unreachable!("always a tab"),
        };
        match res {
            Ok(c) => {
                self.info(format!("Started {} session \"{}\"", s.protocol.label(), s.name));
                self.connections.push(c);
                self.used(&s.id);
            }
            Err(e) => self.error(format!("{e:#}")),
        }
    }

    fn open_tab(&mut self, s: &Session, c: &ResolvedCreds) -> anyhow::Result<Box<dyn TabSession>> {
        Ok(match s.protocol {
            Protocol::Rdp => Box::new(crate::rdp_embed::RdpTab::new(s, c)?),
            Protocol::Vnc => Box::new(crate::vnc_tab::VncTab::start(s, c, &self.ctx)),
            Protocol::Ssh => Box::new(crate::term_tab::SshTab::start(s, c, &self.ctx)?),
            #[cfg(any(windows, target_os = "macos"))]
            Protocol::CloudPc => Box::new(crate::cloudpc::CloudTab::new(s, &self.ctx)),
            #[cfg(not(any(windows, target_os = "macos")))]
            Protocol::CloudPc => anyhow::bail!("Windows 365 tabs are only in the Windows and Mac versions. On this computer, use Windows App or open https://windows.cloud.microsoft in a browser."),
        })
    }

    fn close_tab(&mut self, i: usize) {
        if i >= self.tabs.len() {
            return;
        }
        let mut t = self.tabs.remove(i);
        audit::log("session.closed", &format!("session={}", t.session.id));
        self.list.with.remove(&t.session.id);
        t.inner.disconnect();
        drop(t);
        self.tab_log = None;
        self.active_tab = match self.active_tab {
            Some(a) if a == i => {
                if self.tabs.is_empty() {
                    None
                } else {
                    Some(i.min(self.tabs.len() - 1))
                }
            }
            Some(a) if a > i => Some(a - 1),
            other => other,
        };
        if self.tabs.is_empty() && self.focus_mode {
            self.set_focus_mode(false);
        }
    }

    fn reconnect_tab(&mut self, i: usize, ask_login: bool) {
        let Some(t) = self.tabs.get_mut(i) else { return };
        t.inner.disconnect();
        // The saved settings may have changed since the tab was opened.
        let s = match self.store.sessions.iter().find(|x| x.id == t.session.id) {
            Some(saved) => {
                let mut s = saved.clone();
                if s.host == t.saved_host {
                    s.host = t.session.host.clone(); // opened over Tailscale
                }
                s
            }
            None => t.session.clone(),
        };
        self.connect_with(s, ask_login);
    }

    fn set_focus_mode(&mut self, on: bool) {
        self.focus_mode = on;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn light(st: &TabStatus) -> Light {
        match st {
            TabStatus::Connecting | TabStatus::Reconnecting(_) => Light::Busy,
            TabStatus::Connected => Light::On,
            TabStatus::Closed(None) => Light::Off,
            TabStatus::Closed(Some(_)) => Light::Failed,
        }
    }

    fn status_text(st: &TabStatus) -> String {
        match st {
            TabStatus::Connecting => "Connecting…".into(),
            TabStatus::Connected => "Connected".into(),
            TabStatus::Reconnecting(r) => format!("Reconnecting: {r}"),
            TabStatus::Closed(None) => "Closed".into(),
            TabStatus::Closed(Some(e)) => format!("Ended: {e}"),
        }
    }

    // ---------- the window's top ----------

    /// Windows: logo, tabs and the window's own buttons in one strip.
    fn title_strip(&mut self, ctx: &egui::Context, locked: bool) {
        let t = theme::of(ctx);
        egui::TopBottomPanel::top("title").exact_height(theme::STRIP).show_separator_line(false).frame(egui::Frame::new().fill(t.top)).show(ctx, |ui| {
            let all = ui.max_rect();
            theme::logo(ui.painter(), egui::Rect::from_min_size(all.min + egui::vec2(14.0, 12.0), egui::vec2(16.0, 16.0)));
            let buttons = if self.own_title { 3.0 * theme::CAPTION } else { 0.0 };
            let left = all.left() + 36.0;
            let room = all.right() - buttons - left - if self.own_title { 80.0 } else { 0.0 };
            let place = egui::Rect::from_min_size(egui::pos2(left, all.bottom() - 32.0), egui::vec2(room, 32.0));
            let mut sub = ui.new_child(egui::UiBuilder::new().max_rect(place));
            let reach = if locked {
                {
                theme::title_text(ui, left, all.center().y);
                left
            }
            } else {
                self.tab_strip(&mut sub, room)
            };
            if self.own_title {
                self.window_buttons(ui, all, (left, if locked { left } else { reach }));
            }
        });
    }

    /// Minimize, maximize and close, and which part of the strip moves the window.
    fn window_buttons(&mut self, ui: &mut egui::Ui, all: egui::Rect, tabs: (f32, f32)) {
        let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        let at = |n: f32| egui::Rect::from_min_size(egui::pos2(all.right() - n * theme::CAPTION, all.top()), egui::vec2(theme::CAPTION, all.height()));
        #[cfg(windows)]
        let over = crate::wintitle::over_maximize();
        #[cfg(not(windows))]
        let over = false;
        if theme::window_button(ui, at(3.0), Icon::Minimize, "Minimize", false).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        let (icon, name) = if maximized { (Icon::Restore, "Restore") } else { (Icon::Maximize, "Maximize") };
        if theme::window_button(ui, at(2.0), icon, name, over).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        if theme::window_button(ui, at(1.0), Icon::Close, "Close", false).clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.strip = Some(Strip { height: all.height(), tabs, buttons: at(3.0).left(), maximize: (at(2.0).left(), at(2.0).right()) });
    }

    /// Tells Windows where the title bar is. Not while something may lie over
    /// it: then all of it takes clicks.
    #[cfg(windows)]
    fn place_title(&mut self, ctx: &egui::Context, covered: bool) {
        if !self.own_title {
            return;
        }
        let ppp = ctx.pixels_per_point();
        let px = |v: f32| (v * ppp).round() as i32;
        let areas = self.strip.take().filter(|_| !covered).map(|s| crate::wintitle::Areas {
            height: px(s.height),
            tabs: (px(s.tabs.0), px(s.tabs.1)),
            buttons: px(s.buttons),
            maximize: (px(s.maximize.0), px(s.maximize.1)),
            edge: 0,
        });
        crate::wintitle::set(self.parent_hwnd, areas.unwrap_or_default());
    }

    /// Home and one tab per open session. Returns how far they reach.
    fn tab_strip(&mut self, ui: &mut egui::Ui, room: f32) -> f32 {
        let mut close = None;
        let mut log = None;
        let mut select: Option<Option<usize>> = None;
        let mut change_place = None;
        let mut full = None;
        let mut menus = false;
        let mut actions = Vec::new();
        let gap = if theme::mac_skin() { 4.0 } else { 0.0 };
        let home = theme::tab_width(ui, "Home", false);
        let each = ((room - home - 8.0) / self.tabs.len().max(1) as f32 - gap).max(112.0);
        let strip = egui::ScrollArea::horizontal().id_salt("tabstrip").max_width(room).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                if !theme::mac_skin() {
                    ui.add_space(8.0); // the curve of the first tab
                }
                if theme::tab(ui, egui::Id::new("tab-home"), "Home", "", None, self.active_tab.is_none(), home).0.clicked() {
                    select = Some(None);
                }
                for (i, t) in self.tabs.iter().enumerate() {
                    let st = t.inner.status();
                    let text = Self::status_text(&st);
                    let own = t.inner.window().is_some();
                    let (name, text) = if own { (format!("↗ {}", t.session.name), format!("{text}, in its own window")) } else { (t.session.name.clone(), text) };
                    let width = theme::tab_width(ui, &name, true).clamp(112.0, 200.0).min(each);
                    let (r, crossed) = theme::tab(ui, egui::Id::new(("tab", &t.session.id)), &name, &text, Some(Self::light(&st)), self.active_tab == Some(i), width);
                    let r = r.on_hover_text(format!("{}\n{text}", address(&t.session)));
                    if r.clicked() {
                        select = Some(Some(i));
                    }
                    if crossed || r.middle_clicked() {
                        close = Some(i);
                    }
                    menus |= theme::menu(&r, |ui| {
                        let here = self.focus_mode && self.active_tab == Some(i);
                        if !own && theme::menu_item(ui, if here { "Exit full screen" } else { "Full screen" }) {
                            full = Some((i, !here));
                        }
                        if own_windows::menu(ui, t) {
                            change_place = Some(i);
                        }
                        if theme::menu_item(ui, "Show log") {
                            log = Some(i);
                        }
                        theme::menu_line(ui);
                        // As saved now, if it is saved.
                        self.session_menu(ui, self.store.session(&t.session.id).unwrap_or(&t.session), false, &mut actions);
                        if matches!(st, TabStatus::Closed(_)) && theme::menu_item(ui, "Close this tab") {
                            close = Some(i);
                        }
                    });
                }
            });
        });
        if let Some(sel) = select {
            self.autosave();
            match sel {
                Some(i) => self.front(i),
                // A second click there shows the overview.
                None if self.active_tab.is_none() => self.select(Selection::None),
                None => self.active_tab = None,
            }
        }
        if let Some((i, on)) = full {
            self.autosave();
            self.front(i);
            self.set_focus_mode(on);
        }
        self.menu_open |= menus;
        self.tab_log = log.or(self.tab_log);
        if let Some(i) = change_place {
            self.change_place(i);
        }
        if let Some(id) = close.and_then(|i| self.tabs.get(i)).map(|t| t.session.id.clone()) {
            self.end_tab(&id);
        }
        for a in actions {
            self.apply(a);
        }
        strip.inner_rect.left() + strip.content_size.x.min(room)
    }

    /// How the session in front is doing, and what can be done about it.
    /// `address`: also where it goes to.
    fn session_state(&mut self, ui: &mut egui::Ui, i: usize, with_address: bool) {
        let Some(t) = self.tabs.get(i) else { return };
        let (st, note, to) = (t.inner.status(), t.inner.note(), address(&t.session));
        let full = Self::status_text(&st);
        let (mut end, mut again, mut toggle, mut fill) = (false, None, false, false);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let mac = theme::mac_skin();
            let kind = Kind::Quiet;
            if matches!(st, TabStatus::Closed(_)) {
                again = theme::button(ui, kind, "Reconnect as…").on_hover_text("Type the user name and password again").clicked().then_some(true);
                if ui.add(Button::new(kind, "Reconnect").icon(Icon::Sync)).clicked() {
                    again = Some(false);
                }
            } else if !self.focus_mode {
                end = ui.add(Button::new(kind, "Disconnect").icon(Icon::Power)).on_hover_text("End this connection").clicked();
            }
            let label = if self.focus_mode { "Exit full screen" } else { "Full screen" };
            toggle = ui.add(Button::new(kind, label).icon(if self.focus_mode { Icon::Window } else { Icon::Full })).on_hover_text(if on_windows() { "Fill the screen with this session, or go back (F11)" } else { "Fill the screen with this session, or go back" }).clicked();
            fill = self.fill_button(ui, &st);
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if mac || self.focus_mode {
                    // Beside the tabs: at the right end, as short as it gets.
                    // A long reason has its own line below.
                    let words = if full.chars().count() > SHORT { full.split(':').next().unwrap_or_default().to_string() } else { full.clone() };
                    let width = ui.fonts(|f| f.layout_no_wrap(words.clone(), egui::FontId::proportional(14.0), theme::AS_IS).size().x) + 24.0;
                    ui.add_space((ui.available_width() - width).max(0.0));
                    theme::dot_label(ui, Self::light(&st));
                    theme::announce(&ui.add(egui::Label::new(words).truncate()).on_hover_text(full));
                    return;
                }
                ui.spacing_mut().item_spacing.x = 8.0;
                theme::dot_label(ui, Self::light(&st));
                // The address and the rest only where they fit.
                let long = |s: &str| ui.fonts(|f| f.layout_no_wrap(s.into(), egui::FontId::proportional(14.0), theme::AS_IS).size().x) + 8.0;
                let fits = long(&full) + long(&to) + note.map_or(0.0, |n| long(n) + 16.0) <= ui.available_width();
                theme::announce(&ui.add(egui::Label::new(&full).truncate()).on_hover_text(&full));
                if !fits {
                    return;
                }
                if with_address {
                    theme::quiet(ui, to);
                }
                if let Some(n) = note {
                    theme::chip(ui, n);
                }
            });
        });
        if toggle {
            self.set_focus_mode(!self.focus_mode);
        }
        if fill {
            self.toggle_fill(i);
        }
        let id = self.tabs[i].session.id.clone();
        match again {
            Some(true) => self.reconnect_tab(i, true),
            Some(false) => self.again(i),
            None if end => self.end_tab(&id),
            None => {}
        }
    }

    /// Ends a session, or closes the tab of one that had ended.
    fn end_tab(&mut self, id: &str) {
        self.disconnect_all(&[id.to_string()]);
    }

    fn tab_log_window(&mut self, ctx: &egui::Context) {
        let Some(i) = self.tab_log else { return };
        let Some(t) = self.tabs.get(i) else {
            self.tab_log = None;
            return;
        };
        if !log_lines(ctx, &t.session.name, &t.inner.log()) {
            self.tab_log = None;
        }
    }

    // ---------- UI ----------

    /// Check for updates, download, then restart into the new version.
    fn update_button(&mut self, ui: &mut egui::Ui) {
        use crate::update::State;
        if rustremote::policy::get().no_update_check {
            theme::small(ui, "Updates come from your organization");
            return;
        }
        let ctx = ui.ctx().clone();
        let tool = |icon, text: &'static str| Button::new(Kind::Quiet, text).icon(icon).lesser();
        match self.updater.state() {
            State::Idle => {
                if ui.add(tool(Icon::Sync, "Check for updates")).clicked() {
                    self.updater.check(&ctx);
                }
            }
            State::Checking => update_busy(ui, "Checking…"),
            State::UpToDate => {
                if ui.add(tool(Icon::Check, "Up to date")).on_hover_text("Click to check again").clicked() {
                    self.updater.check(&ctx);
                }
            }
            State::Available(v) => {
                if ui.add(Button::new(Kind::Normal, &format!("Get version {v}"))).on_hover_text("Downloads it and checks its signature").clicked() {
                    self.updater.download(&ctx);
                }
            }
            State::Downloading(v) => update_busy(ui, &format!("Downloading {v}…")),
            State::Ready(v) => {
                let hint = if cfg!(windows) { "Windows asks for permission, installs it and starts the new version. Open sessions are closed." } else { "Replaces the app and starts the new version. Open sessions are closed." };
                let other = if crate::update::other_copy() { "\nThis copy isn't the installed one: the update goes into Program Files, and that one starts." } else { "" };
                if ui.add(Button::new(Kind::Main, &format!("Restart to install {v}"))).on_hover_text(format!("{hint}{other}")).clicked() {
                    self.install_update();
                }
            }
            State::Failed(e) => {
                if ui.add(tool(Icon::Warning, "Update failed: try again")).on_hover_text(e).clicked() {
                    self.updater.check(&ctx);
                }
            }
        }
    }

    /// Saves the editor, then starts the installer and closes. Nothing is
    /// started if either can't be done.
    fn install_update(&mut self) {
        // They run from the program files that are about to be replaced.
        self.poll_connections();
        if self.connections.iter().any(|c| c.protocol == Protocol::Vnc && matches!(c.status, Status::Running)) {
            self.error("Close the separate VNC windows first, then install the update.");
            return;
        }
        if crate::vault::is_unlocked() {
            self.status = Default::default();
            self.autosave();
            if self.status.1 {
                return; // the message says what couldn't be saved
            }
        }
        match self.updater.install() {
            Ok(()) => {
                quit::for_sure();
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close)
            }
            Err(e) => self.error(format!("Update failed: {e:#}")),
        }
    }

    fn toolbar(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>, locked: bool) {
        let (t, mac) = (theme::of(ctx), theme::mac_skin());
        let frame = egui::Frame::new().fill(if locked { t.locked } else { t.bar }).inner_margin(egui::Margin { left: if mac { 20 } else { 6 }, right: if mac { 14 } else { 8 }, top: 0, bottom: 0 });
        egui::TopBottomPanel::top("toolbar").exact_height(if mac { 54.0 } else { 44.0 }).show_separator_line(false).frame(frame).show(ctx, |ui| {
            if mac {
                theme::moves_window(ui, ui.max_rect().expand(8.0));
            }
            if locked {
                ui.disable();
            }
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if !mac || !self.show_tree || locked {
                    if mac && !self.focus_mode {
                        ui.add_space(62.0); // the window's buttons
                    }
                    self.list_button(ui);
                }
                if mac {
                    if !locked {
                        let on_settings = self.selection == Selection::Settings;
                        let state = self.active_tab.and_then(|i| self.tabs.get(i)).map(|t| Self::status_text(&t.inner.status()));
                        let state = state.as_deref().and_then(|s| s.split(':').next());
                        theme::small_title(ui, state.unwrap_or(if on_settings { "Settings" } else { "Sessions" }));
                    }
                } else {
                    self.main_tools(ui, actions);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.update_button(ui);
                    if !locked && self.sync.badge(ui) {
                        actions.push(Action::Select(Selection::Settings));
                    }
                    theme::version(ui);
                    if mac {
                        self.main_tools(ui, actions);
                    }
                });
            });
        });
    }

    fn list_button(&mut self, ui: &mut egui::Ui) {
        if theme::icon_button(ui, Icon::Menu, "Show or hide the session list", false).clicked() {
            self.show_tree = !self.show_tree;
        }
    }

    /// New session, new credential, quick connect, settings; on the Mac this
    /// runs from right to left.
    fn main_tools(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let mut order = [0, 1, 2, 3, 4];
        if theme::mac_skin() {
            order.reverse();
        }
        for n in order {
            match n {
                0 => {
                    if ui.add(Button::new(Kind::Quiet, "New session").icon(Icon::Plus)).on_hover_text(format!("{}+N", mod_key())).clicked() {
                        actions.push(Action::NewSession(None));
                    }
                }
                1 => {
                    if theme::icon_button(ui, Icon::Key, "New login", false).clicked() {
                        actions.push(Action::NewCredential);
                    }
                }
                2 => self.quick_connect(ui, actions),
                4 => {
                    // With the lock off there is nothing to lock.
                    if !crate::vault::with(|v| v.lock_off()).unwrap_or(true) && theme::icon_button(ui, Icon::Lock, &format!("Lock the vault ({}+L)", mod_key()), false).clicked() {
                        actions.push(Action::Lock);
                    }
                }
                _ => {
                    let on = self.active_tab.is_none() && self.selection == Selection::Settings;
                    if theme::icon_button(ui, Icon::Gear, "Settings", on).clicked() {
                        actions.push(Action::Select(Selection::Settings));
                    }
                }
            }
        }
    }

    /// Connect to an address without saving it.
    fn quick_connect(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let (popup, field) = (egui::Id::new("quick connect"), egui::Id::new("quick-host"));
        let open = ui.memory(|m| m.is_popup_open(popup));
        let r = theme::icon_button(ui, Icon::Bolt, &format!("Quick connect ({}+K)", mod_key()), open);
        if r.clicked() || std::mem::take(&mut self.quick_asked) {
            ui.memory_mut(|m| {
                m.toggle_popup(popup);
                if !open {
                    m.request_focus(field);
                }
            });
        }
        egui::popup_below_widget(ui, popup, &r, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_width(300.0);
            egui::Frame::new().inner_margin(10.0).show(ui, |ui| {
                theme::strong(ui, "Quick connect", 14.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 20.0;
                    for p in [Protocol::Rdp, Protocol::Vnc, Protocol::Ssh] {
                        theme::radio(ui, &mut self.quick_proto, p, p.label());
                    }
                });
                let r = theme::Field::new(&mut self.quick_host, "Address").hint("host or host:port").id(field).show(ui);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if !self.quick_host.trim().is_empty() && Typed::parse(&self.quick_host).is_none() {
                    theme::field_note(ui, "That isn't an address. Try a name or IP address, without spaces.", true);
                }
                ui.add_space(2.0);
                if theme::button(ui, Kind::Main, "Connect").clicked() || enter {
                    if let Some(s) = Typed::parse(&self.quick_host).map(|t| Typed { protocol: t.protocol.or(Some(self.quick_proto)), ..t }.session(self.quick_proto)) {
                        actions.push(Action::Connect(s));
                        ui.memory_mut(|m| m.close_popup());
                    } else {
                        ui.memory_mut(|m| m.request_focus(field));
                    }
                }
            });
        });
    }

    /// Computers on the user's Tailscale network.
    fn tailscale_list(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) -> bool {
        use crate::tailscale::State;
        #[cfg(test)]
        let (state, starting) = self.shown_tailscale.clone().map_or_else(|| self.tailscale.state(ui.ctx()), |s| (s, false));
        #[cfg(not(test))]
        let (state, starting) = self.tailscale.state(ui.ctx());
        if state == State::Absent {
            return false;
        }
        let q = self.search.trim().to_lowercase();
        let mut menus = false;
        let (_, open) = theme::folder_row(ui, "tailscale", "Tailscale", (!q.is_empty()).then_some(true), true);
        if !open {
            return false;
        }
        match state {
            State::Absent => {}
            State::Off if starting => theme::note(ui, |ui| theme::working(ui, "Turning on…")),
            State::Off => theme::note(ui, |ui| {
                theme::small(ui, "Tailscale is off on this computer.");
                if theme::button(ui, Kind::Normal, "Turn on").clicked() {
                    self.tailscale.turn_on(ui.ctx());
                }
            }),
            State::NeedsLogin => theme::note(ui, |ui| {
                theme::small(ui, "Open the Tailscale app and sign in to see your computers here.");
            }),
            State::Stuck => theme::note(ui, |ui| {
                theme::small(ui, "Tailscale isn't answering. Restart the Tailscale app. This list keeps trying.");
            }),
            State::On(devices) if devices.is_empty() => theme::note(ui, |ui| {
                theme::small(ui, "No other computers yet.");
            }),
            State::On(devices) => {
                for d in devices.iter().filter(|d| q.is_empty() || d.known_as.iter().any(|n| n.contains(&q))) {
                    // With a saved session, its login and settings are used,
                    // but over Tailscale, so it also works away from home.
                    let saved = d.saved(&self.store.sessions);
                    let target = saved.map_or_else(|| d.session(), |s| Session { host: d.ip.clone(), ..s.clone() });
                    let status = saved.and_then(|s| self.tab_of(&s.id)).map(|i| self.tabs[i].inner.status());
                    let e = Entry {
                        name: &d.name,
                        light: Some(status.as_ref().map_or(Light::Off, Self::light)),
                        kind: d.protocol.label(),
                        state: if d.online { "" } else { "Offline" },
                        faint: !d.online,
                        ..Entry::default()
                    };
                    let r = theme::entry(ui, egui::Id::new(("tailscale", &d.ip)), &e).on_hover_text(match (d.online, saved) {
                        (false, _) => format!("{}\nOffline", d.ip),
                        (true, Some(s)) => format!("{}\nDouble-click to connect with the login from \"{}\"", d.ip, s.name),
                        (true, None) => format!("{}\nDouble-click to connect", d.ip),
                    });
                    if r.double_clicked() || (r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                        actions.push(Action::Connect(target.clone()));
                    }
                    menus |= theme::menu(&r, |ui| {
                        if theme::menu_item(ui, "Connect") {
                            actions.push(Action::Connect(target.clone()));
                        }
                        if let Some(s) = saved.filter(|_| theme::menu_item(ui, "Edit")) {
                            actions.push(Action::Edit(s.id.clone()));
                        }
                        if saved.is_none() && theme::menu_item(ui, "Save as session…") {
                            actions.push(Action::EditNew(d.session()));
                        }
                    });
                }
            }
        }
        menus
    }

    fn side_panel(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let (t, mac) = (theme::of(ctx), theme::mac_skin());
        let frame = egui::Frame::new().fill(if mac { t.top } else { t.side });
        let frame = if mac { frame.inner_margin(egui::Margin::same(8)) } else { frame };
        egui::SidePanel::left("tree").resizable(true).default_width(if mac { 252.0 } else { 240.0 }).width_range(200.0..=440.0).show_separator_line(false).frame(frame).show(ctx, |ui| {
            if mac {
                let box_ = ui.max_rect();
                ui.painter().rect(box_, 14.0, t.side, egui::Stroke::new(1.0_f32, t.line), egui::StrokeKind::Inside);
                let top = egui::Rect::from_min_size(box_.min, egui::vec2(box_.width(), 38.0));
                theme::moves_window(ui, top);
                ui.allocate_ui_with_layout(egui::vec2(box_.width() - 6.0, 38.0), egui::Layout::right_to_left(egui::Align::Center), |ui| self.list_button(ui));
            }
            let pad = if mac { egui::Margin { left: 10, right: 10, top: 0, bottom: 4 } } else { egui::Margin { left: 12, right: 12, top: 12, bottom: 4 } };
            let search = egui::Id::new("session-search");
            let r = egui::Frame::new().inner_margin(pad).show(ui, |ui| theme::search(ui, &mut self.search, search, &format!("Search ({}+F)", mod_key()), "Search sessions")).inner;
            let r = r.on_hover_text("Enter connects the first one found. An address that isn't saved works too.");
            if r.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                self.enter_list();
            }
            let q = self.search.trim().to_lowercase();
            // Enter connects the first session found, like a launcher.
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !q.is_empty() {
                let mut found: Vec<&Session> = self.store.sessions.iter().filter(|s| found_by(s, &q)).collect();
                found.sort_by_key(|s| (!s.name.to_lowercase().starts_with(&q), s.name.to_lowercase()));
                if let Some(s) = found.first() {
                    actions.push(Action::Connect((*s).clone()));
                } else if let Some(t) = Typed::parse(&self.search).filter(|t| t.sure) {
                    actions.push(Action::Connect(t.session(self.quick_proto)));
                }
            }
            // Beside a session, never over it.
            if self.active_tab.is_some() && self.list.undo.is_some() && !self.status.1 {
                let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 6));
                egui::TopBottomPanel::bottom("list-message").show_separator_line(false).frame(frame).show_inside(ui, |ui| self.message(ui));
            }
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                let pad = if mac { 10 } else { 4 };
                egui::Frame::new().inner_margin(egui::Margin { left: pad, right: pad, top: 0, bottom: 10 }).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    self.session_list(ui, &q, actions);
                });
            });
        });
    }

    /// Sessions running in windows of their own.
    fn bottom_panel(&mut self, ctx: &egui::Context) {
        let t = theme::of(ctx);
        let frame = egui::Frame::new().fill(t.page).inner_margin(egui::Margin::symmetric(28, 6));
        let mut remove = None;
        let mut reconnect: Option<Session> = None;
        egui::TopBottomPanel::bottom("connections").resizable(true).default_height(150.0).frame(frame).show(ctx, |ui| {
            theme::section(ui, "Separate windows");
            egui::ScrollArea::vertical().id_salt("conn_scroll").auto_shrink(false).show(ui, |ui| {
                for (i, c) in self.connections.iter_mut().enumerate() {
                    let (light, state) = match c.status {
                        Status::Running => {
                            let secs = c.started.elapsed().as_secs();
                            (Light::On, format!("Running {}:{:02}", secs / 60, secs % 60))
                        }
                        Status::Exited(Some(0)) => (Light::Off, "Closed".to_string()),
                        Status::Exited(code) => (Light::Failed, format!("Ended (code {})", code.map_or("?".into(), |c| c.to_string()))),
                    };
                    let last = c.last_line();
                    ui.horizontal(|ui| {
                        theme::dot_label(ui, light);
                        ui.label(&c.name);
                        theme::quiet(ui, format!("{}  {}", c.protocol.label(), c.target));
                        theme::quiet(ui, state);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            match c.status {
                                Status::Running => {
                                    if theme::button(ui, Kind::Quiet, "Disconnect").clicked() {
                                        c.disconnect();
                                    }
                                }
                                Status::Exited(_) => {
                                    if theme::button(ui, Kind::Quiet, "Remove").clicked() {
                                        remove = Some(i);
                                    }
                                    if theme::button(ui, Kind::Quiet, "Reconnect").clicked() {
                                        reconnect = Some(c.session.clone());
                                        remove = Some(i);
                                    }
                                }
                            }
                            if theme::button(ui, Kind::Quiet, "Log").clicked() {
                                self.log_view = Some(i);
                            }
                            if !last.is_empty() {
                                ui.add(egui::Label::new(egui::RichText::new(&last).size(12.0).color(t.text2)).truncate()).on_hover_text(&last);
                            }
                        });
                    });
                }
            });
        });
        if let Some(i) = remove {
            self.connections.remove(i);
            self.log_view = None;
        }
        if let Some(s) = reconnect {
            let s = self.fresh(s);
            self.connect(s);
        }
    }

    /// The last message: news goes by itself, a problem stays until closed.
    fn message(&mut self, ui: &mut egui::Ui) {
        let since = self.status_at.elapsed();
        let stay = if self.list.undo.is_some() { NEWS_UNDO } else { NEWS };
        if self.status.0.is_empty() || (!self.status.1 && since > stay) {
            self.status = Default::default();
            self.list.undo = None; // it may hold passwords
            return;
        }
        if !self.status.1 {
            ui.ctx().request_repaint_after(stay.saturating_sub(since) + Duration::from_millis(50));
        }
        let (mut close, mut undo) = (false, false);
        ui.horizontal(|ui| {
            if self.status.1 {
                theme::dot_label(ui, Light::Failed);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.status.1 {
                    close = theme::icon_button(ui, Icon::Close, "Close this message", false).clicked();
                }
                if let Some(u) = &self.list.undo {
                    undo = ui.add(Button::new(Kind::Normal, u.label())).clicked();
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    theme::wrap(ui);
                    theme::result(ui, &self.status.0, self.status.1);
                });
            });
        });
        if close {
            self.status = Default::default();
        }
        if undo {
            self.undo();
        }
    }

    fn central(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let (t, mac) = (theme::of(ctx), theme::mac_skin());
        let full = self.full(ctx);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(t.page)).show(ctx, |ui| {
            if !mac && !self.focus_mode && self.show_tree {
                // A soft edge towards the list.
                let r = ui.max_rect();
                ui.painter().line_segment([r.left_top(), r.left_bottom()], egui::Stroke::new(1.0_f32, t.line));
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            if full.is_some_and(|f| !f.bar) {
                // The session has all of it.
            } else if self.focus_mode || (mac && !self.tabs.is_empty()) {
                let (fill, edge) = if mac { (t.page, egui::Margin { left: 8, right: 8, top: 2, bottom: 8 }) } else { (t.top, egui::Margin { left: 8, right: 8, top: 4, bottom: 0 }) };
                egui::Frame::new().fill(fill).inner_margin(edge).show(ui, |ui| {
                    ui.set_height(32.0);
                    let all = ui.max_rect();
                    let ended = self.active_tab.and_then(|i| self.tabs.get(i)).is_some_and(|t| matches!(t.inner.status(), TabStatus::Closed(_)));
                    let beside = if ended { 500.0 } else if self.active_tab.is_some() || self.focus_mode { 530.0 } else { 0.0 };
                    let room = (all.width() - beside).max(120.0);
                    let (tabs, rest) = all.split_left_right_at_x(all.left() + room);
                    self.tab_strip(&mut ui.new_child(egui::UiBuilder::new().max_rect(tabs)), room);
                    ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rest).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                        if let Some(i) = self.active_tab {
                            self.session_state(ui, i, false);
                        } else if self.focus_mode && ui.add(Button::new(Kind::Quiet, "Exit full screen").icon(Icon::Window)).clicked() {
                            self.set_focus_mode(false);
                        }
                    });
                });
                // Why it ended, where the strip has no room for it.
                let full = self.active_tab.and_then(|i| self.tabs.get(i)).map(|t| Self::status_text(&t.inner.status()));
                if let Some(full) = full.filter(|f| f.chars().count() > SHORT) {
                    egui::Frame::new().inner_margin(egui::Margin { left: 20, right: 20, top: 0, bottom: 8 }).show(ui, |ui| {
                        theme::wrap(ui);
                        theme::quiet(ui, full);
                    });
                }
            } else if let Some(i) = self.active_tab {
                let strip = egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 8, top: 4, bottom: 4 }).show(ui, |ui| {
                    ui.set_height(32.0);
                    self.session_state(ui, i, true);
                });
                let r = strip.response.rect;
                ui.painter().line_segment([r.left_bottom(), r.right_bottom()], egui::Stroke::new(1.0_f32, t.line));
            }
            let host = TabHost { parent_hwnd: self.parent_hwnd, pixels_per_point: ctx.pixels_per_point(), full };
            let active = self.active_tab;
            for (i, t) in self.tabs.iter_mut().enumerate() {
                if Some(i) != active {
                    t.inner.hidden();
                }
            }
            if active.is_some_and(|i| i >= self.tabs.len()) {
                self.active_tab = None;
            }
            let Some(i) = self.active_tab else {
                self.home(ui, actions);
                return;
            };
            // Beside the session, never over it.
            if self.status.1 && !self.status.0.is_empty() {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 4)).show(ui, |ui| self.message(ui));
            }
            // Native session windows (RDP, Windows 365) would cover egui dialogs; step
            // aside while one is open.
            let overlay = self.covered(ctx);
            let tab = &mut self.tabs[i];
            if overlay && ((cfg!(windows) && tab.session.protocol == Protocol::Rdp) || tab.session.protocol == Protocol::CloudPc) {
                tab.inner.hidden();
                // Keep the area reserved so the layout doesn't jump.
                let rect = ui.available_rect_before_wrap();
                ui.allocate_rect(rect, egui::Sense::hover());
            } else if mac && !self.focus_mode {
                let area = ui.available_rect_before_wrap().shrink2(egui::vec2(8.0, 0.0));
                let area = area.with_max_y(area.bottom() - 8.0);
                let mut sub = ui.new_child(egui::UiBuilder::new().max_rect(area));
                sub.set_clip_rect(area);
                tab.inner.ui(&mut sub, &host);
                theme::round_off(ui.painter(), area, 12.0, t.page);
            } else {
                tab.inner.ui(ui, &host);
            }
        });
    }

    /// From a session back to the Home screen, ready to search.
    fn go_home(&mut self, ctx: &egui::Context) {
        self.active_tab = None;
        self.show_tree = true;
        if self.focus_mode {
            self.set_focus_mode(false);
        }
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("session-search")));
    }

    /// Is something open that lies over the window's content?
    fn covered(&self, ctx: &egui::Context) -> bool {
        self.asking() || self.tab_log.is_some() || self.log_view.is_some() || self.menu_open || ctx.memory(|m| m.any_popup_open())
    }

    /// Is a question on screen that has to be answered first?
    fn asking(&self) -> bool {
        self.asks_to_quit || self.prompt.is_some() || self.list.ask.is_some() || self.transfer.is_open() || self.logins.is_open()
    }

    fn home(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        if !self.status.0.is_empty() {
            let frame = egui::Frame::new().inner_margin(egui::Margin::symmetric(28, 6));
            egui::TopBottomPanel::bottom("message").show_separator_line(false).frame(frame).show_inside(ui, |ui| self.message(ui));
        }
        match self.selection.clone() {
            Selection::Session(_) => self.session_editor(ui, actions),
            Selection::Credential(_) => self.credential_editor(ui, actions),
            Selection::Settings => {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| page(ui, |ui| self.settings_editor(ui)));
            }
            Selection::None => {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| page(ui, |ui| self.overview(ui, actions)));
            }
        }
    }

    fn session_editor(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(mut s) = self.edit_session.take() else {
            page(ui, |ui| theme::quiet(ui, "Session not found."));
            return;
        };
        let changed = match self.store.sessions.iter().find(|x| x.id == s.id) {
            Some(old) => json(old) != json(&s) || !self.pw_buffer.is_empty(),
            None => true,
        };
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save_session(&mut s);
        }
        let mut keep = true;
        if theme::mac_skin() {
            egui::TopBottomPanel::bottom("editor-actions").show_separator_line(false).frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 8, bottom: 14 })).show_inside(ui, |ui| {
                theme::column(ui, theme::of(ui.ctx()).column(), 28.0, |ui| keep = self.session_actions(ui, &mut s, changed, actions));
            });
        }
        theme::column(ui, theme::of(ui.ctx()).column(), 28.0, |ui| {
            self.session_head(ui, &mut s, changed, actions);
            if !theme::mac_skin() {
                ui.add_space(12.0);
                keep = self.session_actions(ui, &mut s, changed, actions);
            }
            ui.add_space(if theme::mac_skin() { 14.0 } else { 24.0 });
        });
        // By session: another one starts at its top.
        egui::ScrollArea::vertical().id_salt(("editor", &s.id)).auto_shrink(false).show(ui, |ui| page(ui, |ui| self.session_form(ui, &mut s)));
        if keep {
            self.edit_session = Some(s);
        } else {
            let password = zeroize::Zeroizing::new(std::mem::take(&mut self.pw_buffer));
            self.selection = Selection::None;
            if !password.is_empty() || self.list.blank.as_ref() != Some(&json(&s)) {
                self.offer("The new session was not saved.", Undo::New(Box::new(s), password));
            }
        }
    }

    /// The name, how it is doing, and whether it is saved.
    fn session_head(&mut self, ui: &mut egui::Ui, s: &mut Session, changed: bool, actions: &mut Vec<Action>) {
        let is_saved = self.store.sessions.iter().any(|x| x.id == s.id);
        let tab = self.tab_of(&s.id);
        ui.add_space(if theme::mac_skin() { 6.0 } else { 22.0 });
        let name = s.name.trim();
        theme::title(ui, if !is_saved { "New session" } else if name.is_empty() { "Session without a name" } else { name });
        ui.add_space(2.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let status = tab.map(|i| self.tabs[i].inner.status());
            theme::dot_label(ui, status.as_ref().map_or(Light::Off, Self::light));
            theme::quiet(ui, status.as_ref().map_or("Not connected".into(), Self::status_text));
            if is_saved && changed {
                ui.add_space(8.0);
                theme::unsaved(ui).on_hover_text(format!("Saved by itself when you pick something else, or press {}+S", mod_key()));
            }
        });
        if tab.is_some() && changed {
            ui.horizontal_wrapped(|ui| {
                theme::small(ui, "Changes apply the next time it connects.");
                if ui.add(Button::new(Kind::Link, "Save and reconnect").min(0.0, 20.0)).clicked() {
                    self.save_session(s);
                    actions.push(Action::Reconnect(s.id.clone()));
                }
            });
        }
    }

    /// Save, connect and the rest. False: the new session was given up.
    fn session_actions(&mut self, ui: &mut egui::Ui, s: &mut Session, changed: bool, actions: &mut Vec<Action>) -> bool {
        let mac = theme::mac_skin();
        let is_saved = self.store.session(&s.id).is_some();
        let open = self.is_live(&s.id);
        let tall = if mac { 36.0 } else { 32.0 };
        let button = |kind, text| Button::new(kind, text).min(0.0, tall);
        let (mut connect, mut save, mut cancel) = (false, false, false);
        let mut main = |ui: &mut egui::Ui| {
            if open {
                if ui.add(button(Kind::Main, "Go to").min(96.0, tall)).on_hover_text("Go to the open session").clicked() {
                    actions.push(Action::Show(s.id.clone()));
                }
                if ui.add(button(Kind::Normal, "Disconnect")).clicked() {
                    actions.push(Action::Disconnect(vec![s.id.clone()]));
                }
            } else {
                connect = ui.add(button(Kind::Main, "Connect").min(96.0, tall)).clicked();
            }
        };
        let mut save_button = |ui: &mut egui::Ui| save = ui.add_enabled(changed, button(Kind::Normal, "Save")).on_hover_text(format!("{}+S", mod_key())).clicked();
        let mut more = Vec::new();
        let mut rest = |ui: &mut egui::Ui| {
            // Only there when it does something.
            if changed || !is_saved {
                cancel = ui.add(button(Kind::Quiet, "Cancel")).on_hover_text(if is_saved { "Back to how it was saved" } else { "Don't keep this session" }).clicked();
            }
            if !is_saved {
                return;
            }
            let mut delete = |ui: &mut egui::Ui| {
                if ui.add(button(if mac { Kind::Danger } else { Kind::Quiet }, "Delete")).clicked() {
                    more.push(Action::Delete(vec![s.id.clone()]));
                }
            };
            if mac {
                delete(ui);
            }
            let copy = ui.add(button(Kind::Quiet, "Duplicate")).clicked();
            if !mac {
                delete(ui);
            }
            if copy {
                more.push(Action::Duplicate(s.id.clone()));
            }
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if mac {
                rest(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    main(ui);
                    save_button(ui);
                });
            } else {
                save_button(ui);
                main(ui);
                rest(ui);
            }
        });
        actions.extend(more);
        if connect && s.host.trim().is_empty() && s.protocol != Protocol::CloudPc {
            (self.list.host_missing, self.list.focus_host) = (true, true);
        } else if connect {
            // Saved first, so that a remembered password has somewhere to live.
            self.save_session(s);
            actions.push(Action::Connect(s.clone()));
        } else if save {
            self.save_session(s);
        }
        if !cancel {
            return true;
        }
        let Some(old) = self.store.session(&s.id) else { return false };
        *s = old.clone();
        self.pw_buffer.zeroize();
        true
    }

    fn session_form(&mut self, ui: &mut egui::Ui, s: &mut Session) {
        let is_saved = self.store.sessions.iter().any(|x| x.id == s.id);
        let pw_key = secrets::session_key(&s.id);
        let has_pw = is_saved && self.has_password(&pw_key);
        let cloud = s.protocol == Protocol::CloudPc;
        let mac = theme::mac_skin();
        let folders = self.store.folder_names();
        let group = s.group.clone();
        let wrong = wrong(s);

        let mut f = Form::new(ui);
        let folder = |f: &mut Form, ui: &mut egui::Ui, s: &mut Session| f.field(ui, "Folder", false, |ui, w| theme::field_or_pick(ui, &mut s.group, "Folder", "e.g. Home, Office", &folders, w));
        let hint = if s.host.trim().is_empty() { "Empty: the host's name" } else { s.host.trim() }.to_string();
        f.field(ui, "Name", false, |ui, w| theme::Field::new(&mut s.name, "Name").hint(&hint).width(w).show(ui));
        if !mac {
            folder(&mut f, ui, s);
        }
        let before = s.protocol;
        f.field(ui, "Protocol", true, |ui, w| {
            let can = cfg!(any(windows, target_os = "macos")) || cloud;
            let options = [
                (Protocol::Rdp, "RDP", "Windows PCs", true),
                (Protocol::Vnc, "VNC", "Mac and Linux screens", true),
                (Protocol::Ssh, "SSH", "A terminal", true),
                (Protocol::CloudPc, "Windows 365", if can { "A Cloud PC from your work or school" } else { "Windows and Mac only for now" }, can),
            ];
            theme::choice(ui, "Protocol", &mut s.protocol, &options, w);
        });
        if before != s.protocol && s.port == before.default_port() {
            s.port = s.protocol.default_port();
        }
        if mac {
            folder(&mut f, ui, s);
        }
        if cloud {
            f.field(ui, "Sign-in", true, |ui, _| {
                theme::wrap(ui);
                theme::quiet(ui, "Opens Microsoft's Windows 365 page in a tab. You sign in there with your work account, as in Windows App.");
            });
            f.end(ui);
        } else {
            f.field(ui, "Host", false, |ui, w| {
                let empty = s.host.trim().is_empty();
                self.list.host_missing &= empty;
                let bad = if self.list.host_missing { Some("Needed to connect: the computer's name or IP address.") } else { wrong.as_deref().filter(|e| e.starts_with("The host name")) };
                let r = theme::Field::new(&mut s.host, "Host").hint("name or IP address").id(egui::Id::new("editor-host")).bad(bad.is_some()).width(w).show(ui);
                if std::mem::take(&mut self.list.focus_host) {
                    r.request_focus();
                }
                if r.lost_focus() {
                    split_address(s);
                }
                if let Some(bad) = bad {
                    theme::field_note(ui, bad, true);
                }
            });
            let mut port = u32::from(s.port);
            f.field(ui, "Port", false, |ui, w| theme::number(ui, &mut port, 1..=65535, "Port", "", if mac { 92.0 } else { w }));
            s.port = port as u16;
            self.login_fields(ui, &mut f, s, has_pw, &pw_key);
            f.end(ui);
        }
        // Another folder may have another login.
        if s.group != group && s.credential_id.is_none() && s.username.is_empty() && !has_pw && self.pw_buffer.is_empty() {
            s.folder_login = !cloud && self.store.folder_credential(s.group.trim()).is_some();
        }
        if let Some(e) = wrong.filter(|e| !cloud && !e.starts_with("The host name")) {
            ui.add_space(4.0);
            theme::field_note(ui, &format!("It can't connect like this: {e}."), true);
        }

        let name = if cloud { "Windows 365 options".to_string() } else { format!("{} options", s.protocol.label()) };
        if theme::fold(ui, &name) {
            ui.spacing_mut().item_spacing.y = 0.0;
            match s.protocol {
                Protocol::CloudPc => self.cloud_options(ui, s, is_saved),
                Protocol::Vnc => vnc_options(ui, s),
                Protocol::Ssh => {
                    self.key_box.show(ui, &secrets::session_ssh_key(&s.id), is_saved);
                    ssh_options(ui, s);
                }
                Protocol::Rdp => self.rdp_options(ui, s),
            }
            if is_saved && crate::known::can_forget(s, &self.store.settings) {
                theme::row(ui, "This computer's key", "How the app knows it is the right one.", 110.0, |ui| {
                    if theme::button(ui, Kind::Normal, "Forget…").on_hover_text("Forget this computer's key").clicked() {
                        self.list.ask = Some(list::Ask::Forget(s.id.clone(), false));
                    }
                });
            }
            ui.add_space(12.0);
        }
        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        theme::above(ui, "Notes");
        ui.add_space(4.0);
        theme::Field::new(&mut s.notes, "Notes").rows(3).show(ui);
    }

    fn login_fields(&mut self, ui: &mut egui::Ui, f: &mut Form, s: &mut Session, has_pw: bool, pw_key: &str) {
        const HERE: &str = "Enter below (this session only)";
        let same = self.store.folder_credential(s.group.trim()).map(|c| format!("Same as the folder ({})", c.name));
        let from_folder = s.folder_login && same.is_some();
        let current = match &same {
            Some(same) if from_folder => same.clone(),
            _ => s.credential_id.as_deref().and_then(|id| self.store.credential(id)).map_or(HERE.to_string(), |c| c.name.clone()),
        };
        f.field(ui, "Login", true, |ui, w| {
            theme::pick_box(ui, "Login", &current, w, |ui| {
                if let Some(same) = &same {
                    if theme::item(ui, from_folder, same).clicked() {
                        (s.folder_login, s.credential_id) = (true, None);
                    }
                }
                if theme::item(ui, !from_folder && s.credential_id.is_none(), HERE).clicked() {
                    (s.folder_login, s.credential_id) = (false, None);
                }
                for c in &self.store.credentials {
                    if theme::item(ui, !from_folder && s.credential_id.as_deref() == Some(&c.id), &c.name).clicked() {
                        (s.folder_login, s.credential_id) = (false, Some(c.id.clone()));
                    }
                }
            })
        });
        if from_folder || s.credential_id.is_some() {
            return;
        }
        let hint = if s.protocol == Protocol::Vnc { "Mac account (blank = VNC password)" } else { "user" };
        f.field(ui, "User name", false, |ui, w| theme::Field::new(&mut s.username, "User name").hint(hint).width(w).show(ui));
        if s.protocol == Protocol::Rdp && theme::mac_skin() {
            domain_field(ui, f, &mut s.domain);
        }
        self.password_field(ui, f, has_pw, pw_key);
        if s.protocol == Protocol::Rdp && !theme::mac_skin() {
            domain_field(ui, f, &mut s.domain);
        }
    }

    /// The password of a session or credential: empty keeps the saved one.
    fn password_field(&mut self, ui: &mut egui::Ui, f: &mut Form, has_pw: bool, key: &str) {
        f.field(ui, "Password", false, |ui, w| {
            ui.set_width(w);
            ui.horizontal(|ui| {
                ui.set_width(w);
                let forget = Button::new(Kind::Quiet, "Forget");
                let room = if has_pw { forget.wide(ui) + 8.0 } else { 0.0 };
                let hint = if has_pw { "Saved, type to replace" } else { "Not saved: you'll be asked" };
                theme::password(ui, &mut self.pw_buffer, "Password", hint, w - room, &mut self.show_pw);
                if has_pw && ui.add(forget).on_hover_text("Remove the saved password").clicked() && self.forget_password(key) {
                    self.info("Saved password removed.");
                }
            });
        });
    }

    fn cloud_options(&mut self, ui: &mut egui::Ui, s: &mut Session, is_saved: bool) {
        let o = &mut s.cloud;
        let allowed = !rustremote::policy::get().no_saved_passwords;
        #[cfg(any(windows, target_os = "macos"))]
        let able = crate::cloudpc::can_keep();
        #[cfg(not(any(windows, target_os = "macos")))]
        let able = false;
        let about = match (able, o.stay_signed_in) {
            (false, _) => "Needs macOS 14 or newer.".to_string(),
            (_, false) => "Off: you sign in each time, and nothing is kept on this computer.".into(),
            (_, true) if on_windows() => "Kept by Microsoft Edge for your Windows account, outside the encrypted vault.".into(),
            (_, true) => "Kept by macOS for your Mac account, outside the encrypted vault.".into(),
        };
        let r = ui.add_enabled_ui(allowed && able, |ui| theme::switch_row(ui, "Stay signed in on this computer", &about, &mut o.stay_signed_in)).inner;
        if !allowed {
            r.on_disabled_hover_text(MANAGED);
        }
        if on_windows() {
            ui.add_enabled_ui(allowed && o.stay_signed_in, |ui| theme::switch_row(ui, "Use my Windows account", "The work account you're signed in to Windows with.", &mut o.windows_account));
        } else {
            ui.add_space(8.0);
            theme::small(ui, "Passkeys, security keys, microphone, camera and file transfer don't work in this tab. Use Microsoft's Windows App for those.");
        }
        #[cfg(any(windows, target_os = "macos"))]
        if is_saved && crate::cloud_rules::has_profile(&s.id) {
            ui.add_space(8.0);
            if theme::button(ui, Kind::Normal, "Forget the sign-in").clicked() {
                match crate::cloudpc::forget(&s.id) {
                    Ok(done) => self.info(done),
                    Err(why) => self.error(why),
                }
            }
        }
        #[cfg(not(any(windows, target_os = "macos")))]
        let _ = is_saved;
    }

    fn rdp_options(&mut self, ui: &mut egui::Ui, s: &mut Session) {
        let win = on_windows();
        let r = &mut s.rdp;
        let slow = matches!(r.network, RdpNetwork::Cellular | RdpNetwork::VerySlow);
        let about = if slow { "Turns off wallpaper, themes, font smoothing and animations; maximum compression; longer timeouts." } else { "How fast the line is." };
        theme::row(ui, "Network", about, 300.0, |ui| {
            theme::pick_box(ui, "Network", r.network.label(), 300.0, |ui| {
                for n in RdpNetwork::ALL {
                    if theme::item(ui, r.network == n, n.label()).clicked() {
                        r.network = n;
                    }
                }
            });
        });
        theme::switch_row(ui, "Reconnect automatically", "If the connection drops.", &mut r.auto_reconnect);
        if win && self.store.settings.rdp_engine == RdpEngine::FreeRdp {
            theme::switch_row(ui, "H.264 graphics", "Far less data. Needs FreeRDP built with H.264.", &mut r.h264);
        }
        theme::switch_row(ui, "Full screen", "", &mut r.fullscreen);
        ui.add_enabled_ui(!win || !r.fullscreen, |ui| {
            theme::row(ui, if win { "Window size" } else { "Fixed size" }, "Width and height in pixels. Empty = automatic.", 190.0, |ui| {
                theme::number(ui, &mut r.height, 0..=8192, "Height", "auto", 82.0);
                theme::quiet(ui, "×");
                theme::number(ui, &mut r.width, 0..=8192, "Width", "auto", 82.0);
            });
        });
        theme::switch_row(ui, "Resize with the window", "The remote desktop follows the size of the window.", &mut r.dynamic_resolution);
        ui.add_enabled_ui(win, |ui| theme::switch_row(ui, "Use all monitors", if win { "" } else { ONLY_WINDOWS }, &mut r.multimon));
        theme::switch_row(ui, "Share clipboard", "", &mut r.clipboard);
        theme::switch_row(ui, "Play remote sound here", "", &mut r.sound);
        theme::switch_row(ui, "Admin session", "Connects to the console of a server.", &mut r.admin);
        if theme::switch_row(ui, "Only connect with a valid certificate", "PCs that signed their own are refused.", &mut r.strict_cert).changed() && r.strict_cert {
            r.ignore_cert = false;
        }
        ui.add_enabled_ui(!r.strict_cert, |ui| theme::switch_row(ui, "Ignore certificate errors", "Not recommended.", &mut r.ignore_cert));
        if !win {
            theme::switch_row(ui, "Allow PCs without Network Level Authentication", "Not recommended: such a PC gets your password before it has proved that it is the right one.", &mut r.allow_no_nla);
        }
        theme::row(ui, "RD Gateway", "Optional.", 300.0, |ui| theme::Field::new(&mut r.gateway, "RD Gateway").hint("gw.example.com").width(300.0).show(ui));
        // Company rules can refuse these, so what is filled in always shows.
        if win && (self.store.settings.rdp_engine == RdpEngine::FreeRdp || !r.extra_args.is_empty()) {
            theme::row(ui, "Extra FreeRDP arguments", "Only used when RDP opens with FreeRDP (Settings).", 300.0, |ui| theme::Field::new(&mut r.extra_args, "Extra FreeRDP arguments").hint("e.g. /drive:share,C:\\Share").width(300.0).show(ui));
        }
    }

    /// Removes a saved password. If that fails, says so: it is still there.
    fn forget_password(&mut self, key: &str) -> bool {
        self.pw_cache.remove(key);
        let r = secrets::delete(key);
        if let Err(e) = &r {
            self.error(format!("The saved password couldn't be removed, so it is still there: {e:#}"));
        }
        r.is_ok()
    }

    /// Saves the typed password, if any. On failure says why, so that the
    /// other fields can still be saved.
    fn save_password(&mut self, key: String) -> Option<String> {
        if self.pw_buffer.is_empty() {
            return None;
        }
        if let Err(e) = secrets::set(&key, &self.pw_buffer) {
            return Some(format!("Password not saved: {e:#}"));
        }
        self.pw_cache.insert(key, true);
        self.pw_buffer.zeroize();
        None
    }

    /// What isn't filled in gets what it stands for.
    fn tidy(&self, s: &mut Session) {
        s.host = s.host.trim().to_string();
        s.group = s.group.trim().to_string();
        if s.name.trim().is_empty() {
            s.name = match s.protocol {
                Protocol::CloudPc => "Windows 365".into(),
                _ if s.host.is_empty() => "New session".into(),
                _ => s.host.clone(),
            };
        }
        s.folder_login &= self.store.folder_credential(&s.group).is_some();
    }

    fn save_session(&mut self, s: &mut Session) {
        split_address(s);
        self.tidy(s);
        let failed = if self.store.login_of(s).is_none() {
            self.save_password(secrets::session_key(&s.id))
        } else {
            self.pw_buffer.zeroize(); // a shared login is used instead
            None
        };
        match self.store.sessions.iter_mut().find(|x| x.id == s.id) {
            Some(existing) => *existing = s.clone(),
            None => self.store.sessions.push(s.clone()),
        }
        if self.save_store() {
            match failed {
                Some(e) => self.error(e),
                None => self.info(format!("Saved \"{}\"", s.name)),
            }
        }
    }

    fn save_credential(&mut self, c: &Credential) {
        self.drop_linked_password(c);
        let failed = self.save_password(secrets::credential_key(&c.id));
        match self.store.credentials.iter_mut().find(|x| x.id == c.id) {
            Some(existing) => *existing = c.clone(),
            None => self.store.credentials.push(c.clone()),
        }
        if self.save_store() {
            match failed {
                Some(e) => self.error(e),
                None => self.info(format!("Saved login \"{}\"", c.name)),
            }
        }
    }

    fn credential_editor(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(mut c) = self.edit_cred.take() else {
            page(ui, |ui| theme::quiet(ui, "That login is gone."));
            return;
        };
        let old = self.store.credential(&c.id);
        let is_saved = old.is_some();
        let changed = old.is_none_or(|o| json(o) != json(&c)) || !self.pw_buffer.is_empty();
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save_credential(&c);
        }
        let mut deleted = false;
        let mut cancelled = false;
        if theme::mac_skin() {
            egui::TopBottomPanel::bottom("editor-actions").show_separator_line(false).frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 8, bottom: 14 })).show_inside(ui, |ui| {
                theme::column(ui, theme::of(ui.ctx()).column(), 28.0, |ui| (deleted, cancelled) = self.credential_actions(ui, &c, is_saved, changed, actions));
            });
        }
        egui::ScrollArea::vertical().id_salt(("credential", &c.id)).auto_shrink(false).show(ui, |ui| {
            page(ui, |ui| {
                ui.add_space(if theme::mac_skin() { 6.0 } else { 22.0 });
                theme::title(ui, if !is_saved { "New login" } else if c.name.trim().is_empty() { "Login without a name" } else { c.name.trim() });
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    theme::quiet(ui, "A saved login you can use for many sessions.");
                    if is_saved && changed {
                        ui.add_space(8.0);
                        theme::unsaved(ui).on_hover_text(format!("Saved by itself when you pick something else, or press {}+S", mod_key()));
                    }
                });
                if !theme::mac_skin() {
                    ui.add_space(12.0);
                    (deleted, cancelled) = self.credential_actions(ui, &c, is_saved, changed, actions);
                }
                ui.add_space(if theme::mac_skin() { 14.0 } else { 24.0 });
                let key = secrets::credential_key(&c.id);
                let has_pw = is_saved && self.has_password(&key);
                let mut f = Form::new(ui);
                f.field(ui, "Name", false, |ui, w| theme::Field::new(&mut c.name, "Name").width(w).show(ui));
                f.field(ui, "User name", false, |ui, w| theme::Field::new(&mut c.username, "User name").width(w).show(ui));
                if c.link.is_none() {
                    self.password_field(ui, &mut f, has_pw, &key);
                }
                f.field(ui, "Domain", false, |ui, w| theme::Field::new(&mut c.domain, "Domain").hint("optional (RDP)").width(w).show(ui));
                f.end(ui);
                if theme::fold(ui, "SSH key") {
                    self.key_box.show(ui, &secrets::credential_ssh_key(&c.id), is_saved);
                }
                let users: Vec<&str> = self.store.sessions.iter().filter(|s| self.store.login_of(s).is_some_and(|l| l.id == c.id)).map(|s| s.name.as_str()).collect();
                if !users.is_empty() {
                    ui.add_space(10.0);
                    theme::wrap(ui);
                    theme::quiet(ui, format!("Used by: {}", users.join(", ")));
                }
                self.credential_link(ui, &mut c);
            });
        });
        if deleted || cancelled {
            self.pw_buffer.zeroize(); // nothing left to save
            if cancelled {
                self.selection = Selection::None;
            }
        } else {
            self.edit_cred = Some(c);
        }
    }

    /// Returns whether it was deleted, and whether a new one was given up.
    fn credential_actions(&mut self, ui: &mut egui::Ui, c: &Credential, is_saved: bool, changed: bool, actions: &mut Vec<Action>) -> (bool, bool) {
        let mac = theme::mac_skin();
        let tall = if mac { 36.0 } else { 32.0 };
        let (mut save, mut other) = (false, false);
        let sure = self.confirm_delete;
        let (kind, text) = match (is_saved, sure) {
            (false, _) => (Kind::Quiet, "Cancel"),
            (true, true) => (Kind::Danger, "Click again to delete"),
            (true, false) => (if mac { Kind::Danger } else { Kind::Quiet }, "Delete"),
        };
        let main = Button::new(Kind::Main, "Save").min(96.0, tall);
        let second = Button::new(kind, text).min(0.0, tall);
        ui.horizontal(|ui| {
            if mac {
                other = ui.add(second).clicked();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| save = ui.add_enabled(changed, main).clicked());
            } else {
                save = ui.add_enabled(changed, main).clicked();
                other = ui.add(second).clicked();
            }
        });
        if save {
            self.save_credential(c);
        }
        if !other || !is_saved {
            return (false, other);
        }
        self.confirm_delete = true;
        if !sure {
            return (false, false);
        }
        let key = secrets::credential_key(&c.id);
        if !self.forget_password(&key) || !self.forget_password(&secrets::credential_ssh_key(&c.id)) {
            return (false, false);
        }
        // Or "Remember password" would save it for a credential that is gone.
        if self.prompt.as_ref().is_some_and(|p| p.remember_key.as_deref() == Some(&key)) {
            self.prompt = None;
        }
        audit::log("credential.deleted", &format!("credential={}", c.id));
        self.store.credentials.retain(|x| x.id != c.id);
        for s in &mut self.store.sessions {
            if s.credential_id.as_deref() == Some(&c.id) {
                s.credential_id = None;
            }
        }
        for f in &mut self.store.folders {
            if f.credential_id.as_deref() == Some(&c.id) {
                f.credential_id = None;
            }
        }
        if self.save_store() {
            self.info(format!("Deleted login \"{}\"", c.name));
        }
        actions.push(Action::Select(Selection::None));
        (true, false)
    }

    fn settings_editor(&mut self, ui: &mut egui::Ui) {
        ui.add_space(if theme::mac_skin() { 6.0 } else { 22.0 });
        theme::title(ui, "Settings");
        ui.spacing_mut().item_spacing.y = 0.0;

        theme::section(ui, "Appearance");
        let mut look = self.look;
        theme::row(ui, "Light or dark", "", 300.0, |ui| {
            theme::pick_box(ui, "Light or dark", look.label(), 300.0, |ui| {
                for l in Look::ALL {
                    if theme::item(ui, look == l, l.label()).clicked() {
                        look = l;
                    }
                }
            });
        });
        theme::line(ui);
        ui.add_enabled_ui(on_windows(), |ui| {
            let about = if on_windows() { "Pictures, recordings and shared screens don't show the app's windows, yours included." } else { ONLY_WINDOWS };
            theme::switch_row(ui, "Hide from screenshots and screen sharing", about, &mut self.edit_settings.hide_from_capture);
        });
        theme::line(ui);
        if look != self.look {
            self.look = look;
            look.apply(ui.ctx());
            if let Err(e) = look.save() {
                self.error(format!("Couldn't save this: {e}"));
            }
        }

        self.engine_settings(ui);
        self.managers_settings(ui);
        vault_ui::settings_section(ui);
        self.transfer.buttons(ui);
        self.sync.section(ui, &self.store, &self.tailscale);

        ui.add_space(10.0);
        if theme::fold(ui, "Credits") {
            theme::wrap(ui);
            theme::small(ui, include_str!("../../../THIRD-PARTY.md"));
        }
        self.save_settings(ui.ctx());
    }

    /// Settings save themselves; a path once it is typed.
    fn save_settings(&mut self, ctx: &egui::Context) {
        let same = |a: &Settings, b: &Settings| serde_json::to_string(a).ok() == serde_json::to_string(b).ok();
        if same(&self.edit_settings, &self.store.settings) || ctx.memory(|m| m.has_focus(path_field()) || crate::pw_ui::path_fields().iter().any(|f| m.has_focus(*f))) {
            return;
        }
        let old = std::mem::replace(&mut self.store.settings, self.edit_settings.clone());
        if self.save_store() {
            audit::log("settings.saved", "");
            self.managers_changed(&old);
        }
    }

    /// Sessions can also open in the windows of other programs, on Windows.
    fn engine_settings(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Sessions");
        theme::switch_row(ui, "Double-click ends the session on screen", "In the list. One that isn't on screen comes to the front instead.", &mut self.edit_settings.double_click_ends);
        theme::line(ui);
        if !on_windows() {
            ui.add_enabled_ui(false, |ui| theme::switch_row(ui, "Tabs in this window", "Always on here: only Windows can open sessions in other programs. To give one its own window, right-click its tab.", &mut true));
            theme::line(ui);
            return;
        }
        theme::switch_row(ui, "Tabs in this window", "Off: in separate windows. Live video and Windows 365 always open in a tab.", &mut self.edit_settings.open_in_tabs);
        theme::line(ui);
        let windows = self.edit_settings.rdp_engine == RdpEngine::Windows;
        let mstsc = crate::winrdp::mstsc_path();
        let about = match (&mstsc, windows) {
            (_, false) => "Used when sessions open in separate windows.",
            (Some(_), _) => "Built in and recommended. Best on slow lines.",
            (None, _) => "mstsc.exe wasn't found on this computer.",
        };
        theme::row(ui, "RDP app for separate windows", about, 300.0, |ui| {
            let names = [(RdpEngine::Windows, "Windows Remote Desktop"), (RdpEngine::FreeRdp, "FreeRDP 3")];
            theme::pick_box(ui, "RDP app for separate windows", names[usize::from(!windows)].1, 300.0, |ui| {
                for (e, name) in names {
                    if theme::item(ui, self.edit_settings.rdp_engine == e, name).clicked() {
                        self.edit_settings.rdp_engine = e;
                    }
                }
            })
            .on_hover_text(mstsc.filter(|_| windows).map_or(String::new(), |p| p.display().to_string()));
        });
        theme::line(ui);
        if self.edit_settings.rdp_engine == RdpEngine::FreeRdp {
            self.freerdp_settings(ui);
        }
    }

    fn freerdp_settings(&mut self, ui: &mut egui::Ui) {
        let key = self.edit_settings.freerdp_path.clone();
        if self.freerdp_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            self.freerdp_cache = Some((key, launch::find_freerdp(&self.edit_settings)));
        }
        let found = self.freerdp_cache.as_ref().and_then(|(_, p)| p.clone());
        let about = found.as_ref().map_or("Not found yet.".into(), |p| format!("Using {}", p.display()));
        theme::row(ui, "Path to wfreerdp.exe", &about, 300.0, |ui| theme::Field::new(&mut self.edit_settings.freerdp_path, "Path to wfreerdp.exe").hint("Empty = found by itself").id(path_field()).width(300.0).show(ui));
        if found.is_none() {
            theme::warn(ui, "Install FreeRDP 3 (wfreerdp.exe or sdl3-freerdp.exe), then put it on PATH, next to rustremote.exe, or enter its full path above.");
            ui.add_space(8.0);
        }
        theme::line(ui);
        theme::switch_row(
            ui,
            "Keep the password off the command line",
            "Passes the options through stdin (/args-from:stdin). Turn this off only if your FreeRDP is older than version 3; it then asks for the password itself.",
            &mut self.edit_settings.rdp_args_via_stdin,
        );
        theme::line(ui);
    }

    fn login_prompt(&mut self, ctx: &egui::Context) {
        let Some(p) = self.prompt.as_mut() else { return };
        let title = format!("Log in to {}", p.session.name);
        let (waiting, mut skip) = (self.queue.len(), false);
        let (go, cancel) = theme::dialog(ctx, &title, 340.0, |ui| {
            theme::quiet(ui, address(&p.session));
            if p.refused {
                theme::wrap(ui);
                theme::field_note(ui, "The last user name or password was not accepted.", true);
            }
            let hint = match p.session.protocol {
                Protocol::Vnc if p.session.vnc.live && hp::SUPPORTED => "Mac account (needed for live video)",
                Protocol::Vnc => "Mac account (blank = VNC password)",
                _ => "",
            };
            theme::above(ui, "User name");
            let user = theme::Field::new(&mut p.username, "User name").hint(hint).show(ui);
            // The first thing that is missing.
            let user_first = p.username.is_empty() && !p.focus_requested && (p.session.protocol != Protocol::Vnc || (p.session.vnc.live && hp::SUPPORTED));
            if user_first {
                user.request_focus();
                p.focus_requested = true;
            }
            if p.session.protocol == Protocol::Rdp {
                theme::above(ui, "Domain");
                theme::Field::new(&mut p.domain, "Domain").hint("optional").show(ui);
            }
            theme::above(ui, "Password");
            let r = theme::password(ui, &mut p.password, "Password", "", f32::INFINITY, &mut p.show);
            if !std::mem::replace(&mut p.focus_requested, true) {
                r.request_focus();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if p.remember_key.is_some() && !rustremote::policy::get().no_saved_passwords {
                ui.add_space(4.0);
                if p.keep_key(&self.store).is_some() {
                    theme::check(ui, &mut p.remember, "Remember password").on_hover_text("Saved in the encrypted vault");
                } else {
                    theme::quiet(ui, "Not saved: the saved login has another user name.");
                }
            }
            if p.others > 0 && !p.remember {
                theme::check(ui, &mut p.share, &format!("Use it for the other {} waiting with this login too", p.others));
            }
            if waiting > 0 {
                ui.add_space(4.0);
                theme::small(ui, format!("{waiting} more to connect. Cancel stops them too."));
                skip = ui.add(Button::new(Kind::Link, "Skip this one").min(0.0, 20.0)).clicked();
            }
            ui.add_space(8.0);
            let (go, cancel) = theme::answers(ui, "Connect", true);
            (go || enter, cancel)
        });
        if skip {
            self.prompt = None;
        } else if cancel {
            self.prompt = None;
            self.queue.clear();
        } else if go {
            let mut p = self.prompt.take().unwrap();
            // A shared password isn't kept under another name (`keep_key`).
            if let (true, Some(key)) = (p.others > 0 && p.share && !p.remember, p.remember_key.clone()) {
                self.list.typed.insert(key, (p.username.clone(), p.domain.clone(), p.password.clone().into()));
            }
            let failed = self.keep_password(&p);
            if self.credential_for(&p.session).is_none() && p.username != p.session.username {
                self.remember_username(&p.session.id, &p.username, &p.domain);
            }
            let creds = ResolvedCreds {
                username: std::mem::take(&mut p.username),
                domain: std::mem::take(&mut p.domain),
                password: std::mem::take(&mut p.password),
            };
            self.launch(&p.session, creds);
            if let Some(e) = failed.filter(|_| !self.status.1) {
                self.error(e); // not hidden by "Opened ..."
            }
        }
    }

    /// Keeps the typed password if that was asked for. Returns what went wrong.
    fn keep_password(&mut self, p: &LoginPrompt) -> Option<String> {
        let key = p.keep_key(&self.store).filter(|_| p.remember)?;
        match secrets::set(key, &p.password) {
            Ok(()) => {
                self.pw_cache.insert(key.clone(), true);
                None
            }
            Err(e) => Some(format!("The password wasn't saved: {e:#}")),
        }
    }

    /// Keeps a typed username for next time on saved, non-shared sessions.
    fn remember_username(&mut self, id: &str, username: &str, domain: &str) {
        let Some(s) = self.store.sessions.iter_mut().find(|s| s.id == id) else { return };
        s.username = username.to_string();
        s.domain = domain.to_string();
        // Or the open editor would save the old name back.
        if let Some(e) = self.edit_session.as_mut().filter(|e| e.id == id) {
            e.username = username.to_string();
            e.domain = domain.to_string();
        }
        self.save_store();
    }

    /// Ends the separate-window connections that have finished and removes
    /// their temporary passwords and files.
    fn poll_connections(&mut self) {
        for c in &mut self.connections {
            c.poll();
        }
    }

    /// On exit: also remove the temporary passwords of connections still open.
    fn cleanup_connections(&mut self) {
        self.poll_connections();
        launch::APP_EXITING.store(true, std::sync::atomic::Ordering::Relaxed);
        for c in &mut self.connections {
            if let Some(f) = c.on_exit.take() {
                f();
            }
        }
    }

    fn apply(&mut self, a: Action) {
        match a {
            Action::Select(sel) => {
                self.active_tab = None;
                self.select(sel);
            }
            Action::Edit(id) => {
                self.active_tab = None;
                self.select(Selection::Session(id));
            }
            Action::Connect(s) => self.connect(s),
            Action::End(id) => self.end(id),
            Action::Disconnect(ids) => self.disconnect_all(&ids),
            Action::Reconnect(id) => {
                if let Some(i) = self.tab_of(&id) {
                    self.again(i);
                }
            }
            Action::ConnectAs(s) => match self.tab_of(&s.id) {
                Some(i) => self.reconnect_tab(i, true),
                None => {
                    self.list.with.remove(&s.id);
                    self.connect_with(s, true);
                }
            },
            Action::ConnectWith(s, credential) => self.connect_as(s, credential),
            Action::Show(id) => {
                self.autosave();
                if let Some(i) = self.tab_of(&id) {
                    self.front(i);
                }
            }
            Action::Move(ids, group) => self.move_sessions(&ids, &group),
            Action::ConnectMany(ids) => self.connect_many(ids, false),
            Action::Rename(row) => self.start_rename(row),
            Action::Renamed(r) => self.renamed(r),
            Action::NewFolder(ids) => self.new_folder(&ids),
            Action::DeleteFolder(name) => self.delete_folder(&name),
            Action::Fold(name, closed) => self.fold(&name, closed),
            Action::FolderLogin(name, credential) => self.folder_login(&name, credential, false),
            Action::FolderLoginAll(name) => self.folder_login(&name, None, true),
            Action::Lock => {
                self.autosave();
                crate::vault_ui::lock_by_user();
            }
            Action::ForgetKey(id) => self.list.ask = Some(list::Ask::Forget(id, false)),
            Action::Favorite(ids, on) => self.favorite(&ids, on),
            Action::Undo => self.undo(),
            Action::AskDeleteCredential(id) => {
                self.active_tab = None;
                self.select(Selection::Credential(id));
                self.confirm_delete = true;
            }
            Action::NewSession(_) | Action::EditNew(_) => {
                self.autosave();
                let s = match a {
                    Action::EditNew(s) => s,
                    Action::NewSession(group) => {
                        let group = group.unwrap_or_default();
                        let folder_login = self.store.folder_credential(&group).is_some();
                        Session { name: String::new(), group, folder_login, ..Session::default() }
                    }
                    _ => unreachable!(),
                };
                // Nothing typed yet: leaving it keeps nothing.
                self.list.blank = s.host.is_empty().then(|| json(&s));
                self.list.focus_host = s.host.is_empty();
                self.list.host_missing = false;
                self.list.marked.clear();
                self.active_tab = None;
                self.selection = Selection::Session(s.id.clone());
                self.edit_session = Some(s);
                self.edit_cred = None;
                self.pw_buffer.zeroize();
                self.confirm_delete = false;
            }
            Action::NewCredential => {
                self.autosave();
                self.active_tab = None;
                let c = Credential::default();
                self.selection = Selection::Credential(c.id.clone());
                self.edit_cred = Some(c);
                self.edit_session = None;
                self.pw_buffer.zeroize();
                self.confirm_delete = false;
            }
            Action::Duplicate(id) => self.duplicate(&id),
            Action::Delete(ids) => self.delete_sessions(ids, false),
        }
    }

    fn log_window(&mut self, ctx: &egui::Context) {
        let Some(i) = self.log_view else { return };
        let Some(c) = self.connections.get(i) else {
            self.log_view = None;
            return;
        };
        let lines = c.log.lock().map(|l| l.clone()).unwrap_or_default();
        if !log_lines(ctx, &c.name, &lines) {
            self.log_view = None;
        }
    }
}

/// Did it end because the user name or password was wrong?
fn login_refused(why: &str) -> bool {
    const SIGNS: [&str; 6] = ["did not accept the user name or password", "doesn't know this user name", "wants the password typed again", "did not accept the login", "authentication failed", "A user name and password are needed"];
    why.contains(hp::REJECTED) || SIGNS.iter().any(|s| why.contains(s))
}

/// Why this session couldn't connect as it is, apart from what is missing.
fn wrong(s: &Session) -> Option<String> {
    let mut s = s.clone();
    s.host = s.host.trim().to_string();
    let creds = ResolvedCreds { username: s.username.clone(), domain: s.domain.clone(), password: String::new() };
    launch::validate(&s, &creds).err().map(|e| e.to_string())
}

/// "ssh://me@host:2222" typed or pasted as the host fills the other fields too.
fn split_address(s: &mut Session) {
    let Some(t) = Typed::parse(&s.host).filter(|t| s.protocol != Protocol::CloudPc && (t.protocol.is_some() || t.port.is_some() || !t.user.is_empty())) else { return };
    if let Some(p) = t.protocol.filter(|p| *p != s.protocol) {
        if s.port == s.protocol.default_port() {
            s.port = p.default_port();
        }
        s.protocol = p;
    }
    s.port = t.port.unwrap_or(s.port);
    s.host = t.host;
    if s.username.is_empty() {
        s.username = t.user;
    }
}

/// The text box for the path of FreeRDP.
fn path_field() -> egui::Id {
    egui::Id::new("freerdp-path")
}

impl eframe::App for App {
    #[cfg(target_os = "macos")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        mac_app::edit_menu(ctx, raw);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        #[cfg(target_os = "macos")]
        mac_app::remember_window();
        #[cfg(windows)]
        crate::place::remember();
        if self.gate.is_unlocked() {
            self.autosave();
        }
        self.cleanup_connections();
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        {
            // At most 250 redraws a second, however fast the mouse reports.
            std::thread::sleep(Duration::from_millis(4).saturating_sub(self.last_frame.elapsed()));
            self.last_frame = std::time::Instant::now();
        }
        #[cfg(target_os = "macos")]
        if !self.focus_mode {
            crate::macwindow::place_buttons(frame);
        }
        #[cfg(windows)]
        if crate::place::follow(self.parent_hwnd, ctx.input(|i| i.viewport().fullscreen) == Some(true)) {
            ctx.request_repaint();
        }
        self.draw(ctx, Some(frame));
    }
}

impl App {
    /// One picture of the window. Without `frame` there is no real window.
    fn draw(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>) {
        if let Some(ago) = own_windows::last_used() {
            self.gate.active_ago(ago);
        }
        if self.gate.tick(ctx) {
            self.wipe();
            // Text boxes keep undo history, which may hold passwords.
            ctx.data_mut(|d| d.clear());
        }
        if let Some(s) = self.gate.poll(ctx) {
            self.edit_settings = s.settings.clone();
            self.store = s;
            self.pw_cache.clear();
            if let Some(n) = crate::vault_ui::take_notice() {
                self.error(n);
            }
        }
        // Also when locked: this computer may pass on changes for others.
        if let Some(s) = self.sync.tick(ctx, self.gate.is_unlocked()) {
            self.take_synced(s);
        }
        // Every frame, also when locked or the list isn't on screen.
        self.poll_connections();
        if self.connections.iter().any(|c| matches!(c.status, Status::Running)) {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        for t in &mut self.tabs {
            let now = match t.inner.status() {
                // For SSH: logged in, or running if ssh was told not to say so.
                TabStatus::Connected if t.session.protocol == Protocol::Ssh => "session.ssh_running",
                TabStatus::Connected => "session.connected",
                TabStatus::Reconnecting(_) => "session.link_lost",
                TabStatus::Closed(Some(_)) => "session.failed",
                TabStatus::Closed(None) => "session.ended",
                TabStatus::Connecting => "",
            };
            if now != t.logged {
                t.logged = now;
                if !now.is_empty() {
                    audit::log(now, &format!("session={}", t.session.id));
                }
            }
        }
        self.menu_open = false;
        self.own_windows(ctx);
        #[cfg(windows)]
        {
            self.app_keys(ctx);
            if !self.focus_mode && ctx.input(|i| i.viewport().fullscreen) == Some(false) {
                full_screen::refit(self.parent_hwnd);
            }
            if self.gate.is_unlocked() {
                crate::wincover::leave_out(self.store.settings.hide_from_capture);
            }
            crate::wincover::set(self.parent_hwnd, !crate::vault::is_unlocked(), theme::of(ctx).locked);
        }
        #[cfg(target_os = "macos")]
        self.mac_frame(ctx);
        #[cfg(not(target_os = "macos"))]
        self.quit_asked(ctx);
        if !self.gate.is_unlocked() {
            // Keep native session windows (RDP) from covering the lock screen.
            for t in &mut self.tabs {
                t.inner.hidden();
            }
            if !self.focus_mode {
                if !theme::mac_skin() {
                    self.title_strip(ctx, true);
                }
                self.toolbar(ctx, &mut Vec::new(), true);
            }
            self.gate.draw(ctx, !self.tabs.is_empty());
            #[cfg(windows)]
            self.place_title(ctx, self.asks_to_quit);
            #[cfg(not(target_os = "macos"))]
            self.quit_question(ctx);
            return;
        }
        let mut actions = Vec::new();
        let asking = self.asking();
        let pressed = |m: egui::Modifiers, k: egui::Key| !asking && ctx.input_mut(|i| i.consume_key(m, k));
        if self.active_tab.is_none() {
            // Shortcuts on the Home screen (in a session, keys go to the computer).
            // On the Mac the menu bar has these three. Shift+N before N.
            let more = [(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::N, Action::NewCredential), (egui::Modifiers::COMMAND, egui::Key::L, Action::Lock), (egui::Modifiers::COMMAND, egui::Key::Comma, Action::Select(Selection::Settings))];
            actions.extend(more.into_iter().filter_map(|(m, k, a)| pressed(m, k).then_some(a)));
            if pressed(egui::Modifiers::COMMAND, egui::Key::N) {
                actions.push(Action::NewSession(None));
            }
            if pressed(egui::Modifiers::COMMAND, egui::Key::F) {
                self.show_tree = true;
                ctx.memory_mut(|m| m.request_focus(egui::Id::new("session-search")));
            }
            self.quick_asked = pressed(egui::Modifiers::COMMAND, egui::Key::K);
            // In a text box these belong to the text.
            let typing = ctx.memory(|m| m.focused()).is_some_and(|id| egui::TextEdit::load_state(ctx, id).is_some());
            if !typing && self.list.undo.is_some() && pressed(egui::Modifiers::COMMAND, egui::Key::Z) {
                actions.push(Action::Undo);
            }
        } else {
            // The way back from a session that takes every key.
            let (m, k) = if cfg!(target_os = "macos") { (egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Escape) } else { (egui::Modifiers::CTRL | egui::Modifiers::ALT, egui::Key::Home) };
            if pressed(m, k) {
                self.go_home(ctx);
            }
        }
        if !self.focus_mode {
            if theme::mac_skin() {
                // The list goes up to the top of the window, the toolbar beside it.
                if self.show_tree {
                    self.side_panel(ctx, &mut actions);
                }
                self.toolbar(ctx, &mut actions, false);
            } else {
                self.title_strip(ctx, false);
                self.toolbar(ctx, &mut actions, false);
                if self.show_tree {
                    self.side_panel(ctx, &mut actions);
                }
            }
            if self.active_tab.is_none() && !self.connections.is_empty() {
                self.bottom_panel(ctx);
            }
        }
        self.fill_shortcut(ctx);
        let keys = self.logins.hold_keys(ctx);
        self.central(ctx, &mut actions);
        logins::Logins::give_keys(ctx, keys);
        self.login_prompt(ctx);
        self.ask_window(ctx);
        self.login_windows(ctx, frame);
        self.log_window(ctx);
        self.tab_log_window(ctx);
        if let Some(msg) = self.transfer.show(ctx, frame) {
            if let Some(s) = crate::vault::with(|v| v.store().clone()) {
                self.reload(s);
            }
            self.info(msg);
        }
        #[cfg(windows)]
        self.place_title(ctx, self.covered(ctx));

        for a in actions {
            self.apply(a);
        }

        // "Connect all": the next one once no login prompt is waiting.
        if self.prompt.is_none() && !self.logins.is_open() && self.connect_queued() {
            ctx.request_repaint();
        }
        if self.prompt.is_none() && self.queue.is_empty() {
            self.list.typed.clear();
        }
        // Also while the message isn't on screen: it may hold passwords.
        if self.list.undo.is_some() && self.status_at.elapsed() > NEWS_UNDO {
            self.list.undo = None;
        }
        #[cfg(not(target_os = "macos"))]
        self.quit_question(ctx);
        #[cfg(target_os = "macos")]
        self.mac_menu_state(ctx); // a session may have come to the front
        // The vault can lock while the window isn't being drawn.
        crate::vault::with(|v| v.set_draft(self.draft()));

        // Keep connection status/timers fresh.
        if !self.connections.is_empty() || !self.tabs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

#[cfg(all(test, windows))]
#[path = "speed_tests.rs"]
mod speed_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_video_never_opens_in_the_unencrypted_window() {
        let vnc = |live| Session { protocol: Protocol::Vnc, vnc: store::VncOptions { live, ..Default::default() }, ..Session::default() };
        assert!(needs_tab(&vnc(true)));
        assert_eq!(needs_tab(&vnc(false)), !cfg!(windows));
    }
    use crate::vault::{self, KdfParams, Vault};

    const CHILD: &str = "RUSTREMOTE_APP_TEST";

    struct FakeTab;
    impl TabSession for FakeTab {
        fn ui(&mut self, _: &mut egui::Ui, _: &TabHost) {}
        fn status(&self) -> TabStatus {
            TabStatus::Closed(None)
        }
        fn disconnect(&mut self) {}
    }

    /// The vault and the data folder are global to the process, so these
    /// scenarios run in one of their own, away from the other tests.
    #[test]
    fn editor_and_tabs() {
        let dir = std::env::temp_dir().join(format!("rr-app-{}", store::new_id()));
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "app::tests::scenarios", "--ignored", "--nocapture"])
            .env("RUSTREMOTE_DATA_DIR", &dir)
            .env(CHILD, "1")
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
    }

    fn saved<'a>(app: &'a App, id: &str) -> &'a Session {
        app.store.sessions.iter().find(|s| s.id == id).unwrap()
    }

    fn open_fake_tab(app: &mut App, s: &Session, host: &str) {
        let session = Session { host: host.into(), ..s.clone() };
        app.tabs.push(OpenTab { session, inner: Box::new(FakeTab), logged: "", saved_host: s.host.clone() });
    }

    #[test]
    fn quick_connect_addresses() {
        for (text, host, port) in [
            (" pc ", "pc", 22),
            ("pc:2022", "pc", 2022),
            ("fe80::1", "fe80::1", 22),
            ("[fe80::1]", "fe80::1", 22),
            ("[fe80::1]:2022", "fe80::1", 2022),
            ("pc:0", "pc:0", 22),
        ] {
            assert_eq!(host_port(text, 22), (host.to_string(), port), "{text}");
        }
        assert!(is_tailscale("100.64.0.1") && is_tailscale("100.127.9.9"));
        assert!(!is_tailscale("100.128.0.1") && !is_tailscale("10.0.0.1") && !is_tailscale("pc"));
    }

    #[test]
    #[ignore]
    fn scenarios() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        let dir = store::data_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let password = format!("{}-uncommon-walrus", store::new_id());
        vault::install(Vault::create(&dir, &password, KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap());
        let mut app = App::with_window(egui::Context::default(), 0);
        let s = Session { name: "a".into(), host: "old-host".into(), ..Session::default() };
        let id = s.id.clone();
        app.store.sessions.push(s.clone());
        assert!(app.save_store());
        let edit = |app: &mut App, f: &dyn Fn(&mut Session)| {
            app.select(Selection::Session(id.clone()));
            f(app.edit_session.as_mut().unwrap());
        };

        // Connecting uses what is in the editor, and saves it.
        edit(&mut app, &|e| e.host = "new-host".into());
        app.connect(s.clone());
        assert_eq!(app.prompt.take().unwrap().session.host, "new-host");
        assert_eq!(saved(&app, &id).host, "new-host");

        // A Tailscale address is kept.
        edit(&mut app, &|e| e.notes = "n".into());
        app.connect(Session { host: "100.64.0.1".into(), ..saved(&app, &id).clone() });
        let p = app.prompt.take().unwrap();
        assert_eq!((p.session.host.as_str(), p.session.notes.as_str()), ("100.64.0.1", "n"));

        // Reconnecting a tab takes the saved settings, not the tab's old copy.
        app.select(Selection::None);
        let before = saved(&app, &id).clone();
        open_fake_tab(&mut app, &before, "new-host");
        app.store.sessions[0].username = "bob".into();
        app.store.sessions[0].host = "third-host".into();
        app.reconnect_tab(0, false);
        let p = app.prompt.take().unwrap();
        assert_eq!((p.session.host.as_str(), p.session.username.as_str()), ("third-host", "bob"));
        app.close_tab(0);
        let before = saved(&app, &id).clone();
        open_fake_tab(&mut app, &before, "100.64.0.1");
        app.reconnect_tab(0, false);
        assert_eq!(app.prompt.take().unwrap().session.host, "100.64.0.1");

        // A username typed at the login prompt survives the open editor.
        edit(&mut app, &|_| {});
        app.remember_username(&id, "carol", "corp");
        app.select(Selection::None);
        assert_eq!(saved(&app, &id).username, "carol");

        // "New login" keeps unsaved session edits.
        edit(&mut app, &|e| e.notes = "kept".into());
        app.apply(Action::NewCredential);
        assert_eq!(saved(&app, &id).notes, "kept");

        // An untouched new credential isn't saved; edits are.
        app.select(Selection::None);
        assert!(app.store.credentials.is_empty());
        app.apply(Action::NewCredential);
        app.edit_cred.as_mut().unwrap().username = "dan".into();
        app.select(Selection::None);
        let cred = app.store.credentials[0].id.clone();
        app.select(Selection::Credential(cred.clone()));
        app.edit_cred.as_mut().unwrap().domain = "corp".into();
        app.pw_buffer = "secret".into();
        app.apply(Action::NewSession(None));
        assert_eq!(app.store.credentials[0].domain, "corp");
        assert_eq!(secrets::get(&secrets::credential_key(&cred)).as_deref(), Some("secret"));

        // A shared login only takes a new password for its own name.
        app.selection = Selection::None;
        app.edit_session = None;
        for (name, kept) in [("eve", "secret"), ("dan", "new")] {
            let s = Session { credential_id: Some(cred.clone()), ..saved(&app, &id).clone() };
            app.store.sessions[0] = s.clone();
            app.connect_with(s, true);
            let mut p = app.prompt.take().unwrap();
            p.username = name.into();
            p.password = "new".into();
            p.remember = true;
            assert_eq!(app.keep_password(&p), None);
            assert_eq!(secrets::get(&secrets::credential_key(&cred)).as_deref(), Some(kept), "{name}");
        }
        app.store.sessions[0].credential_id = None;

        // Duplicating copies what is in the editor.
        edit(&mut app, &|e| e.notes = "typed".into());
        app.apply(Action::Duplicate(id.clone()));
        assert_eq!(app.store.sessions.last().unwrap().notes, "typed");
        let copy = app.store.sessions.pop().unwrap().id;
        assert_ne!(copy, id);
        app.edit_session = None;
        app.selection = Selection::None;

        app.close_tab(0);

        // "Connect all" uses the saved settings and skips deleted sessions.
        let stale = Session { host: "stale".into(), ..saved(&app, &id).clone() };
        app.queue.extend([Session { name: "gone".into(), host: "x".into(), ..Session::default() }, stale.clone()]);
        assert!(app.connect_queued() && app.prompt.is_none());
        assert!(app.connect_queued());
        assert_eq!(app.prompt.take().unwrap().session.host, saved(&app, &id).host);
        assert!(!app.connect_queued());

        // Reconnecting a separate window takes the saved settings too.
        assert_eq!(app.fresh(stale.clone()).host, saved(&app, &id).host);
        assert_eq!(app.fresh(Session { host: "100.100.1.2".into(), ..stale.clone() }).host, "100.100.1.2");

        // An open session moves along with its folder.
        let now = saved(&app, &id).clone();
        open_fake_tab(&mut app, &now, "h");
        app.move_sessions(std::slice::from_ref(&id), "work");
        assert_eq!(app.tabs[0].session.group, "work");
        app.apply(Action::Disconnect(vec![id.clone()]));
        assert!(app.tabs.is_empty());

        // Clicking Settings again keeps what was changed there.
        app.select(Selection::Settings);
        app.edit_settings.freerdp_path = "p".into();
        app.select(Selection::Settings);
        assert_eq!(app.edit_settings.freerdp_path, "p");

        // So does a vault that locks by itself.
        vault::with(|v| v.set_draft(app.draft()));
        vault::lock().unwrap();
        app.wipe();
        vault::install(Vault::open(&dir, &password).ok().unwrap());
        app.reload(Store::load().unwrap());
        assert_eq!((app.edit_settings.freerdp_path.as_str(), app.store.settings.freerdp_path.as_str()), ("p", "p"));
        assert!(app.draft().is_none(), "nothing is left to save");

        // An import replaces what an untouched editor shows.
        app.select(Selection::Session(id.clone()));
        let mut imported = app.store.clone();
        imported.sessions[0].notes = "imported".into();
        app.reload(imported);
        app.select(Selection::None);
        assert_eq!(saved(&app, &id).notes, "imported");

        // An update saves the editor first; with nothing downloaded it says so.
        edit(&mut app, &|e| e.notes = "before update".into());
        app.install_update();
        assert_eq!(saved(&app, &id).notes, "before update");
        assert!(app.status.1 && app.status.0.contains("nothing downloaded"), "{}", app.status.0);

        // What a vault that locks by itself has to save.
        app.select(Selection::None);
        assert!(app.draft().is_none());
        edit(&mut app, &|_| {});
        assert!(app.draft().is_none(), "nothing was changed");
        edit(&mut app, &|e| e.notes = "unsaved".into());
        app.pw_buffer = "typed".into();
        vault::with(|v| v.set_draft(app.draft()));
        vault::lock().unwrap();
        app.wipe();
        assert!(app.pw_buffer.is_empty() && app.edit_session.is_none());
        vault::install(Vault::open(&dir, &password).ok().unwrap());
        app.store = Store::load().unwrap();
        assert_eq!(saved(&app, &id).notes, "unsaved");
        assert_eq!(secrets::get(&secrets::session_key(&id)).as_deref(), Some("typed"));
        secrets::delete(&secrets::session_key(&id)).unwrap();

        // Locking forgets the queue.
        app.queue.push_back(stale);
        let store = app.store.clone();
        app.wipe();
        assert!(app.queue.is_empty() && app.store.sessions.is_empty());
        app.store = store;

        // Deleting a session closes its login prompt.
        app.connect(saved(&app, &id).clone());
        assert!(app.prompt.is_some());
        let now = saved(&app, &id).clone();
        open_fake_tab(&mut app, &now, "h");

        // What can't be removed is said, and the session stays.
        secrets::set(&secrets::session_key(&id), "secret").unwrap();
        let block = dir.join(format!("{}.tmp", vault::VAULT_FILE));
        std::fs::create_dir(&block).unwrap();
        app.apply(Action::Delete(vec![id.clone()]));
        assert!(app.status.1 && app.status.0.contains("still there"), "{}", app.status.0);
        assert!(app.store.sessions.iter().any(|s| s.id == id) && secrets::has(&secrets::session_key(&id)));
        std::fs::remove_dir(&block).unwrap();
        // A web sign-in that is still in use is removed once it's let go.
        #[cfg(windows)]
        let (web, held) = {
            use std::os::windows::fs::OpenOptionsExt;
            let web = crate::cloud_rules::profile_dir(&id);
            std::fs::create_dir_all(&web).unwrap();
            let held = std::fs::OpenOptions::new().create(true).truncate(true).write(true).share_mode(0).open(web.join("cookies")).unwrap();
            (web, held)
        };
        app.connect_with(saved(&app, &id).clone(), true);
        open_fake_tab(&mut app, &now, "h");

        // Deleting a session closes its tab.
        app.apply(Action::Delete(vec![id.clone()]));
        assert!(app.tabs.is_empty() && app.store.sessions.is_empty() && app.prompt.is_none());
        assert!(!app.status.1 && !secrets::has(&secrets::session_key(&id)), "{}", app.status.0);
        #[cfg(windows)]
        {
            assert!(web.exists() && crate::cloud_rules::is_wiping(&id));
            drop(held);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while (web.exists() || crate::cloud_rules::is_wiping(&id)) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            assert!(!web.exists() && !crate::cloud_rules::is_wiping(&id));
        }
        vault::lock().unwrap();
    }
}

#[cfg(test)]
#[path = "shots.rs"]
mod shots;
