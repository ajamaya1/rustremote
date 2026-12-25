//! The connection-manager window.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use eframe::egui::{self, Color32, RichText};
use zeroize::Zeroize;

use crate::launch::{self, Connection, ResolvedCreds, Status};
use crate::audit;
use crate::secrets;
use crate::tabs::{TabHost, TabSession, TabStatus};
use crate::transfer::Transfer;
use crate::vault_ui::{self, VaultGate};
use crate::store::{self, Credential, Protocol, RdpEngine, RdpNetwork, Session, Settings, Store};
use std::path::PathBuf;
use rustremote::hp;
use rustremote::tuning::Quality;

#[derive(Clone, PartialEq)]
enum Selection {
    None,
    Session(String),
    Credential(String),
    Settings,
}

/// The shortcut key's name on this system.
const MOD: &str = if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" };

const PC: &str = if cfg!(target_os = "macos") { "Mac" } else { "PC" };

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
    DeleteSession(String),
    /// Show the session's settings, also when a connection is in front.
    Edit(String),
    NewSession(Option<String>),
    NewCredential,
    /// Open the editor with this new, not yet saved session.
    EditNew(Session),
    /// Connect, or end the connection if it is open (double-click).
    Toggle(Session),
    Disconnect(String),
    Reconnect(String),
    /// Ask for the login again, then connect.
    ConnectAs(Session),
    /// Bring the session's tab to the front.
    Show(String),
    /// Open the editor, waiting for a second click to delete.
    AskDelete(String),
    /// Put a session in a folder ("" = no folder).
    Move(String, String),
    ConnectAll(String),
    DisconnectAll(String),
    /// Ask for a folder name: to rename a folder, or for a session to move.
    FolderName(Option<String>, String),
}

/// Asking for a folder name.
struct FolderDialog {
    /// The session to move into it; None renames the folder `old`.
    session: Option<String>,
    old: String,
    name: String,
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
    folder_dialog: Option<FolderDialog>,
    /// Sessions waiting to connect, one after the other ("Connect all").
    queue: std::collections::VecDeque<Session>,
    quick_proto: Protocol,
    quick_host: String,
    connections: Vec<Connection>,
    prompt: Option<LoginPrompt>,
    log_view: Option<usize>,
    status: (String, bool), // (message, is_error)
    pw_cache: HashMap<String, bool>,
    /// (path text it was computed for, result): avoids probing the disk on
    /// every repaint of the Settings page.
    freerdp_cache: Option<(String, Option<PathBuf>)>,
    tabs: Vec<OpenTab>,
    /// None = the Home (connection manager) tab.
    active_tab: Option<usize>,
    /// Hide the manager panels and go full screen around the active tab.
    focus_mode: bool,
    show_tree: bool,
    parent_hwnd: isize,
    tab_log: Option<usize>,
    updater: crate::update::Updater,
    /// A tab's right-click menu is open this frame.
    tab_menu_open: bool,
    transfer: Transfer,
    tailscale: crate::tailscale::Tailscale,
    nearby: crate::nearby::Nearby,
    sync: crate::sync_ui::Sync,
    #[cfg(windows)]
    last_frame: std::time::Instant,
    ctx: egui::Context,
}

/// A status light: filled in its colour, or an empty ring when not connected.
fn dot(ui: &mut egui::Ui, color: Option<Color32>) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    match color {
        Some(c) => {
            ui.painter().circle_filled(rect.center(), 4.0, c);
        }
        None => {
            ui.painter().circle_stroke(rect.center(), 3.5, egui::Stroke::new(1.0_f32, Color32::from_gray(110)));
        }
    }
}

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
        cc.egui_ctx.set_theme(egui::Theme::Dark); // whatever Windows uses: the colours are picked for it
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        audit::log("app.started", concat!("version=", env!("CARGO_PKG_VERSION")));
        vault_ui::watch_windows_lock(cc.egui_ctx.clone());
        // Real data arrives when the vault is unlocked (see VaultGate).
        crate::passkey::WINDOW.store(main_hwnd(cc), std::sync::atomic::Ordering::Relaxed);
        #[cfg(any(windows, target_os = "macos"))]
        crate::cloudpc::finish_forgetting();
        let mut app = Self::with_window(cc.egui_ctx.clone(), main_hwnd(cc));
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
            folder_dialog: None,
            queue: Default::default(),
            quick_proto: Protocol::Rdp,
            quick_host: String::new(),
            connections: Vec::new(),
            prompt: None,
            log_view: None,
            status,
            pw_cache: HashMap::new(),
            freerdp_cache: None,
            tabs: Vec::new(),
            active_tab: None,
            focus_mode: false,
            show_tree: true,
            parent_hwnd,
            tab_log: None,
            updater: Default::default(),
            tab_menu_open: false,
            transfer: Transfer::default(),
            tailscale: Default::default(),
            nearby: Default::default(),
            sync: Default::default(),
            #[cfg(windows)]
            last_frame: std::time::Instant::now(),
            ctx,
        }
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.status = (msg.into(), false);
    }
    fn error(&mut self, msg: impl Into<String>) {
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
        self.confirm_delete = false;
        self.edit_session = None;
        self.edit_cred = None;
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
            _ => {}
        }
    }

    fn autosave_session(&mut self) {
        if let Some(s) = self.unsaved_session() {
            self.save_session(&s);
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
            None => !s.host.trim().is_empty() && s.protocol != Protocol::CloudPc,
        };
        worth.then(|| s.clone())
    }

    fn unsaved_credential(&self) -> Option<Credential> {
        let c = self.edit_cred.as_ref()?;
        let typed = !self.pw_buffer.is_empty();
        let worth = match self.store.credential(&c.id) {
            Some(old) => typed || (&old.name, &old.username, &old.domain) != (&c.name, &c.username, &c.domain),
            None => typed || !c.username.trim().is_empty() || !c.domain.trim().is_empty() || c.name != Credential::default().name,
        };
        worth.then(|| c.clone())
    }

    /// What `autosave` would save now, for a vault that locks by itself.
    fn draft(&self) -> Option<crate::vault::Draft> {
        let mut d = crate::vault::Draft::default();
        let key = match self.selection {
            Selection::Session(_) => {
                d.session = Some(self.unsaved_session()?);
                d.session.as_ref().filter(|s| s.credential_id.is_none()).map(|s| secrets::session_key(&s.id))
            }
            Selection::Credential(_) => {
                d.credential = Some(self.unsaved_credential()?);
                d.credential.as_ref().map(|c| secrets::credential_key(&c.id))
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
            if self.store.credential(&e.id).is_some_and(|c| (&c.name, &c.username, &c.domain) == (&e.name, &e.username, &e.domain)) {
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
        self.reload(store);
    }

    /// Everything decrypted goes; open tabs keep running.
    fn wipe(&mut self) {
        self.store = Store::default();
        self.edit_settings = self.store.settings.clone();
        self.edit_session = None;
        self.edit_cred = None;
        self.pw_buffer.zeroize();
        self.pw_cache.clear();
        self.prompt = None;
        // "Connect all" must not carry on after the next unlock.
        self.queue.clear();
        self.folder_dialog = None;
        self.transfer = Transfer::default();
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
                self.reconnect_tab(i, false);
            } else {
                self.active_tab = Some(i);
            }
            return;
        }
        self.connect_with(session, false);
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
            self.error("Enter a host name or IP address first.");
            return;
        }
        let saved = self.store.sessions.iter().any(|s| s.id == session.id);
        let (username, domain, key) = match session.credential_id.as_deref().and_then(|id| self.store.credential(id)) {
            Some(c) => (c.username.clone(), c.domain.clone(), Some(secrets::credential_key(&c.id))),
            None => (session.username.clone(), session.domain.clone(), saved.then(|| secrets::session_key(&session.id))),
        };
        // Live video logs in with a Mac account: ask for its name.
        let needs_user = session.protocol == Protocol::Vnc && session.vnc.live && hp::SUPPORTED && username.is_empty();
        if let Some(pw) = key.as_deref().filter(|_| !force_prompt && !needs_user).and_then(secrets::get) {
            self.launch(&session, ResolvedCreds { username, domain, password: pw });
            return;
        }
        // SSH with a key file (or agent) needs no password prompt.
        if !force_prompt && session.protocol == Protocol::Ssh && !session.ssh.identity_file.trim().is_empty() {
            self.launch(&session, ResolvedCreds { username, domain, password: String::new() });
            return;
        }
        self.prompt = Some(LoginPrompt {
            session,
            username,
            domain,
            password: String::new(),
            remember: false,
            remember_key: key,
            focus_requested: false,
        });
    }

    fn launch(&mut self, s: &Session, creds: ResolvedCreds) {
        // One tab per session: reconnecting replaces the old one. Looked up
        // now, as tabs may have closed while the login prompt was open.
        let slot = self.tab_of(&s.id);
        let saved_host = self.store.sessions.iter().find(|x| x.id == s.id).map(|x| x.host.clone()).unwrap_or_default();
        let what = format!("session={} protocol={}", s.id, s.protocol.label());
        let mut managed = s.clone();
        let allowed = launch::enforce(rustremote::policy::get(), &mut managed);
        let s = &managed;
        if let Err(e) = allowed.and_then(|()| launch::validate(s, &creds)) {
            audit::log("session.refused", &what);
            self.error(format!("Not connected: {e:#}"));
            return;
        }
        audit::log("session.opened", &what);
        if needs_tab(s) || self.store.settings.open_in_tabs {
            match self.open_tab(s, &creds) {
                Ok(inner) => {
                    let tab = OpenTab { session: s.clone(), inner, logged: "", saved_host };
                    let i = match slot {
                        Some(i) => {
                            self.tabs[i] = tab;
                            i
                        }
                        None => {
                            // On Windows the option is for sessions in a window of their own.
                            if cfg!(not(windows)) && s.protocol == Protocol::Rdp && s.rdp.fullscreen {
                                self.set_focus_mode(true);
                            }
                            self.tabs.push(tab);
                            self.tabs.len() - 1
                        }
                    };
                    self.active_tab = Some(i);
                    self.info(format!("Opened {} session \"{}\"", s.protocol.label(), s.name));
                }
                Err(e) => self.error(format!("{e:#}")),
            }
            return;
        }
        let res = match s.protocol {
            Protocol::Vnc => launch::launch_vnc(s, &creds),
            Protocol::Rdp => launch::launch_rdp(s, &creds, &self.store.settings),
            Protocol::Ssh => launch::launch_ssh(s, &creds),
            Protocol::CloudPc => unreachable!("always a tab"),
        };
        match res {
            Ok(c) => {
                self.info(format!("Started {} session \"{}\"", s.protocol.label(), s.name));
                self.connections.push(c);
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

    fn status_color(st: &TabStatus) -> Color32 {
        match st {
            TabStatus::Connecting => Color32::from_rgb(230, 190, 80),
            TabStatus::Connected => Color32::from_rgb(110, 200, 120),
            TabStatus::Reconnecting(_) => Color32::from_rgb(230, 150, 60),
            TabStatus::Closed(None) => Color32::GRAY,
            TabStatus::Closed(Some(_)) => Color32::from_rgb(255, 110, 100),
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

    /// The tab strip: Home + one tab per open session.
    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        let mut reconnect = None;
        let mut reconnect_as = None;
        let mut select: Option<Option<usize>> = None;
        let mut toggle_focus = false;
        let mut menu_flag = false;
        let mut edit = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            if !self.focus_mode {
                let tree = if self.show_tree { "◀" } else { "▶" };
                if ui.small_button(tree).on_hover_text("Show/hide the session list").clicked() {
                    self.show_tree = !self.show_tree;
                }
                if ui.selectable_label(self.active_tab.is_none(), "🏠 Home").clicked() {
                    select = Some(None);
                }
            }
            egui::ScrollArea::horizontal().id_salt("tabstrip").max_height(28.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, t) in self.tabs.iter().enumerate() {
                        let st = t.inner.status();
                        let active = self.active_tab == Some(i);
                        let frame = egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(8, 3))
                            .corner_radius(egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 })
                            .fill(if active { ui.visuals().selection.bg_fill.gamma_multiply(0.55) } else { ui.visuals().faint_bg_color });
                        let resp = frame
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    dot(ui, Some(Self::status_color(&st)));
                                    let label = ui.add(egui::Label::new(RichText::new(&t.session.name).strong()).sense(egui::Sense::click()));
                                    if ui.add(egui::Button::new("✖").small().frame(false)).on_hover_text("Close").clicked() {
                                        close = Some(i);
                                    }
                                    label
                                })
                                .inner
                            })
                            .inner;
                        let resp = resp.on_hover_text(format!(
                            "{} {}:{}\n{}",
                            t.session.protocol.label(),
                            t.session.host,
                            t.session.port,
                            Self::status_text(&st)
                        ));
                        if resp.clicked() {
                            select = Some(Some(i));
                        }
                        if resp.middle_clicked() {
                            close = Some(i);
                        }
                        let mut menu_open = false;
                        resp.context_menu(|ui| {
                            menu_open = true;
                            if ui.button("Reconnect").clicked() {
                                reconnect = Some(i);
                                ui.close_menu();
                            }
                            if ui.button("Reconnect as…").on_hover_text("Type the username/password again").clicked() {
                                reconnect_as = Some(i);
                                ui.close_menu();
                            }
                            if ui.button("Show log").clicked() {
                                self.tab_log = Some(i);
                                ui.close_menu();
                            }
                            if ui.button("Edit session").clicked() {
                                edit = Some(t.session.id.clone());
                                ui.close_menu();
                            }
                            if ui.button("Close").clicked() {
                                close = Some(i);
                                ui.close_menu();
                            }
                        });
                        menu_flag |= menu_open;
                    }
                });
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.active_tab.is_some() || self.focus_mode {
                    let label = if self.focus_mode { "🗗 Exit full screen" } else { "⛶ Full screen" };
                    if ui.small_button(label).on_hover_text("Hide the manager and fill the screen with this session").clicked() {
                        toggle_focus = true;
                    }
                }
                if let Some(i) = self.active_tab {
                    if let Some(t) = self.tabs.get(i) {
                        let st = t.inner.status();
                        if matches!(st, TabStatus::Closed(_)) {
                            if ui.small_button("Reconnect as…").on_hover_text("Type the username/password again").clicked() {
                                reconnect_as = Some(i);
                            }
                            if ui.small_button("⟳ Reconnect").clicked() {
                                reconnect = Some(i);
                            }
                        }
                        let full = Self::status_text(&st);
                        let short: String = if full.chars().count() > 60 { full.chars().take(57).chain("…".chars()).collect() } else { full.clone() };
                        ui.colored_label(Self::status_color(&st), short).on_hover_text(full);
                    }
                }
            });
        });
        self.tab_menu_open = menu_flag;
        if let Some(sel) = select {
            self.autosave();
            self.active_tab = sel;
        }
        if toggle_focus {
            self.set_focus_mode(!self.focus_mode);
        }
        if let Some(i) = reconnect {
            self.reconnect_tab(i, false);
        }
        if let Some(i) = reconnect_as {
            self.reconnect_tab(i, true);
        }
        if let Some(i) = close {
            self.close_tab(i);
        }
        if let Some(id) = edit {
            self.active_tab = None;
            self.select(Selection::Session(id));
        }
    }

    fn tab_log_window(&mut self, ctx: &egui::Context) {
        let Some(i) = self.tab_log else { return };
        let Some(t) = self.tabs.get(i) else {
            self.tab_log = None;
            return;
        };
        let lines = t.inner.log();
        let mut open = true;
        egui::Window::new(format!("Log: {}", t.session.name)).open(&mut open).default_size([640.0, 360.0]).show(ctx, |ui| {
            egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                if lines.is_empty() {
                    ui.weak("(no output yet)");
                }
                for l in &lines {
                    ui.monospace(l);
                }
            });
        });
        if !open {
            self.tab_log = None;
        }
    }

    // ---------- UI ----------

    /// Check for updates, download, then restart into the new version.
    fn update_button(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use crate::update::State;
        if rustremote::policy::get().no_update_check {
            ui.weak("Updates come from your organization");
            return;
        }
        match self.updater.state() {
            State::Idle => {
                if ui.small_button("Check for updates").clicked() {
                    self.updater.check(ctx);
                }
            }
            State::Checking => {
                ui.spinner();
                ui.weak("Checking...");
            }
            State::UpToDate => {
                if ui.small_button("✔ Up to date").on_hover_text("Click to check again").clicked() {
                    self.updater.check(ctx);
                }
            }
            State::Available(v) => {
                if ui.small_button(RichText::new(format!("⬇ Get version {v}")).strong()).on_hover_text("Downloads it and checks its signature").clicked() {
                    self.updater.download(ctx);
                }
            }
            State::Downloading(v) => {
                ui.spinner();
                ui.weak(format!("Downloading {v}..."));
            }
            State::Ready(v) => {
                let hint = if cfg!(windows) { "Windows asks for permission, installs it and starts the new version. Open sessions are closed." } else { "Replaces the app and starts the new version. Open sessions are closed." };
                let other = if crate::update::other_copy() { "\nThis copy isn't the installed one: the update goes into Program Files, and that one starts." } else { "" };
                if ui.small_button(RichText::new(format!("⟳ Restart to install {v}")).strong()).on_hover_text(format!("{hint}{other}")).clicked() {
                    self.install_update();
                }
            }
            State::Failed(e) => {
                if ui.small_button(RichText::new("⚠ Update failed: try again").color(Color32::from_rgb(255, 120, 110))).on_hover_text(e).clicked() {
                    self.updater.check(ctx);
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
            Ok(()) => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.error(format!("Update failed: {e:#}")),
        }
    }

    fn top_bar(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("RustRemote");
                ui.weak(concat!("v", env!("CARGO_PKG_VERSION")));
                self.update_button(ui, ctx);
                if self.sync.badge(ui) {
                    self.active_tab = None;
                    actions.push(Action::Select(Selection::Settings));
                }
                ui.separator();
                if ui.button("➕ New session").clicked() {
                    self.active_tab = None;
                    actions.push(Action::NewSession(None));
                }
                if ui.button("🔑 New credential").clicked() {
                    self.active_tab = None;
                    actions.push(Action::NewCredential);
                }
                if ui.button("⚙ Settings").clicked() {
                    self.active_tab = None;
                    actions.push(Action::Select(Selection::Settings));
                }
                ui.separator();
                ui.label("Quick connect:");
                egui::ComboBox::from_id_salt("quick_proto")
                    .width(60.0)
                    .selected_text(self.quick_proto.label())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.quick_proto, Protocol::Rdp, "RDP");
                        ui.selectable_value(&mut self.quick_proto, Protocol::Vnc, "VNC");
                        ui.selectable_value(&mut self.quick_proto, Protocol::Ssh, "SSH");
                    });
                let r = ui.add(egui::TextEdit::singleline(&mut self.quick_host).hint_text("host or host:port").desired_width(200.0));
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Connect").clicked() || enter {
                    let mut s = Session { protocol: self.quick_proto, ..Session::default() };
                    let (host, port) = host_port(&self.quick_host, s.protocol.default_port());
                    s.name = host.clone();
                    s.host = host;
                    s.port = port;
                    actions.push(Action::Connect(s));
                }
            });
            ui.add_space(4.0);
        });
    }

    /// Computers on the user's Tailscale network.
    fn tailscale_list(&self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        use crate::tailscale::State;
        let (state, starting) = self.tailscale.state(ui.ctx());
        if state == State::Absent {
            return;
        }
        ui.add_space(10.0);
        egui::CollapsingHeader::new(RichText::new("🌐 Tailscale").strong()).default_open(true).show(ui, |ui| match state {
            State::Absent => {}
            State::Off if starting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Turning on...");
                });
            }
            State::Off => {
                ui.weak("Tailscale is off on this computer.");
                if ui.button("Turn on").clicked() {
                    self.tailscale.turn_on(ui.ctx());
                }
            }
            State::NeedsLogin => {
                ui.weak("Open the Tailscale app and sign in\nto see your computers here.");
            }
            State::Stuck => {
                ui.weak("Tailscale isn't answering.\nRestart the Tailscale app. This list\nkeeps trying.");
            }
            State::On(devices) if devices.is_empty() => {
                ui.weak("No other computers yet.");
            }
            State::On(devices) => {
                let q = self.search.to_lowercase();
                for d in devices.iter().filter(|d| q.is_empty() || d.known_as.iter().any(|n| n.contains(&q))) {
                    // With a saved session, its login and settings are used,
                    // but over Tailscale, so it also works away from home.
                    let saved = d.saved(&self.store.sessions);
                    let target = saved.map_or_else(|| d.session(), |s| Session { host: d.ip.clone(), ..s.clone() });
                    let r = ui
                        .horizontal(|ui| {
                            ui.label(RichText::new(d.protocol.label()).small().monospace().weak());
                            let name = RichText::new(&d.name);
                            ui.selectable_label(false, if d.online { name } else { name.weak() })
                        })
                        .inner
                        .on_hover_text(match (d.online, saved) {
                            (false, _) => "Offline".to_string(),
                            (true, Some(s)) => format!("Double-click to connect with the login from \"{}\"", s.name),
                            (true, None) => "Double-click to connect".to_string(),
                        });
                    if r.double_clicked() {
                        actions.push(Action::Connect(target.clone()));
                    }
                    r.context_menu(|ui| {
                        if ui.button("▶ Connect").clicked() {
                            actions.push(Action::Connect(target.clone()));
                            ui.close_menu();
                        }
                        if saved.is_none() && ui.button("➕ Save as session").clicked() {
                            actions.push(Action::EditNew(d.session()));
                            ui.close_menu();
                        }
                    });
                }
            }
        });
    }

    fn side_panel(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        egui::SidePanel::left("tree").resizable(true).default_width(260.0).show(ctx, |ui| {
            ui.add_space(6.0);
            let r = ui.add(egui::TextEdit::singleline(&mut self.search).id(egui::Id::new("session-search")).hint_text(format!("🔍 Search ({MOD}+F, Enter connects)")).desired_width(f32::INFINITY));
            // Enter connects the first session found, like a launcher.
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.search.trim().is_empty() {
                let q = self.search.to_lowercase();
                let mut found: Vec<&Session> = self.store.sessions.iter().filter(|s| format!("{} {} {}", s.name, s.host, s.group).to_lowercase().contains(&q)).collect();
                found.sort_by_key(|s| (!s.name.to_lowercase().starts_with(&q), s.name.to_lowercase()));
                if let Some(s) = found.first() {
                    actions.push(Action::Connect((*s).clone()));
                }
            }
            ui.add_space(6.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                let q = self.search.to_lowercase();
                let mut groups: BTreeMap<String, Vec<&Session>> = BTreeMap::new();
                for s in &self.store.sessions {
                    let hay = format!("{} {} {}", s.name, s.host, s.group).to_lowercase();
                    if q.is_empty() || hay.contains(&q) {
                        groups.entry(s.group.clone()).or_default().push(s);
                    }
                }
                if self.store.sessions.is_empty() {
                    ui.weak("No saved sessions yet.\nClick \"New session\" to add one.");
                }
                let folders: Vec<String> = groups.keys().filter(|g| !g.is_empty()).cloned().collect();
                for (group, mut list) in groups {
                    list.sort_by_key(|s| s.name.to_lowercase());
                    let title = if group.is_empty() { "Ungrouped".to_string() } else { group.clone() };
                    let open = list.iter().filter(|s| self.tab_of(&s.id).is_some()).count();
                    let head = if open > 0 { format!("📁 {title}  ({open} open)") } else { format!("📁 {title}") };
                    let folder = egui::CollapsingHeader::new(RichText::new(head).strong())
                        .id_salt(format!("grp:{group}"))
                        .default_open(true)
                        .show(ui, |ui| {
                            for s in list {
                                let selected = self.selection == Selection::Session(s.id.clone());
                                let tab = self.tabs.iter().position(|t| t.session.id == s.id);
                                let status = tab.map(|i| self.tabs[i].inner.status());
                                let tag = match s.protocol {
                                    Protocol::Rdp => RichText::new("RDP").color(Color32::from_rgb(90, 160, 255)),
                                    Protocol::Vnc => RichText::new("VNC").color(Color32::from_rgb(120, 210, 120)),
                                    Protocol::Ssh => RichText::new("SSH").color(Color32::from_rgb(230, 180, 90)),
                                    Protocol::CloudPc => RichText::new("365").color(Color32::from_rgb(120, 200, 230)),
                                };
                                let shown = tab.is_some() && self.active_tab == tab;
                                let r = ui
                                    .horizontal(|ui| {
                                        match &status {
                                            Some(st) => dot(ui, Some(Self::status_color(st))),
                                            None => dot(ui, None),
                                        }
                                        ui.label(tag.small().monospace());
                                        let name = if status.is_some() { RichText::new(&s.name).strong() } else { RichText::new(&s.name) };
                                        ui.selectable_label(selected || shown, name)
                                    })
                                    .inner;
                                let hint = match &status {
                                    Some(st) => format!("{}:{}\n{}\nDouble-click to disconnect", s.host, s.port, Self::status_text(st)),
                                    None => format!("{}:{}\nDouble-click to connect", s.host, s.port),
                                };
                                let r = r.on_hover_text(hint);
                                if r.double_clicked() {
                                    actions.push(Action::Toggle(s.clone()));
                                } else if r.clicked() {
                                    match tab {
                                        Some(_) => actions.push(Action::Show(s.id.clone())),
                                        None => actions.push(Action::Select(Selection::Session(s.id.clone()))),
                                    }
                                }
                                if r.middle_clicked() && tab.is_some() {
                                    actions.push(Action::Disconnect(s.id.clone()));
                                }
                                r.context_menu(|ui| {
                                    let mut item = |ui: &mut egui::Ui, label: &str, a: Action| {
                                        if ui.button(label).clicked() {
                                            actions.push(a);
                                            ui.close_menu();
                                        }
                                    };
                                    if tab.is_some() {
                                        if !shown {
                                            item(ui, "👁 Show", Action::Show(s.id.clone()));
                                        }
                                        item(ui, "⏹ Disconnect", Action::Disconnect(s.id.clone()));
                                        item(ui, "⟳ Reconnect", Action::Reconnect(s.id.clone()));
                                    } else {
                                        item(ui, "▶ Connect", Action::Connect(s.clone()));
                                        if s.protocol != Protocol::CloudPc {
                                            item(ui, "🔑 Connect as…", Action::ConnectAs(s.clone()));
                                        }
                                    }
                                    ui.separator();
                                    item(ui, "✏ Edit", Action::Edit(s.id.clone()));
                                    item(ui, "⧉ Duplicate", Action::Duplicate(s.id.clone()));
                                    let mut pick = None;
                                    ui.menu_button("📁 Move to folder", |ui| {
                                        for f in &folders {
                                            if *f != s.group && ui.button(f).clicked() {
                                                pick = Some(Action::Move(s.id.clone(), f.clone()));
                                                ui.close_menu();
                                            }
                                        }
                                        if !s.group.is_empty() && ui.button("(no folder)").clicked() {
                                            pick = Some(Action::Move(s.id.clone(), String::new()));
                                            ui.close_menu();
                                        }
                                        ui.separator();
                                        if ui.button("New folder…").clicked() {
                                            pick = Some(Action::FolderName(Some(s.id.clone()), String::new()));
                                            ui.close_menu();
                                        }
                                    });
                                    item(ui, "➕ New session in this folder", Action::NewSession(Some(s.group.clone())));
                                    ui.separator();
                                    item(ui, "🗑 Delete…", Action::AskDelete(s.id.clone()));
                                    actions.extend(pick);
                                });
                            }
                        });
                    folder.header_response.context_menu(|ui| {
                        if ui.button("▶ Connect all").clicked() {
                            actions.push(Action::ConnectAll(group.clone()));
                            ui.close_menu();
                        }
                        if open > 0 && ui.button("⏹ Disconnect all").clicked() {
                            actions.push(Action::DisconnectAll(group.clone()));
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("➕ New session here").clicked() {
                            actions.push(Action::NewSession(Some(group.clone())));
                            ui.close_menu();
                        }
                        if !group.is_empty() && ui.button("✏ Rename folder…").clicked() {
                            actions.push(Action::FolderName(None, group.clone()));
                            ui.close_menu();
                        }
                    });
                }

                self.tailscale_list(ui, actions);
                actions.extend(self.nearby.list(ui).map(|c| match c {
                    crate::nearby::Chosen::Connect(s) => Action::Connect(s),
                    crate::nearby::Chosen::Save(s) => Action::EditNew(s),
                }));

                ui.add_space(10.0);
                egui::CollapsingHeader::new(RichText::new("🔑 Credentials").strong())
                    .default_open(true)
                    .show(ui, |ui| {
                        if self.store.credentials.is_empty() {
                            ui.weak("Shared logins you can reuse\nacross many sessions.");
                        }
                        for c in &self.store.credentials {
                            let selected = self.selection == Selection::Credential(c.id.clone());
                            let label = if c.username.is_empty() { c.name.clone() } else { format!("{}  ({})", c.name, c.username) };
                            if ui.selectable_label(selected, label).clicked() {
                                actions.push(Action::Select(Selection::Credential(c.id.clone())));
                            }
                        }
                    });
            });
        });
    }

    fn bottom_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("connections").resizable(true).default_height(150.0).show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.strong("Active connections");
                if !self.status.0.is_empty() {
                    ui.separator();
                    let color = if self.status.1 { Color32::from_rgb(255, 120, 110) } else { Color32::from_rgb(140, 200, 140) };
                    ui.colored_label(color, &self.status.0);
                }
            });
            ui.separator();
            let mut remove = None;
            let mut reconnect: Option<Session> = None;
            egui::ScrollArea::vertical().id_salt("conn_scroll").show(ui, |ui| {
                if self.connections.is_empty() {
                    ui.weak(if self.tabs.is_empty() { "No connections. Double-click a session to connect." } else { "Sessions in tabs are listed in the tab bar." });
                }
                egui::Grid::new("conn_grid").num_columns(5).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
                    for (i, c) in self.connections.iter_mut().enumerate() {
                        ui.label(format!("{}  {}", c.protocol.label(), c.name));
                        ui.weak(&c.target);
                        match c.status {
                            Status::Running => {
                                let secs = c.started.elapsed().as_secs();
                                ui.colored_label(Color32::from_rgb(140, 200, 140), format!("● running {}:{:02}", secs / 60, secs % 60));
                            }
                            Status::Exited(code) => {
                                let ok = code == Some(0);
                                let text = if ok { "closed".to_string() } else { format!("ended (code {})", code.map_or("?".into(), |c| c.to_string())) };
                                ui.colored_label(if ok { Color32::GRAY } else { Color32::from_rgb(255, 120, 110) }, text);
                            }
                        }
                        let last = c.last_line();
                        let short: String = last.chars().take(90).collect();
                        ui.weak(short).on_hover_text(last);
                        ui.horizontal(|ui| {
                            if ui.small_button("Log").clicked() {
                                self.log_view = Some(i);
                            }
                            match c.status {
                                Status::Running => {
                                    if ui.small_button("Disconnect").clicked() {
                                        c.disconnect();
                                    }
                                }
                                Status::Exited(_) => {
                                    if ui.small_button("Reconnect").clicked() {
                                        reconnect = Some(c.session.clone());
                                        remove = Some(i);
                                    }
                                    if ui.small_button("Remove").clicked() {
                                        remove = Some(i);
                                    }
                                }
                            }
                        });
                        ui.end_row();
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
        });
    }

    fn central(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let frame = egui::Frame::central_panel(&ctx.style()).inner_margin(if self.active_tab.is_some() { 0 } else { 8 });
        egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
            if !self.tabs.is_empty() || self.focus_mode {
                egui::Frame::new().inner_margin(egui::Margin { left: 4, right: 4, top: 4, bottom: 0 }).show(ui, |ui| self.tab_bar(ui));
                ui.add(egui::Separator::default().spacing(0.0));
            }
            let host = TabHost { parent_hwnd: self.parent_hwnd, pixels_per_point: ctx.pixels_per_point() };
            let active = self.active_tab;
            for (i, t) in self.tabs.iter_mut().enumerate() {
                if Some(i) != active {
                    t.inner.hidden();
                }
            }
            // Native session windows (RDP, Windows 365) would cover egui dialogs; step
            // aside while one is open.
            let overlay = self.prompt.is_some()
                || self.tab_log.is_some()
                || self.log_view.is_some()
                || self.tab_menu_open
                || self.transfer.is_open()
                || self.folder_dialog.is_some()
                || ctx.memory(|m| m.any_popup_open());
            if let Some(i) = active {
                if let Some(t) = self.tabs.get_mut(i) {
                    if overlay && ((cfg!(windows) && t.session.protocol == Protocol::Rdp) || t.session.protocol == Protocol::CloudPc) {
                        t.inner.hidden();
                        // Keep the area reserved so the layout doesn't jump.
                        let rect = ui.available_rect_before_wrap();
                        ui.allocate_rect(rect, egui::Sense::hover());
                    } else {
                        t.inner.ui(ui, &host);
                    }
                    return;
                }
                self.active_tab = None;
            }
            egui::ScrollArea::vertical().show(ui, |ui| match self.selection.clone() {
                Selection::Session(_) => self.session_editor(ui, actions),
                Selection::Credential(_) => self.credential_editor(ui, actions),
                Selection::Settings => self.settings_editor(ui),
                Selection::None => {
                    ui.add_space(40.0);
                    ui.vertical_centered(|ui| {
                        ui.heading("Welcome to RustRemote");
                        ui.add_space(8.0);
                        ui.label("Pick a session on the left, or create a new one.");
                        ui.label("Double-click a session to connect.");
                        ui.add_space(8.0);
                        ui.weak("Sessions open as tabs: RDP (Windows PCs), VNC (macOS Screen Sharing), SSH terminals and Windows 365 Cloud PCs.");
                        ui.weak("Middle-click or ✖ closes a tab; right-click it to reconnect or see its log.");
                        ui.weak("Sessions and passwords are kept in an encrypted vault (Settings > Storage).");
                        ui.weak("Moving from another computer? Use Settings > Import.");
                    });
                }
            });
        });
    }

    fn session_editor(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(mut s) = self.edit_session.take() else {
            ui.label("Session not found.");
            return;
        };
        let is_saved = self.store.sessions.iter().any(|x| x.id == s.id);
        let pw_key = secrets::session_key(&s.id);
        let has_pw = is_saved && self.has_password(&pw_key);

        let tab = self.tab_of(&s.id);
        let changed = match self.store.sessions.iter().find(|x| x.id == s.id) {
            Some(old) => json(old) != json(&s) || !self.pw_buffer.is_empty(),
            None => true,
        };
        ui.horizontal(|ui| {
            ui.heading(if is_saved { "Edit session" } else { "New session" });
            if let Some(i) = tab {
                let st = self.tabs[i].inner.status();
                ui.add_space(12.0);
                dot(ui, Some(Self::status_color(&st)));
                ui.colored_label(Self::status_color(&st), Self::status_text(&st));
                if ui.button("👁 Show").clicked() {
                    actions.push(Action::Show(s.id.clone()));
                }
                if ui.button("⏹ Disconnect").clicked() {
                    actions.push(Action::Disconnect(s.id.clone()));
                }
            }
            if is_saved && changed {
                ui.add_space(12.0);
                ui.colored_label(Color32::from_rgb(230, 170, 60), "● Not saved yet").on_hover_text(format!("Saved by itself when you pick something else, or press {MOD}+S"));
            }
        });
        if tab.is_some() && changed {
            ui.horizontal(|ui| {
                ui.weak("Changes apply the next time it connects.");
                if ui.small_button("Save and reconnect").clicked() {
                    self.save_session(&s);
                    actions.push(Action::Reconnect(s.id.clone()));
                }
            });
        }
        ui.add_space(6.0);
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
            self.save_session(&s);
        }

        egui::Grid::new("sess_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut s.name).desired_width(320.0));
            ui.end_row();

            ui.label("Folder");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut s.group).hint_text("e.g. Home, Office").desired_width(200.0));
                let mut groups: Vec<String> = self.store.sessions.iter().map(|x| x.group.clone()).filter(|g| !g.is_empty()).collect();
                groups.sort();
                groups.dedup();
                if !groups.is_empty() {
                    egui::ComboBox::from_id_salt("grp_pick").selected_text("pick…").width(80.0).show_ui(ui, |ui| {
                        for g in groups {
                            if ui.selectable_label(s.group == g, &g).clicked() {
                                s.group = g;
                            }
                        }
                    });
                }
            });
            ui.end_row();

            ui.label("Protocol");
            ui.horizontal(|ui| {
                let before = s.protocol;
                ui.radio_value(&mut s.protocol, Protocol::Rdp, "RDP (Windows PCs)");
                ui.radio_value(&mut s.protocol, Protocol::Vnc, "VNC (Mac / Linux)");
                ui.radio_value(&mut s.protocol, Protocol::Ssh, "SSH (terminal)");
                if cfg!(any(windows, target_os = "macos")) || s.protocol == Protocol::CloudPc {
                    ui.radio_value(&mut s.protocol, Protocol::CloudPc, "Windows 365");
                }
                if before != s.protocol && s.port == before.default_port() {
                    s.port = s.protocol.default_port();
                }
            });
            ui.end_row();

            if s.protocol != Protocol::CloudPc {
                ui.label("Host");
                ui.add(egui::TextEdit::singleline(&mut s.host).hint_text("hostname or IP").desired_width(320.0));
                ui.end_row();

                ui.label("Port");
                ui.add(egui::DragValue::new(&mut s.port).range(1..=65535));
                ui.end_row();
            }
        });

        if s.protocol != Protocol::CloudPc {
            ui.add_space(10.0);
            ui.strong("Login");
            ui.separator();
        }
        if s.protocol != Protocol::CloudPc { egui::Grid::new("login_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Credential");
            let current = s
                .credential_id
                .as_deref()
                .and_then(|id| self.store.credential(id))
                .map(|c| c.name.clone())
                .unwrap_or_else(|| "Enter below (this session only)".into());
            egui::ComboBox::from_id_salt("cred_pick").selected_text(current).width(320.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut s.credential_id, None, "Enter below (this session only)");
                for c in &self.store.credentials {
                    ui.selectable_value(&mut s.credential_id, Some(c.id.clone()), format!("🔑 {}", c.name));
                }
            });
            ui.end_row();

            if s.credential_id.is_none() {
                ui.label("Username");
                let hint = match s.protocol {
                    Protocol::Vnc => "Mac account name (blank = VNC password)",
                    _ => "user",
                };
                ui.add(egui::TextEdit::singleline(&mut s.username).hint_text(hint).desired_width(320.0));
                ui.end_row();

                if s.protocol == Protocol::Rdp {
                    ui.label("Domain");
                    ui.add(egui::TextEdit::singleline(&mut s.domain).hint_text("optional").desired_width(320.0));
                    ui.end_row();
                }

                ui.label("Password");
                ui.horizontal(|ui| {
                    let hint = if has_pw { "•••••••• (saved, type to replace)" } else { "not saved: you'll be asked" };
                    ui.add(egui::TextEdit::singleline(&mut self.pw_buffer).password(true).hint_text(hint).desired_width(260.0));
                    if has_pw && ui.button("Forget").on_hover_text("Remove the saved password").clicked() && self.forget_password(&pw_key) {
                        self.info("Saved password removed.");
                    }
                });
                ui.end_row();
            }
        }); }

        ui.add_space(10.0);
        ui.strong(if s.protocol == Protocol::CloudPc { "Windows 365 options".to_string() } else { format!("{} options", s.protocol.label()) });
        ui.separator();
        match s.protocol {
            Protocol::CloudPc => {
                let o = &mut s.cloud;
                #[cfg(any(windows, target_os = "macos"))]
                let kept = !rustremote::policy::get().no_saved_passwords && crate::cloudpc::can_keep();
                #[cfg(not(any(windows, target_os = "macos")))]
                let kept = false;
                ui.label("Opens Microsoft's Windows 365 page in a tab. You sign in there with your work account, as in Windows App.");
                ui.add_space(4.0);
                ui.radio_value(&mut o.stay_signed_in, false, format!("Ask me to sign in each time (nothing is kept on this {PC})"));
                ui.add_enabled_ui(kept, |ui| {
                    ui.radio_value(&mut o.stay_signed_in, true, format!("Stay signed in on this {PC}"));
                    #[cfg(windows)]
                    ui.add_enabled(o.stay_signed_in, egui::Checkbox::new(&mut o.windows_account, "Use the work account I'm signed in to Windows with"));
                });
                ui.weak(if cfg!(windows) {
                    "A kept sign-in is stored by Microsoft Edge for your Windows account, outside the encrypted vault."
                } else {
                    "Needs macOS 14 or newer to stay signed in. A kept sign-in is stored by macOS for your Mac account, outside the encrypted vault.\nPasskeys, security keys, microphone, camera and file transfer don't work in this tab. Use Microsoft's Windows App for those."
                });
                #[cfg(any(windows, target_os = "macos"))]
                if is_saved && crate::cloud_rules::has_profile(&s.id) && ui.button("Forget the sign-in").clicked() {
                    self.status = match crate::cloudpc::forget(&s.id) {
                        Ok(done) => (done.into(), false),
                        Err(why) => (why.into(), true),
                    };
                }
            }
            Protocol::Vnc => {
                ui.horizontal(|ui| {
                    ui.label("Connection");
                    egui::ComboBox::from_id_salt("vnc_quality").width(300.0).selected_text(s.vnc.quality.label()).show_ui(ui, |ui| {
                        for q in Quality::ALL {
                            ui.selectable_value(&mut s.vnc.quality, q, q.label());
                        }
                    });
                });
                if matches!(s.vnc.quality, Quality::Cellular | Quality::VerySlow) {
                    ui.weak("Fewer colours and a capped frame rate keep the session responsive on slow links.");
                }
                if hp::SUPPORTED {
                    let here = if cfg!(windows) { "a recent NVIDIA graphics card in this PC, or Microsoft's HEVC Video Extensions" } else { "Apple silicon in this Mac too" };
                    ui.checkbox(&mut s.vnc.live, "Live video (Macs with Apple silicon; needs your Mac user name)")
                        .on_hover_text(format!("Needs a Mac account login and {here}.\nUntick to use the standard VNC mode."));
                }
                if !cfg!(target_os = "macos") {
                    let mut swap = !s.vnc.no_swap;
                    ui.checkbox(&mut swap, "Use Ctrl as Command (Windows key becomes Control)");
                    s.vnc.no_swap = !swap;
                }
                ui.checkbox(&mut s.vnc.view_only, "View only (don't send keyboard/mouse)");
                ui.checkbox(&mut s.vnc.clipboard, "Share clipboard (both ways)");
                ui.checkbox(&mut s.vnc.allow_public, "Allow unencrypted VNC over the internet (not recommended)");
                if !(hp::SUPPORTED && s.vnc.live) {
                    ui.checkbox(&mut s.vnc.allow_old_login, "Allow the old Mac login (can't check that it's really your Mac)")
                        .on_hover_text("Only for a Mac that is refused without it. Someone who answers in its place could then get your password.");
                }
                ui.weak("VNC doesn't encrypt the screen or your keystrokes. Away from your own network, use a VPN or an SSH port forward.");
            }
            Protocol::Ssh => {
                let o = &mut s.ssh;
                egui::Grid::new("ssh_grid").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                    ui.label("Key file");
                    ui.add(egui::TextEdit::singleline(&mut o.identity_file).hint_text(if cfg!(windows) { "optional, e.g. C:\\Users\\you\\.ssh\\id_ed25519" } else { "optional, e.g. /Users/you/.ssh/id_ed25519" }).desired_width(320.0));
                    ui.end_row();
                    ui.label("Jump host");
                    ui.add(egui::TextEdit::singleline(&mut o.jump_host).hint_text("optional, e.g. me@bastion.example.com").desired_width(320.0));
                    ui.end_row();
                    ui.label("Port forwards");
                    ui.add(egui::TextEdit::multiline(&mut o.forwards).hint_text("one per line:\nL 8080:localhost:80\nR 9000:localhost:9000\nD 1080").desired_rows(3).desired_width(320.0));
                    ui.end_row();
                    ui.label("tmux session");
                    ui.add(egui::TextEdit::singleline(&mut o.tmux_session).hint_text("optional, e.g. main (shell survives drops)").desired_width(320.0));
                    ui.end_row();
                    ui.label("Remote command");
                    ui.add_enabled(o.tmux_session.trim().is_empty(), egui::TextEdit::singleline(&mut o.remote_command).hint_text("optional").desired_width(320.0));
                    ui.end_row();
                    ui.label("Extra ssh args");
                    ui.add(egui::TextEdit::singleline(&mut o.extra_args).hint_text("optional, e.g. -o StrictHostKeyChecking=accept-new").desired_width(320.0));
                    ui.end_row();
                });
                ui.checkbox(&mut o.keepalive, "Keepalives (notice dead links fast, keep cellular NAT open)");
                ui.checkbox(&mut o.auto_reconnect, "Reconnect automatically if the connection drops");
                if o.auto_reconnect && o.tmux_session.trim().is_empty() {
                    ui.weak("Tip: set a tmux session so your shell and running programs survive a reconnect.");
                }
                ui.checkbox(&mut o.compression, "Compress traffic (good for slow/cellular links)");
                ui.checkbox(&mut o.forward_agent, "Forward ssh-agent (-A): only to servers you fully trust");
                ui.checkbox(&mut o.legacy_algorithms, "Allow old, weak algorithms (SHA-1), for old routers and switches");
            }
            Protocol::Rdp => {
                let r = &mut s.rdp;
                ui.horizontal(|ui| {
                    ui.label("Network");
                    egui::ComboBox::from_id_salt("rdp_net").width(300.0).selected_text(r.network.label()).show_ui(ui, |ui| {
                        for n in RdpNetwork::ALL {
                            ui.selectable_value(&mut r.network, n, n.label());
                        }
                    });
                });
                if matches!(r.network, RdpNetwork::Cellular | RdpNetwork::VerySlow) {
                    ui.weak("Turns off wallpaper, themes, font smoothing and animations; maximum compression; longer timeouts.");
                }
                ui.checkbox(&mut r.auto_reconnect, "Reconnect automatically if the connection drops");
                if cfg!(windows) && self.store.settings.rdp_engine == RdpEngine::FreeRdp {
                    ui.checkbox(&mut r.h264, "H.264 graphics (far less data; needs FreeRDP built with H.264)");
                }
                ui.checkbox(&mut r.fullscreen, "Full screen");
                ui.add_enabled_ui(!cfg!(windows) || !r.fullscreen, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(if cfg!(windows) { "Window size" } else { "Fixed size" });
                        ui.add(egui::DragValue::new(&mut r.width).range(0..=8192).suffix(" w"));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut r.height).range(0..=8192).suffix(" h"));
                        ui.weak("(0 × 0 = default)");
                    });
                });
                ui.checkbox(&mut r.dynamic_resolution, "Resize remote desktop with the window");
                if cfg!(windows) {
                    ui.checkbox(&mut r.multimon, "Use all monitors");
                } else {
                    ui.weak("Using all monitors: Windows only for now.");
                }
                ui.checkbox(&mut r.clipboard, "Share clipboard");
                ui.checkbox(&mut r.sound, "Play remote sound here");
                ui.checkbox(&mut r.admin, "Admin / console session");
                if ui.checkbox(&mut r.strict_cert, "Only connect if the server's certificate is valid (self-signed PCs are refused)").changed() && r.strict_cert {
                    r.ignore_cert = false;
                }
                ui.add_enabled(!r.strict_cert, egui::Checkbox::new(&mut r.ignore_cert, "Ignore certificate errors (not recommended)"));
                if cfg!(target_os = "macos") {
                    ui.checkbox(&mut r.allow_no_nla, "Allow PCs without Network Level Authentication (not recommended)")
                        .on_hover_text("Such a PC gets your password before it has proved that it is the right one.");
                }
                ui.horizontal(|ui| {
                    ui.label("RD Gateway");
                    ui.add(egui::TextEdit::singleline(&mut r.gateway).hint_text("optional, e.g. gw.example.com").desired_width(240.0));
                });
                if cfg!(windows) {
                    ui.horizontal(|ui| {
                        ui.label("Extra FreeRDP args");
                        if self.store.settings.rdp_engine == RdpEngine::Windows {
                            ui.weak("(FreeRDP only)");
                        }
                        ui.add(egui::TextEdit::singleline(&mut r.extra_args).hint_text("e.g. /drive:share,C:\\Share").desired_width(240.0));
                    });
                }
            }
        }

        ui.add_space(10.0);
        ui.strong("Notes");
        ui.separator();
        ui.add(egui::TextEdit::multiline(&mut s.notes).desired_rows(3).desired_width(f32::INFINITY));

        ui.add_space(12.0);
        let mut cancel = false;
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new("💾 Save").strong())).clicked() {
                self.save_session(&s);
            }
            if tab.is_none() && ui.button("▶ Connect").clicked() {
                if is_saved || !s.host.is_empty() || s.protocol == Protocol::CloudPc {
                    // Save first so a remembered password has somewhere to live.
                    self.save_session(&s);
                }
                actions.push(Action::Connect(s.clone()));
            }
            if is_saved && changed && ui.button("↶ Undo changes").clicked() {
                if let Some(old) = self.store.sessions.iter().find(|x| x.id == s.id) {
                    s = old.clone();
                    self.pw_buffer.zeroize();
                }
            }
            if !is_saved && ui.button("Cancel").clicked() {
                cancel = true;
            }
            if is_saved {
                if ui.button("⧉ Duplicate").clicked() {
                    actions.push(Action::Duplicate(s.id.clone()));
                }
                ui.add_space(20.0);
                if !self.confirm_delete {
                    if ui.button("🗑 Delete").clicked() {
                        self.confirm_delete = true;
                    }
                } else if ui.button(RichText::new("Click again to delete").color(Color32::from_rgb(255, 120, 110))).clicked() {
                    actions.push(Action::DeleteSession(s.id.clone()));
                }
            }
        });

        if cancel {
            self.pw_buffer.zeroize();
            self.selection = Selection::None;
            return;
        }
        self.edit_session = Some(s);
    }

    fn move_session(&mut self, id: &str, group: &str) {
        if let Some(s) = self.store.sessions.iter_mut().find(|s| s.id == id) {
            s.group = group.to_string();
        }
        if let Some(s) = self.edit_session.as_mut().filter(|s| s.id == id) {
            s.group = group.to_string();
        }
        for t in self.tabs.iter_mut().filter(|t| t.session.id == id) {
            t.session.group = group.to_string();
        }
        if self.save_store() {
            self.info(if group.is_empty() { "Moved out of its folder.".to_string() } else { format!("Moved to \"{group}\".") });
        }
    }

    fn folder_window(&mut self, ctx: &egui::Context) {
        let Some(d) = self.folder_dialog.as_mut() else { return };
        let (mut ok, mut cancel) = (false, false);
        let title = if d.session.is_some() { "New folder" } else { "Rename folder" };
        egui::Window::new(title).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            let r = ui.add(egui::TextEdit::singleline(&mut d.name).hint_text("Folder name").desired_width(240.0));
            r.request_focus();
            ok = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
            ui.horizontal(|ui| {
                ok |= ui.button("OK").clicked();
                cancel |= ui.button("Cancel").clicked();
            });
        });
        let name = d.name.trim().to_string();
        if cancel || (ok && name.is_empty()) {
            self.folder_dialog = None;
        } else if ok {
            let d = self.folder_dialog.take().unwrap();
            match d.session {
                Some(id) => self.move_session(&id, &name),
                None => {
                    let ids: Vec<String> = self.store.sessions.iter().filter(|s| s.group == d.old).map(|s| s.id.clone()).collect();
                    for id in ids {
                        self.move_session(&id, &name);
                    }
                }
            }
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

    fn save_session(&mut self, s: &Session) {
        let failed = if s.credential_id.is_none() { self.save_password(secrets::session_key(&s.id)) } else { None };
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
        let failed = self.save_password(secrets::credential_key(&c.id));
        match self.store.credentials.iter_mut().find(|x| x.id == c.id) {
            Some(existing) => *existing = c.clone(),
            None => self.store.credentials.push(c.clone()),
        }
        if self.save_store() {
            match failed {
                Some(e) => self.error(e),
                None => self.info(format!("Saved credential \"{}\"", c.name)),
            }
        }
    }

    fn credential_editor(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let Some(mut c) = self.edit_cred.take() else {
            ui.label("Credential not found.");
            return;
        };
        let is_saved = self.store.credential(&c.id).is_some();
        let key = secrets::credential_key(&c.id);
        let has_pw = is_saved && self.has_password(&key);
        let users: Vec<String> = self.store.sessions.iter().filter(|s| s.credential_id.as_deref() == Some(&c.id)).map(|s| s.name.clone()).collect();

        ui.heading(if is_saved { "Edit credential" } else { "New credential" });
        ui.weak("A saved login you can attach to any number of sessions.");
        ui.add_space(6.0);
        egui::Grid::new("cred_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label("Name");
            ui.add(egui::TextEdit::singleline(&mut c.name).desired_width(320.0));
            ui.end_row();
            ui.label("Username");
            ui.add(egui::TextEdit::singleline(&mut c.username).desired_width(320.0));
            ui.end_row();
            ui.label("Domain");
            ui.add(egui::TextEdit::singleline(&mut c.domain).hint_text("optional (RDP)").desired_width(320.0));
            ui.end_row();
            ui.label("Password");
            ui.horizontal(|ui| {
                let hint = if has_pw { "•••••••• (saved, type to replace)" } else { "not saved: you'll be asked" };
                ui.add(egui::TextEdit::singleline(&mut self.pw_buffer).password(true).hint_text(hint).desired_width(260.0));
                if has_pw && ui.button("Forget").clicked() && self.forget_password(&key) {
                    self.info("Saved password removed.");
                }
            });
            ui.end_row();
        });
        if !users.is_empty() {
            ui.add_space(6.0);
            ui.weak(format!("Used by: {}", users.join(", ")));
        }
        ui.add_space(12.0);
        let mut deleted = false;
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new(RichText::new("💾 Save").strong())).clicked() {
                self.save_credential(&c);
            }
            if is_saved {
                ui.add_space(20.0);
                if !self.confirm_delete {
                    if ui.button("🗑 Delete").clicked() {
                        self.confirm_delete = true;
                    }
                } else if ui.button(RichText::new("Click again to delete").color(Color32::from_rgb(255, 120, 110))).clicked() && self.forget_password(&key) {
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
                    if self.save_store() {
                        self.info(format!("Deleted credential \"{}\"", c.name));
                    }
                    actions.push(Action::Select(Selection::None));
                    deleted = true;
                }
            }
        });
        if deleted {
            self.pw_buffer.zeroize(); // nothing left to save
        } else {
            self.edit_cred = Some(c);
        }
    }

    fn settings_editor(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.add_space(8.0);
        if cfg!(windows) {
            self.engine_settings(ui);
            ui.add_space(12.0);
        }
        ui.strong("Storage");
        ui.separator();
        vault_ui::settings_section(ui);
        self.transfer.buttons(ui);
        self.sync.section(ui, &self.store, &self.tailscale);

        ui.add_space(12.0);
        if ui.add(egui::Button::new(RichText::new("💾 Save settings").strong())).clicked() {
            self.store.settings = self.edit_settings.clone();
            if self.save_store() {
                audit::log("settings.saved", "");
                self.info("Settings saved.");
            }
        }
        ui.add_space(12.0);
        ui.collapsing("Credits", |ui| ui.weak(include_str!("../../../THIRD-PARTY.md")));
    }

    /// Windows only: sessions can also open in the windows of other programs.
    fn engine_settings(&mut self, ui: &mut egui::Ui) {
        ui.strong("Where sessions open");
        ui.separator();
        ui.radio_value(&mut self.edit_settings.open_in_tabs, true, "Tabs inside RustRemote (RDP, VNC and SSH)");
        ui.radio_value(&mut self.edit_settings.open_in_tabs, false, "Separate windows (the RDP engine below, VNC viewer window, SSH console)");
        ui.weak("Live video and Windows 365 always open in a tab.");
        ui.add_space(12.0);
        ui.strong("RDP engine for separate windows");
        ui.separator();
        let mstsc = crate::winrdp::mstsc_path();
        ui.radio_value(
            &mut self.edit_settings.rdp_engine,
            RdpEngine::Windows,
            "Windows Remote Desktop (built in, recommended: UDP transport + network auto-detect, best on high latency)",
        );
        if self.edit_settings.rdp_engine == RdpEngine::Windows {
            match &mstsc {
                Some(p) => ui.colored_label(Color32::from_rgb(140, 200, 140), format!("✔ Using {}", p.display())),
                None => ui.colored_label(Color32::from_rgb(255, 120, 110), "mstsc.exe not found on this PC"),
            };
        }
        ui.radio_value(&mut self.edit_settings.rdp_engine, RdpEngine::FreeRdp, "FreeRDP 3");
        ui.add_space(6.0);
        ui.add_enabled_ui(self.edit_settings.rdp_engine == RdpEngine::FreeRdp, |ui| self.freerdp_settings(ui));
    }

    fn freerdp_settings(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Path to wfreerdp.exe");
            ui.add(egui::TextEdit::singleline(&mut self.edit_settings.freerdp_path).hint_text("blank = auto-detect").desired_width(380.0));
        });
        let key = self.edit_settings.freerdp_path.clone();
        if self.freerdp_cache.as_ref().is_none_or(|(k, _)| *k != key) {
            self.freerdp_cache = Some((key, launch::find_freerdp(&self.edit_settings)));
        }
        match self.freerdp_cache.as_ref().and_then(|(_, p)| p.clone()) {
            Some(p) => ui.colored_label(Color32::from_rgb(140, 200, 140), format!("✔ Using {}", p.display())),
            None => ui.colored_label(
                Color32::from_rgb(255, 170, 90),
                "FreeRDP not found. Install FreeRDP 3 (wfreerdp.exe or sdl3-freerdp.exe), then put it on PATH, \
                 next to rustremote.exe, or enter its full path above.",
            ),
        };
        ui.checkbox(
            &mut self.edit_settings.rdp_args_via_stdin,
            "Pass RDP options through stdin (/args-from:stdin, FreeRDP 3): keeps the password off the command line",
        );
        ui.weak("Turn this off only if your FreeRDP build is older than version 3. FreeRDP then asks for the password itself.");
    }

    fn login_prompt(&mut self, ctx: &egui::Context) {
        let Some(p) = self.prompt.as_mut() else { return };
        let mut go = false;
        let mut cancel = false;
        egui::Window::new(format!("Log in to {}", p.session.name))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.weak(format!("{}  {}:{}", p.session.protocol.label(), p.session.host, p.session.port));
                ui.add_space(6.0);
                egui::Grid::new("prompt_grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
                    ui.label("Username");
                    let hint = match p.session.protocol {
                        Protocol::Vnc if p.session.vnc.live && hp::SUPPORTED => "Mac account (needed for live video)",
                        Protocol::Vnc => "Mac account (blank = VNC password)",
                        _ => "",
                    };
                    ui.add(egui::TextEdit::singleline(&mut p.username).hint_text(hint).desired_width(240.0));
                    ui.end_row();
                    if p.session.protocol == Protocol::Rdp {
                        ui.label("Domain");
                        ui.add(egui::TextEdit::singleline(&mut p.domain).hint_text("optional").desired_width(240.0));
                        ui.end_row();
                    }
                    ui.label("Password");
                    let r = ui.add(egui::TextEdit::singleline(&mut p.password).password(true).desired_width(240.0));
                    if !p.focus_requested {
                        r.request_focus();
                        p.focus_requested = true;
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        go = true;
                    }
                    ui.end_row();
                });
                if p.remember_key.is_some() && !rustremote::policy::get().no_saved_passwords {
                    ui.checkbox(&mut p.remember, "Remember password (saved in the encrypted vault)");
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("Connect").clicked() {
                        go = true;
                    }
                    if ui.button("Cancel").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        cancel = true;
                    }
                });
            });
        if cancel {
            self.prompt = None;
        } else if go {
            let mut p = self.prompt.take().unwrap();
            let mut failed = None;
            if p.remember {
                if let Some(key) = &p.remember_key {
                    match secrets::set(key, &p.password) {
                        Ok(()) => {
                            self.pw_cache.insert(key.clone(), true);
                        }
                        Err(e) => failed = Some(format!("The password wasn't saved: {e:#}")),
                    }
                }
            }
            if p.session.credential_id.is_none() && p.username != p.session.username {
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
            Action::Select(sel) => self.select(sel),
            Action::Edit(id) => {
                self.active_tab = None;
                self.select(Selection::Session(id));
            }
            Action::Connect(s) => self.connect(s),
            Action::Toggle(s) => match self.tab_of(&s.id) {
                // A tab that ended starts again; a live one ends.
                Some(i) if matches!(self.tabs[i].inner.status(), TabStatus::Closed(_)) => self.reconnect_tab(i, false),
                Some(i) => self.close_tab(i),
                None => self.connect(s),
            },
            Action::Disconnect(id) => {
                if let Some(i) = self.tab_of(&id) {
                    self.close_tab(i);
                }
            }
            Action::Reconnect(id) => {
                if let Some(i) = self.tab_of(&id) {
                    self.reconnect_tab(i, false);
                }
            }
            Action::ConnectAs(s) => self.connect_with(s, true),
            Action::Show(id) => {
                self.autosave();
                self.active_tab = self.tab_of(&id);
            }
            Action::Move(id, group) => self.move_session(&id, &group),
            Action::ConnectAll(group) => {
                let mut list: Vec<Session> = self.store.sessions.iter().filter(|s| s.group == group && self.tab_of(&s.id).is_none()).cloned().collect();
                list.sort_by_key(|s| s.name.to_lowercase());
                self.queue.extend(list);
            }
            Action::DisconnectAll(group) => {
                // By the folder the session is in now, not when it was opened.
                while let Some(i) = self.tabs.iter().position(|t| self.store.sessions.iter().any(|s| s.id == t.session.id && s.group == group)) {
                    self.close_tab(i);
                }
            }
            Action::FolderName(session, old) => self.folder_dialog = Some(FolderDialog { session, name: old.clone(), old }),
            Action::AskDelete(id) => {
                self.active_tab = None;
                self.select(Selection::Session(id));
                self.confirm_delete = true;
            }
            Action::NewSession(_) | Action::EditNew(_) => {
                self.autosave();
                let s = match a {
                    Action::EditNew(s) => s,
                    Action::NewSession(group) => Session { group: group.unwrap_or_default(), ..Session::default() },
                    _ => unreachable!(),
                };
                self.active_tab = None;
                self.selection = Selection::Session(s.id.clone());
                self.edit_session = Some(s);
                self.edit_cred = None;
                self.pw_buffer.zeroize();
                self.confirm_delete = false;
            }
            Action::NewCredential => {
                self.autosave();
                let c = Credential::default();
                self.selection = Selection::Credential(c.id.clone());
                self.edit_cred = Some(c);
                self.edit_session = None;
                self.pw_buffer.zeroize();
                self.confirm_delete = false;
            }
            Action::Duplicate(id) => {
                self.autosave(); // copy what is in the editor
                if let Some(orig) = self.store.sessions.iter().find(|s| s.id == id).cloned() {
                    let copy = Session { id: store::new_id(), name: format!("{} (copy)", orig.name), ..orig };
                    self.store.sessions.push(copy.clone());
                    self.save_store();
                    self.select(Selection::Session(copy.id));
                }
            }
            Action::DeleteSession(id) => {
                if let Some(i) = self.tab_of(&id) {
                    self.close_tab(i);
                }
                if self.prompt.as_ref().is_some_and(|p| p.session.id == id) {
                    self.prompt = None; // or it would still connect
                }
                // Without the session there would be no way left to remove it.
                if !self.forget_password(&secrets::session_key(&id)) {
                    return;
                }
                #[cfg(any(windows, target_os = "macos"))]
                crate::cloudpc::forget_deleted(&id);
                audit::log("session.deleted", &format!("session={id}"));
                self.store.sessions.retain(|s| s.id != id);
                self.edit_session = None; // nothing left to save
                if self.save_store() {
                    self.info("Session deleted.");
                }
                self.select(Selection::None);
            }
        }
    }

    fn log_window(&mut self, ctx: &egui::Context) {
        let Some(i) = self.log_view else { return };
        let Some(c) = self.connections.get(i) else {
            self.log_view = None;
            return;
        };
        let lines = c.log.lock().map(|l| l.clone()).unwrap_or_default();
        let mut open = true;
        egui::Window::new(format!("Log: {}", c.name)).open(&mut open).default_size([640.0, 360.0]).show(ctx, |ui| {
            egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                if lines.is_empty() {
                    ui.weak("(no output yet)");
                }
                for l in &lines {
                    ui.monospace(l);
                }
            });
        });
        if !open {
            self.log_view = None;
        }
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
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
        if self.gate.tick(ctx) {
            self.wipe();
            // Text boxes keep undo history, which may hold passwords.
            ctx.data_mut(|d| d.clear());
        }
        if let Some(s) = self.gate.show(ctx) {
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
        if !self.gate.is_unlocked() {
            // Keep native session windows (RDP) from covering the lock screen.
            for t in &mut self.tabs {
                t.inner.hidden();
            }
            return;
        }
        let mut actions = Vec::new();
        // Shortcuts on the Home screen (in a session, keys go to the computer).
        if self.active_tab.is_none() && self.prompt.is_none() && self.folder_dialog.is_none() {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::N)) {
                actions.push(Action::NewSession(None));
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                self.show_tree = true;
                ctx.memory_mut(|m| m.request_focus(egui::Id::new("session-search")));
            }
        }
        if !self.focus_mode {
            self.top_bar(ctx, &mut actions);
            if self.show_tree || self.active_tab.is_none() {
                self.side_panel(ctx, &mut actions);
            }
            if self.active_tab.is_none() {
                self.bottom_panel(ctx);
            }
        }
        self.central(ctx, &mut actions);
        self.login_prompt(ctx);
        self.log_window(ctx);
        self.tab_log_window(ctx);
        if let Some(msg) = self.transfer.show(ctx, frame) {
            if let Some(s) = crate::vault::with(|v| v.store().clone()) {
                self.reload(s);
            }
            self.info(msg);
        }

        for a in actions {
            self.apply(a);
        }

        // "Connect all": the next one once no login prompt is waiting.
        if self.prompt.is_none() && self.connect_queued() {
            ctx.request_repaint();
        }
        self.folder_window(ctx);
        // The vault can lock while the window isn't being drawn.
        crate::vault::with(|v| v.set_draft(self.draft()));

        // Keep connection status/timers fresh.
        if !self.connections.is_empty() || !self.tabs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
}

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
        let password = store::new_id().repeat(2);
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

        // "New credential" keeps unsaved session edits.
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

        // "Disconnect all" goes by the folder the session is in now.
        let now = saved(&app, &id).clone();
        open_fake_tab(&mut app, &now, "h");
        app.move_session(&id, "work");
        app.tabs[0].session.group = "old".into();
        app.apply(Action::DisconnectAll("work".into()));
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
        app.apply(Action::DeleteSession(id.clone()));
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
        app.apply(Action::DeleteSession(id.clone()));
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

/// Not a test: draws the app on a demo vault (RR_DEMO_DIR, see
/// `vault_ui::tests::make_demo_vault`) and saves pictures to RR_SHOTS.
#[cfg(all(test, windows))]
mod shots {
    use super::*;
    use winit::platform::windows::EventLoopBuilderExtWindows;

    fn png(path: &std::path::Path, img: &egui::ColorImage) {
        use std::io::Write;
        fn crc(d: &[u8]) -> u32 {
            let mut c = !0u32;
            for b in d {
                c ^= *b as u32;
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        }
        let [w, h] = img.size;
        let mut raw = Vec::new();
        for y in 0..h {
            raw.push(0);
            for p in &img.pixels[y * w..(y + 1) * w] {
                raw.extend([p.r(), p.g(), p.b()]);
            }
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&raw).unwrap();
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |t: &[u8], d: &[u8]| {
            out.extend((d.len() as u32).to_be_bytes());
            let body = [t, d].concat();
            out.extend(&body);
            out.extend(crc(&body).to_be_bytes());
        };
        let mut ihdr = [(w as u32).to_be_bytes(), (h as u32).to_be_bytes()].concat();
        ihdr.extend([8, 2, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        chunk(b"IDAT", &z.finish().unwrap());
        chunk(b"IEND", &[]);
        std::fs::write(path, out).unwrap();
    }

    struct Shot {
        app: App,
        n: u32,
        step: usize,
        out: PathBuf,
    }

    impl eframe::App for Shot {
        fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            self.app.update(ctx, frame);
            self.n += 1;
            for e in ctx.input(|i| i.raw.events.clone()) {
                if let egui::Event::Screenshot { image, .. } = e {
                    png(&self.out.join(format!("shot{}.png", self.step)), &image);
                    self.step += 1;
                    self.n = 0;
                }
            }
            ctx.request_repaint();
            if self.n != 40 {
                return;
            }
            // Set the scene for the next picture.
            let first = |a: &App, name: &str| a.store.sessions.iter().find(|s| s.name == name).cloned();
            match self.step {
                0 => self.app.gate.pick_no_lock(),
                1 => {
                    if let Some(mut s) = first(&self.app, "Test RDP") {
                        self.app.select(Selection::Session(s.id.clone()));
                        s.notes = "changed".into();
                        self.app.edit_session = Some(s);
                    }
                }
                2 => {
                    if let Some(s) = first(&self.app, "Test SSH") {
                        self.app.select(Selection::None);
                        self.app.connect(s.clone());
                        self.app.active_tab = None;
                        self.app.select(Selection::Session(s.id));
                    }
                }
                3 => self.app.select(Selection::Settings),
                4 => {
                    for name in ["Test RDP", "Test SSH"] {
                        if let Some(x) = first(&self.app, name) {
                            self.app.move_session(&x.id, "Office");
                        }
                    }
                    self.app.select(Selection::None);
                    self.app.folder_dialog = Some(FolderDialog { session: None, old: "Office".into(), name: "Office".into() });
                }
                5 => {
                    self.app.folder_dialog = None;
                    let _ = crate::vault::with(|v| v.set_lock_off(true));
                    self.app.select(Selection::Settings);
                }
                _ => return ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
    }

    #[test]
    #[ignore]
    fn take_pictures() {
        let (Some(dir), Some(out)) = (std::env::var_os("RR_DEMO_DIR"), std::env::var_os("RR_SHOTS")) else { return };
        std::env::set_var("RUSTREMOTE_DATA_DIR", dir);
        let o = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default().with_inner_size([1200.0, 760.0]).with_active(false),
            event_loop_builder: Some(Box::new(|b| {
                b.with_any_thread(true);
            })),
            ..Default::default()
        };
        let out = PathBuf::from(out);
        eframe::run_native("rr-shots", o, Box::new(move |cc| Ok(Box::new(Shot { app: App::new(cc), n: 0, step: 0, out })))).unwrap();
    }
}
