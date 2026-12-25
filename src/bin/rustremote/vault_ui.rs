//! egui screens for the vault: create / unlock gate, idle auto-lock, and the
//! settings section.

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Color32, RichText};
use zeroize::Zeroize;

use crate::audit;
use crate::passkey;
use crate::store::{self, Store};
use crate::winsec::{self, SYSTEM};
use crate::vault::{self, check_new_password, KdfParams, NewKey, Vault, MIN_PASSWORD_LEN};

enum Mode {
    Create { migrating: bool },
    Unlock,
    Unlocked,
}

/// The vault was opened with a password shorter than today's minimum.
static SHORT_PASSWORD: AtomicBool = AtomicBool::new(false);

/// Something to tell once the vault is open (read by the app).
static NOTICE: Mutex<Option<String>> = Mutex::new(None);

pub fn take_notice() -> Option<String> {
    NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Locks the vault. If an edit couldn't be saved, that is told after the next
/// unlock.
fn save_and_lock(g: &mut Option<Vault>) {
    if let Err(e) = vault::lock_in(g) {
        *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("Your last edit was lost: it couldn't be saved when the vault locked ({e:#})."));
    }
}

/// How long nobody used the app: the longer of the two clocks. A calendar clock
/// that was set back says nothing.
fn idle_time(running: Duration, last_seen: SystemTime, now: SystemTime) -> Duration {
    running.max(now.duration_since(last_seen).unwrap_or_default())
}

/// A recovery code as it was shown, from however it was typed: case and
/// dashes don't matter. None if it doesn't look like one.
pub(crate) fn as_code(typed: &str) -> Option<zeroize::Zeroizing<String>> {
    let clean: zeroize::Zeroizing<String> = zeroize::Zeroizing::new(typed.chars().filter(|c| *c != '-' && *c != ' ').map(|c| c.to_ascii_uppercase()).collect());
    // Only the letters codes are made of: no I, O, 0 or 1.
    if clean.len() != 25 || !clean.chars().all(|c| c.is_ascii_alphanumeric() && !"IO01".contains(c)) {
        return None;
    }
    let mut s = zeroize::Zeroizing::new(String::with_capacity(29));
    for (i, c) in clean.chars().enumerate() {
        if i > 0 && i % 5 == 0 {
            s.push('-');
        }
        s.push(c);
    }
    Some(s)
}

/// Is this the master password, or the code that serves as one?
fn is_master(v: &Vault, typed: &str) -> bool {
    v.verify(typed) || as_code(typed).is_some_and(|c| v.verify(&c))
}

/// Opens with what was typed: as it is, else read as a recovery code. With
/// `code`, this is the way in when the passkey is required. Also returns the
/// spelling that worked.
fn open_typed(dir: &std::path::Path, typed: &str, code: Option<&str>) -> Result<(Vault, zeroize::Zeroizing<String>), vault::OpenError> {
    let open = |pw: &str| match code {
        Some(c) => Vault::open_recovery(dir, pw, c),
        None => Vault::open(dir, pw),
    };
    match open(typed) {
        Ok(v) => Ok((v, zeroize::Zeroizing::new(typed.to_string()))),
        Err(e) => match as_code(typed).filter(|c| **c != typed) {
            Some(c) => open(&c).map(|v| (v, c)).map_err(|_| e),
            None => Err(e),
        },
    }
}

/// A recovery code that also works as a master password.
fn new_code() -> zeroize::Zeroizing<String> {
    loop {
        let c = vault::new_recovery_code();
        if check_new_password(&c).is_ok() {
            return c;
        }
    }
}

/// Wrong passwords allowed before each further try has to wait.
const FREE_TRIES: u32 = 3;

/// Wait after `fails` wrong passwords in a row: 2 s, 4 s, ... up to a minute.
fn throttle(fails: u32) -> Duration {
    if fails < FREE_TRIES {
        Duration::ZERO
    } else {
        Duration::from_secs((2u64 << (fails - FREE_TRIES).min(5)).min(60))
    }
}

/// Locks the vault when Windows is locked, even if the window isn't being drawn.
pub fn watch_windows_lock(ctx: egui::Context) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(2));
        if winsec::workstation_locked() {
            let mut g = vault::guard();
            if g.as_ref().is_some_and(|v| v.lock_with_windows()) {
                save_and_lock(&mut g);
                drop(g);
                audit::log("vault.locked", if cfg!(windows) { "reason=windows-locked" } else { "reason=screen-locked" });
                ctx.request_repaint();
            }
        }
    });
}

type Job = Receiver<Result<Vault, String>>;

/// How a new vault gets unlocked.
#[derive(Clone, Copy, PartialEq)]
enum Unlock {
    /// Windows Hello or Touch ID, with a recovery code.
    Hello,
    Password,
    /// Not at all: no lock, with a recovery code for another computer.
    Never,
}

pub struct VaultGate {
    dir: PathBuf,
    mode: Mode,
    pw: String,
    pw2: String,
    error: Option<String>,
    pending: Option<(Job, &'static str)>,
    auto_tried: bool,
    focus_pending: bool,
    last_activity: Instant,
    /// The same moment on the calendar clock: the other one can stand still
    /// while a Mac sleeps.
    last_seen: SystemTime,
    show_pw: bool,
    fails: u32,
    wait_until: Instant,
    methods: vault::Methods,
    /// Asking for password and recovery code, because no passkey is at hand.
    recovering: bool,
    /// New vault: how it will be unlocked.
    how: Unlock,
    code: Option<zeroize::Zeroizing<String>>,
    code_saved: bool,
    /// Windows Hello was offered since the last lock, when the user came back.
    offered: bool,
    locked_at: Instant,
}

impl Default for VaultGate {
    fn default() -> Self {
        Self::new()
    }
}

impl VaultGate {
    pub fn new() -> Self {
        let dir = store::data_dir();
        vault::drop_unlock_file(&dir, rustremote::policy::get().no_windows_unlock);
        let mode = if vault::vault_exists(&dir) { Mode::Unlock } else { Mode::Create { migrating: vault::legacy_exists(&dir) } };
        Self { methods: vault::methods(&dir), recovering: false, how: if passkey::unavailable().is_none() { Unlock::Hello } else { Unlock::Password }, code: None, code_saved: false, offered: false, locked_at: Instant::now(), dir, mode, pw: String::new(), pw2: String::new(), error: None, pending: None, auto_tried: false, focus_pending: true, last_activity: Instant::now(), last_seen: SystemTime::now(), show_pw: false, fails: 0, wait_until: Instant::now() }
    }

    /// For measurements, with a vault that is already open.
    #[cfg(all(test, windows))]
    pub fn already_unlocked(&mut self) {
        self.mode = Mode::Unlocked;
    }

    #[cfg(all(test, windows))]
    pub fn pick_no_lock(&mut self) {
        self.how = Unlock::Never;
    }

    /// For tests that installed a vault themselves.
    #[cfg(test)]
    pub fn set_unlocked(&mut self) {
        self.mode = Mode::Unlocked;
        self.active_ago(Duration::ZERO);
    }

    pub fn is_unlocked(&self) -> bool {
        matches!(self.mode, Mode::Unlocked)
    }

    fn clear_inputs(&mut self) {
        self.pw.zeroize();
        self.pw2.zeroize();
    }

    fn spawn(&mut self, ctx: &egui::Context, label: &'static str, f: impl FnOnce() -> Result<Vault, String> + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = f();
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.pending = Some((rx, label));
        self.error = None;
    }

    /// Call once per frame before drawing the normal UI. Returns the Store the
    /// moment the vault gets unlocked/created. While locked it draws the gate
    /// in the CentralPanel; the caller should then skip its own UI
    /// (`!gate.is_unlocked()`).
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Store> {
        if self.is_unlocked() {
            return None;
        }
        // Collect a finished background job.
        if let Some((rx, _)) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(v)) => {
                    let store = v.store().clone();
                    vault::install(v);
                    self.fails = 0;
                    self.show_pw = false;
                    // The default folder is ours alone; one the user picked may not be.
                    if std::env::var_os("RUSTREMOTE_DATA_DIR").is_none() {
                        winsec::make_private(&self.dir);
                    }
                    vault::tighten(&self.dir);
                    self.pending = None;
                    self.mode = Mode::Unlocked;
                    self.code = None;
                    self.clear_inputs();
                    // Text boxes keep undo history, which holds what was typed.
                    ctx.data_mut(|d| d.clear());
                    self.active_ago(Duration::ZERO);
                    return Some(store);
                }
                Ok(Err(e)) => {
                    if e != passkey::CANCELLED {
                        self.fails += 1;
                        self.wait_until = Instant::now() + throttle(self.fails);
                    }
                    self.error = Some(e);
                    self.pending = None;
                    self.focus_pending = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.error = Some("Unlock was interrupted.".into());
                    self.pending = None;
                }
            }
        }
        // Silent "unlock with Windows" once at startup.
        if matches!(self.mode, Mode::Unlock) && !self.auto_tried && self.pending.is_none() {
            self.auto_tried = true;
            if vault::windows_unlock_available(&self.dir) {
                self.start_windows_unlock(ctx);
            } else if self.methods.passkey {
                self.offered = true;
                self.start_passkey_unlock(ctx);
            }
        }
        // Locked while away: Windows Hello comes up as soon as you're back.
        let back = ctx.input(|i| !i.events.is_empty() || i.pointer.any_down());
        if matches!(self.mode, Mode::Unlock) && self.methods.passkey && !self.offered && !self.recovering && self.pending.is_none() && back && self.locked_at.elapsed() > Duration::from_secs(2) {
            self.offered = true;
            self.start_passkey_unlock(ctx);
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space((ui.available_height() * 0.12).max(20.0));
                ui.set_max_width(420.0);
                ui.heading("RustRemote");
                ui.weak(concat!("v", env!("CARGO_PKG_VERSION")));
                ui.add_space(8.0);
                match self.mode {
                    Mode::Create { migrating } => self.create_screen(ui, ctx, migrating),
                    Mode::Unlock => self.unlock_screen(ui, ctx),
                    Mode::Unlocked => {}
                }
            });
        });
        None
    }

    fn start_windows_unlock(&mut self, ctx: &egui::Context) {
        let dir = self.dir.clone();
        self.spawn(ctx, if cfg!(windows) { "Unlocking with Windows..." } else { "Unlocking with this Mac..." }, move || {
            let r = Vault::open_windows(&dir).map_err(|e| e.to_string());
            audit::log(if r.is_ok() { "vault.unlocked" } else { "vault.unlock_failed" }, if cfg!(windows) { "method=windows" } else { "method=keychain" });
            r
        });
    }

    fn start_passkey_unlock(&mut self, ctx: &egui::Context) {
        let dir = self.dir.clone();
        self.spawn(ctx, "Waiting for your passkey...", move || {
            let r = Vault::open_passkey(&dir, passkey::open).map_err(|e| format!("{e:#}"));
            audit::log(if r.is_ok() { "vault.unlocked" } else { "vault.unlock_failed" }, "method=passkey");
            r
        });
    }

    fn busy(&self) -> Option<&'static str> {
        self.pending.as_ref().map(|(_, l)| *l)
    }

    /// Time left before another password may be tried.
    fn waiting(&self) -> Option<Duration> {
        self.wait_until.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
    }

    fn password_field(&mut self, ui: &mut egui::Ui, which: u8, hint: &str, enabled: bool) -> egui::Response {
        let focus = which == 0 && self.focus_pending && enabled;
        let text = if which == 0 { &mut self.pw } else { &mut self.pw2 };
        let r = ui.add_enabled(enabled, egui::TextEdit::singleline(text).password(!self.show_pw).hint_text(hint).desired_width(320.0));
        if focus {
            r.request_focus();
            self.focus_pending = false;
        }
        r
    }

    fn create_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, migrating: bool) {
        ui.label(RichText::new("Create your vault").size(18.0));
        ui.add_space(6.0);
        if migrating {
            ui.label("Found an existing sessions.json from an earlier version: your sessions, credentials and saved passwords (from Windows Credential Manager) will be imported into the encrypted vault. The old sessions.json is kept as sessions.json.migrated.");
        } else {
            ui.label("All sessions, credentials and passwords are stored in one encrypted file.");
        }
        ui.add_space(8.0);
        let idle = self.busy().is_none();
        let hello_ok = passkey::unavailable().is_none();
        ui.label(RichText::new("How do you want to unlock it?").strong());
        ui.add_enabled_ui(idle, |ui| {
            let (name, how) = if cfg!(windows) { ("Windows Hello", "face, fingerprint or PIN") } else { ("Touch ID", "or your Mac's login password") };
            ui.add_enabled_ui(hello_ok, |ui| ui.radio_value(&mut self.how, Unlock::Hello, format!("{name} ({how}): nothing to type")))
                .response
                .on_disabled_hover_text(passkey::unavailable().unwrap_or(""));
            ui.radio_value(&mut self.how, Unlock::Password, "A master password");
            if vault::lock_off_allowed() {
                ui.radio_value(&mut self.how, Unlock::Never, "No lock: it is always open for me on this computer");
            }
        });
        ui.add_space(8.0);

        let mut submit = false;
        if self.how != Unlock::Password {
            let never = self.how == Unlock::Never;
            let code = self.code.get_or_insert_with(new_code).clone();
            let quick = if cfg!(windows) { "Windows Hello" } else { "Touch ID" };
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Your recovery code").strong());
                ui.label(if never {
                    "It opens the vault on another computer, or if your account on this one is reset. Write it down and keep it away from this computer. It is shown only now."
                } else {
                    "It opens the vault when your passkey can't, for example on a new computer. Write it down and keep it away from this computer. It is shown only now."
                });
                if !never {
                    ui.weak(format!("You'll unlock with {quick}; this code is the way in without it."));
                }
                ui.label("It is also your master password. Keep it, even if you later turn on \"Require the passkey\" and get a second code.");
                ui.add(egui::Label::new(RichText::new(code.as_str()).monospace().size(18.0)).selectable(true));
                ui.checkbox(&mut self.code_saved, "I have saved the recovery code");
            });
            if never {
                ui.colored_label(AMBER, NO_LOCK_RISK);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.add_space(ui.available_width() / 2.0 - 60.0);
                submit = ui.add_enabled(idle && self.code_saved, egui::Button::new(if migrating { "Create vault and import" } else { "Create vault" })).clicked();
            });
            if submit {
                let dir = self.dir.clone();
                let working = if never { "Creating vault..." } else if cfg!(windows) { "Creating vault... then follow the Windows Hello dialog" } else { "Creating vault... then follow the Touch ID dialog" };
                self.spawn(ctx, working, move || {
                    let mut v = Vault::create(&dir, &code, KdfParams::DEFAULT, migrating).map_err(|e| format!("{e:#}"))?;
                    audit::log("vault.created", if migrating { "imported=yes" } else { "imported=no" });
                    if never {
                        let r = v.set_lock_off(true);
                        audit::log("vault.lock_off", if r.is_ok() { "enabled=yes" } else { "enabled=failed" });
                        if let Err(e) = r {
                            *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("The vault was created, but its lock couldn't be turned off ({e:#}). The recovery code unlocks it."));
                        }
                        return Ok(v);
                    }
                    let challenge = v.passkey_challenge();
                    let name = if cfg!(windows) { "Windows Hello" } else { "This Mac" };
                    let r = passkey::create(&challenge, passkey::Place::ThisComputer).and_then(|made| v.add_passkey(&format!("{name}, added {}", &audit::timestamp()[..10]), &challenge, &made));
                    audit::log("vault.passkey_added", if r.is_ok() { "result=ok" } else { "result=failed" });
                    if let Err(e) = r {
                        *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("The vault was created, but {name} wasn't added ({e:#}). Until you add it in Settings > Storage, the recovery code unlocks the vault."));
                    }
                    Ok(v)
                });
            }
            self.status_lines(ui);
            return;
        }

        ui.colored_label(Color32::from_rgb(230, 170, 60), "There is NO way to recover a forgotten master password. If you lose it, the vault's contents are gone for good.");
        ui.add_space(10.0);
        let r1 = self.password_field(ui, 0, &format!("Master password (min {MIN_PASSWORD_LEN} characters)"), idle);
        ui.add_space(4.0);
        let r2 = self.password_field(ui, 1, "Confirm master password", idle);
        ui.checkbox(&mut self.show_pw, "Show password");
        ui.weak("Four or more unrelated words are strong and easy to remember. Pasting from a password manager works too.");
        let enter = (r1.lost_focus() || r2.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            ui.add_space(ui.available_width() / 2.0 - 60.0);
            if ui.add_enabled(idle, egui::Button::new(if migrating { "Create vault and import" } else { "Create vault" })).clicked() {
                submit = true;
            }
        });
        if (enter && idle) || submit {
            if let Err(e) = check_new_password(&self.pw) {
                self.error = Some(e.to_string());
            } else if self.pw != self.pw2 {
                self.error = Some("The two passwords don't match.".into());
            } else {
                let (dir, mut pw) = (self.dir.clone(), self.pw.clone());
                self.spawn(ctx, if migrating { "Creating vault and importing..." } else { "Creating vault..." }, move || {
                    let r = Vault::create(&dir, &pw, KdfParams::DEFAULT, migrating).map_err(|e| format!("{e:#}"));
                    pw.zeroize();
                    if r.is_ok() {
                        audit::log("vault.created", if migrating { "imported=yes" } else { "imported=no" });
                    }
                    r
                });
            }
        }
        self.status_lines(ui);
    }

    fn unlock_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.label(RichText::new("Vault locked").size(18.0));
        ui.add_space(10.0);
        let waiting = self.waiting();
        let idle = self.busy().is_none() && waiting.is_none();
        if self.methods.passkey {
            let label = if cfg!(windows) { "Unlock with Windows Hello" } else { "Unlock with Touch ID" };
            if ui.add_enabled(idle, egui::Button::new(RichText::new(label).size(16.0))).on_hover_text("Or another passkey of this vault").clicked() {
                self.start_passkey_unlock(ctx);
            }
            ui.add_space(10.0);
        }
        let code_needed = !self.methods.password;
        if code_needed && !self.recovering {
            if ui.add_enabled(idle, egui::Button::new("Use the recovery code instead")).clicked() {
                self.recovering = true;
                self.focus_pending = true;
            }
            self.status_lines(ui);
            return;
        }
        if code_needed {
            ui.label("You need both: your master password (if you never chose one, it is the recovery code you got when the vault was created) and the recovery code from turning on \"Require the passkey\".");
        }
        let hint = if code_needed { "Master password (or first recovery code)" } else { "Master password or recovery code" };
        let r = self.password_field(ui, 0, hint, self.busy().is_none());
        let mut enter = r.lost_focus();
        if code_needed {
            enter |= self.password_field(ui, 1, "\"Require the passkey\" recovery code", self.busy().is_none()).lost_focus();
        }
        ui.checkbox(&mut self.show_pw, "Show password");
        let enter = enter && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.add_space(8.0);
        let mut win = false;
        let mut go = false;
        ui.horizontal(|ui| {
            ui.add_space(ui.available_width() / 2.0 - 110.0);
            go = ui.add_enabled(idle, egui::Button::new("Unlock")).clicked();
            if vault::windows_unlock_available(&self.dir) {
                win = ui.add_enabled(idle, egui::Button::new(format!("Unlock with {SYSTEM}"))).clicked();
            }
        });
        if win {
            self.start_windows_unlock(ctx);
        } else if (enter || go) && idle {
            if self.pw.is_empty() {
                self.error = Some("Enter your master password.".into());
            } else {
                let (dir, mut pw) = (self.dir.clone(), self.pw.clone());
                let mut code = self.pw2.clone();
                self.spawn(ctx, "Unlocking...", move || {
                    let r = open_typed(&dir, &pw, code_needed.then_some(code.as_str()));
                    code.zeroize();
                    let r = r.map(|(mut v, used)| {
                        SHORT_PASSWORD.store(used.chars().count() < MIN_PASSWORD_LEN, Ordering::Relaxed);
                        if let Ok(true) = v.upgrade_kdf(&used) {
                            audit::log("vault.kdf_upgraded", "");
                        }
                        v
                    });
                    let r = r.map_err(|e| e.to_string());
                    pw.zeroize();
                    audit::log(if r.is_ok() { "vault.unlocked" } else { "vault.unlock_failed" }, if code_needed { "method=recovery-code" } else { "method=password" });
                    r
                });
            }
        }
        if let Some(d) = waiting {
            ui.label(format!("Too many wrong passwords. Try again in {} s.", d.as_secs() + 1));
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        self.status_lines(ui);
    }

    fn status_lines(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        if let Some(l) = self.busy() {
            ui.horizontal(|ui| {
                ui.add_space(ui.available_width() / 2.0 - 90.0);
                ui.spinner();
                ui.label(l);
            });
        }
        if let Some(e) = &self.error {
            ui.colored_label(Color32::from_rgb(235, 90, 90), e);
        }
    }

    /// Call once per frame. Drops the key and decrypted data after the idle
    /// timeout, or notices that the vault was locked elsewhere (Lock now).
    /// Returns true on the frame the app went (back) to the locked state: the
    /// caller must wipe its copy of the Store.
    pub fn tick(&mut self, ctx: &egui::Context) -> bool {
        if !self.is_unlocked() {
            return false;
        }
        if !vault::is_unlocked() {
            self.go_locked();
            return true;
        }
        if ctx.input(|i| !i.events.is_empty() || i.pointer.any_down()) {
            self.active_ago(Duration::ZERO);
        }
        // Typing in an embedded RDP session never reaches egui.
        if let Some(d) = winsec::idle_while_in_front() {
            self.active_ago(d);
        }
        let minutes = vault::with(|v| v.auto_lock_minutes()).unwrap_or(0);
        if minutes > 0 {
            if idle_time(self.last_activity.elapsed(), self.last_seen, SystemTime::now()) >= Duration::from_secs(minutes as u64 * 60) {
                save_and_lock(&mut vault::guard());
                audit::log("vault.locked", "reason=idle");
                self.go_locked();
                return true;
            }
            ctx.request_repaint_after(Duration::from_secs(10));
        }
        false
    }

    /// Somebody used the app this long ago.
    pub(crate) fn active_ago(&mut self, ago: Duration) {
        if let Some(t) = Instant::now().checked_sub(ago).filter(|t| *t >= self.last_activity) {
            self.last_activity = t;
            self.last_seen = SystemTime::now().checked_sub(ago).unwrap_or(self.last_seen);
        }
    }

    /// Lock immediately (e.g. from a menu).
    #[allow(dead_code)]
    pub fn lock_now(&mut self) {
        save_and_lock(&mut vault::guard());
        self.go_locked();
    }

    fn go_locked(&mut self) {
        self.mode = Mode::Unlock;
        self.methods = vault::methods(&self.dir);
        self.recovering = false;
        self.auto_tried = true; // no silent re-unlock after a lock
        self.offered = false;
        self.locked_at = Instant::now();
        self.focus_pending = true;
        self.error = None;
        self.show_pw = false;
        self.clear_inputs();
    }
}

// ---------------------------------------------------------------- settings

#[derive(Default)]
struct ChangePw {
    old: String,
    new: String,
    confirm: String,
    msg: Option<(String, bool)>,
    job: Option<Receiver<Result<NewKey, String>>>,
    /// Turning on Windows unlock: waiting for the master password.
    asking: bool,
    /// The log as last read: (file size, entries, intact).
    log: Option<(u64, Vec<audit::Entry>, bool)>,
    /// What to do with passkeys once the master password is confirmed.
    pk_ask: Option<PasskeyChange>,
    pk_pw: String,
    pk_job: Option<PasskeyJob>,
    /// A new recovery code, shown until the user has saved it.
    code: Option<zeroize::Zeroizing<String>>,
    code_saved: bool,
    pk_msg: Option<(String, bool)>,
    /// Confirming with Windows Hello instead of the password.
    hello_job: Option<ProofJob>,
    /// Trying the passkey before it becomes required.
    prove_job: Option<ProofJob>,
    /// A new recovery code in place of a lost master password.
    renew: Option<Renew>,
    /// Turning the lock off: waiting for the user to confirm.
    off_ask: bool,
    off_msg: Option<(String, bool)>,
}

/// A new passkey, and the challenge it was made for.
type PasskeyJob = (passkey::Place, Receiver<Result<([u8; 32], passkey::Created), String>>);

type ProofJob = Receiver<Result<vault::Proof, String>>;

/// Steps of replacing the master password with a new recovery code.
enum Renew {
    Confirming(ProofJob),
    /// The code, and whether the user says it is saved.
    Showing(zeroize::Zeroizing<String>, vault::Proof, bool),
    Saving(Receiver<Result<NewKey, String>>, vault::Proof),
}

/// Shows the system's passkey dialog on another thread.
fn prove(ui: &egui::Ui) -> ProofJob {
    let (tx, rx) = channel();
    let (dir, ctx) = (store::data_dir(), ui.ctx().clone());
    std::thread::spawn(move || {
        let _ = tx.send(Vault::prove_passkey(&dir, passkey::open).map_err(|e| format!("{e:#}")));
        ctx.request_repaint();
    });
    rx
}

/// Does this change need the master password, and not only the passkey? It
/// does when afterwards the password may be the only way in, or one of the two.
fn needs_password(v: &Vault, what: PasskeyChange) -> bool {
    match what {
        PasskeyChange::Require(on) => on,
        PasskeyChange::Remove(n) => v.is_last_local_passkey(n),
        PasskeyChange::Add(_) => false,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum PasskeyChange {
    Add(passkey::Place),
    Remove(usize),
    Require(bool),
}

impl ChangePw {
    /// Drops what was typed or asked for to confirm something: an answer that
    /// arrives later must not confirm something else.
    fn forget_confirmation(&mut self) {
        self.hello_job = None;
        self.pk_pw.zeroize();
    }

    /// The system dialog's answer, once there is one. It counts only where a
    /// passkey is enough.
    fn hello_answer(&mut self, allowed: bool) -> Option<bool> {
        match self.hello_job.as_ref()?.try_recv() {
            Ok(r) => {
                self.hello_job = None;
                allowed.then_some(r.is_ok())
            }
            Err(TryRecvError::Disconnected) => {
                self.hello_job = None;
                None
            }
            Err(TryRecvError::Empty) => None,
        }
    }

    fn wipe(&mut self) {
        self.old.zeroize();
        self.new.zeroize();
        self.confirm.zeroize();
        self.pk_pw.zeroize();
    }
}
impl Drop for ChangePw {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// Settings section drawn from the app's settings page. Locks the global
/// vault itself; the app notices via `VaultGate::tick`.
pub fn settings_section(ui: &mut egui::Ui) {
    let mut guard = vault::guard();
    let lock = match guard.as_mut() {
        Some(v) => settings_ui(ui, v),
        None => false,
    };
    if lock {
        save_and_lock(&mut guard);
        audit::log("vault.locked", "reason=manual");
    }
}

const NO_LOCK_RISK: &str = "Anyone using this computer while you're signed in, and any program running as you, can then use your saved passwords.";

/// Asks for the password or, if `allow_hello`, Windows Hello. True once confirmed.
fn confirm(ui: &mut egui::Ui, v: &Vault, st: &mut ChangePw, cancelled: &mut bool, allow_hello: bool) -> bool {
    let mut ok = false;
    let hello = allow_hello && !v.passkeys().is_empty() && passkey::unavailable().is_none();
    ui.horizontal(|ui| {
        let r = ui.add(egui::TextEdit::singleline(&mut st.pk_pw).password(true).hint_text("Master password or recovery code").desired_width(260.0));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ui.button("Continue").clicked() || enter {
            ok = is_master(v, &st.pk_pw);
            st.pk_pw.zeroize();
            if !ok {
                st.pk_msg = Some(("That password is wrong.".into(), true));
            }
        }
        let label = if cfg!(windows) { "Confirm with Windows Hello" } else { "Confirm with Touch ID" };
        if hello && st.hello_job.is_none() && ui.button(label).clicked() {
            st.hello_job = Some(prove(ui));
        }
        if ui.button("Cancel").clicked() {
            *cancelled = true;
            st.forget_confirmation();
        }
    });
    if let Some(yes) = st.hello_answer(hello) {
        ok |= yes;
        if !yes {
            st.pk_msg = Some(("That didn't work. Try again, or use the password.".into(), true));
        }
    }
    if st.hello_job.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Follow the system dialog...");
        });
    }
    ok
}

/// When the vault locks, while its lock is on.
fn lock_settings(ui: &mut egui::Ui, v: &mut Vault, st: &mut ChangePw, policy: &rustremote::policy::Policies) {
    let mut win = v.windows_unlock_enabled() && !policy.no_windows_unlock;
    if ui.add_enabled(!policy.no_windows_unlock && !v.passkey_required(), egui::Checkbox::new(&mut win, if cfg!(windows) { "Unlock with Windows on this PC (no password prompt)" } else { "Unlock with this Mac's keychain (no password prompt)" })).changed() {
        st.asking = win;
        st.msg = None;
        if !win {
            st.msg = Some(match v.turn_off_windows_unlock() {
                Ok(()) => {
                    audit::log("vault.windows_unlock", "enabled=no");
                    (format!("Unlocking with {SYSTEM} is off."), false)
                }
                Err(e) => (format!("{e:#}"), true),
            });
        }
    }
    if cfg!(target_os = "macos") {
        ui.weak(MAC_KEYCHAIN_NOTE);
    }
    if st.asking {
        ui.weak("Any program running under your account could then open the vault. Enter the master password to turn it on:");
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut st.old).password(true).hint_text("Master password").desired_width(260.0));
            if ui.button("Turn on").clicked() {
                let r = if is_master(v, &st.old) { v.set_windows_unlock(true) } else { Err(anyhow::anyhow!("The master password is wrong.")) };
                audit::log("vault.windows_unlock", if r.is_ok() { "enabled=yes" } else { "enabled=refused" });
                st.asking = r.is_err();
                st.old.zeroize();
                st.msg = Some(match r {
                    Ok(()) => (format!("Unlocking with {SYSTEM} is on, for this user only."), false),
                    Err(e) => (format!("{e:#}"), true),
                });
            }
            if ui.button("Cancel").clicked() {
                st.asking = false;
                st.old.zeroize();
            }
        });
    }

    ui.horizontal(|ui| {
        ui.label("Auto-lock after");
        let mut m = v.auto_lock_minutes();
        let drag = ui.add(egui::DragValue::new(&mut m).range(if policy.max_auto_lock.is_some() { 1 } else { 0 }..=policy.max_auto_lock.unwrap_or(1440)).suffix(" min"));
        if drag.changed() {
            if let Err(e) = v.set_auto_lock_minutes(m) {
                st.msg = Some((format!("{e:#}"), true));
            }
        }
        if drag.drag_stopped() || drag.lost_focus() {
            v.log_auto_lock();
        }
        match policy.max_auto_lock {
            Some(m) => ui.weak(format!("(your organization allows up to {m})")),
            None => ui.weak("(0 = never)"),
        };
    });
    if v.auto_lock_minutes() == 0 || v.auto_lock_minutes() > 15 {
        ui.colored_label(Color32::from_rgb(230, 170, 60), "Security guidelines recommend 15 minutes or less.");
    }
    let mut lw = v.lock_with_windows();
    if ui.add_enabled(!policy.lock_with_windows, egui::Checkbox::new(&mut lw, format!("Lock the vault when {} is locked (open sessions keep running)", if cfg!(windows) { "Windows" } else { "the screen" }))).changed() {
        if let Err(e) = v.set_lock_with_windows(lw) {
            st.msg = Some((format!("{e:#}"), true));
        }
    }
}

/// Returns true if "Lock now" was pressed (caller drops the vault).
pub fn settings_ui(ui: &mut egui::Ui, v: &mut Vault) -> bool {
    let id = ui.id().with("vault-change-pw");
    let state: Arc<Mutex<ChangePw>> = ui.data_mut(|d| d.get_temp_mut_or_insert_with(id, || Arc::new(Mutex::new(ChangePw::default()))).clone());
    let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
    let mut lock = false;

    ui.add_space(12.0);
    ui.strong("Vault (encryption)");
    ui.separator();
    ui.label(format!("Encrypted file: {}", store::data_file().display()));

    let policy = rustremote::policy::get();
    if policy.any() {
        ui.colored_label(Color32::from_rgb(230, 170, 60), "Some settings are managed by your organization.");
    }
    let mut off = v.lock_off();
    let can = off || (vault::lock_off_allowed() && !v.passkey_required());
    if ui
        .add_enabled(can, egui::Checkbox::new(&mut off, "Turn off the vault lock (never ask me to unlock it on this computer)"))
        .on_disabled_hover_text(if v.passkey_required() { "Turn off \"Require the passkey\" first." } else { "Your organization's policy doesn't allow this." })
        .changed()
    {
        (st.pk_ask, st.pk_msg, st.off_msg, st.msg, st.asking) = (None, None, None, None, false);
        st.forget_confirmation();
        st.off_ask = off;
        if !off {
            let r = v.set_lock_off(false);
            finish(&mut st, r, "vault.lock_off", "enabled=no", "The vault locks again: after 15 minutes, and with the screen.");
            st.off_msg = st.pk_msg.take();
        }
    }
    if st.off_ask {
        ui.colored_label(AMBER, NO_LOCK_RISK);
        if cfg!(target_os = "macos") {
            ui.weak(MAC_KEYCHAIN_NOTE);
        }
        ui.weak("The file itself stays encrypted. Confirm that it's you, just this once:");
        let mut cancelled = false;
        if confirm(ui, v, &mut st, &mut cancelled, true) {
            st.off_ask = false;
            let r = v.set_lock_off(true);
            finish(&mut st, r, "vault.lock_off", "enabled=yes", "The vault lock is off.");
        } else if cancelled {
            st.off_ask = false;
        }
        if st.pk_msg.is_some() {
            st.off_msg = st.pk_msg.take();
        }
    }
    if let Some((m, err)) = &st.off_msg {
        ui.colored_label(if *err { Color32::from_rgb(235, 90, 90) } else { Color32::from_rgb(110, 200, 120) }, m);
    }
    if !v.lock_off() {
        lock_settings(ui, v, &mut st, policy);
    }
    let old_list = vault::migrated_path(&store::data_dir());
    if old_list.exists() {
        ui.horizontal(|ui| {
            ui.colored_label(Color32::from_rgb(230, 170, 60), "An unencrypted copy of your old session list (no passwords) is still on disk.");
            if ui.button("Delete it").on_hover_text("The vault already contains everything in it.").clicked() {
                match std::fs::remove_file(&old_list) {
                    Ok(()) => audit::log("vault.old_list_deleted", ""),
                    Err(e) => st.msg = Some((format!("Could not delete it: {e}"), true)),
                }
            }
        });
    }

    passkey_settings(ui, v, &mut st);

    ui.add_space(6.0);
    ui.label("Change master password");
    if SHORT_PASSWORD.load(Ordering::Relaxed) {
        ui.colored_label(
            Color32::from_rgb(230, 170, 60),
            format!("Your current master password is shorter than the recommended {MIN_PASSWORD_LEN} characters."),
        );
    }
    let working = st.job.is_some();
    ui.add_enabled_ui(!working, |ui| {
        ui.add(egui::TextEdit::singleline(&mut st.old).password(true).hint_text("Current password or recovery code").desired_width(260.0));
        ui.add(egui::TextEdit::singleline(&mut st.new).password(true).hint_text(format!("New password (min {MIN_PASSWORD_LEN})")).desired_width(260.0));
        ui.add(egui::TextEdit::singleline(&mut st.confirm).password(true).hint_text("Confirm new password").desired_width(260.0));
    });
    if working {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label("Re-encrypting...");
        });
        let res = st.job.as_ref().map(|r| r.try_recv());
        match res {
            Some(Ok(r)) => {
                st.job = None;
                match r.map_err(anyhow::Error::msg).and_then(|nk| v.apply_new_key(nk)) {
                    Ok(()) => {
                        st.wipe();
                        SHORT_PASSWORD.store(false, Ordering::Relaxed);
                        audit::log("vault.password_changed", "");
                        st.msg = Some(("Master password changed.".into(), false));
                    }
                    Err(e) => st.msg = Some((format!("{e:#}"), true)),
                }
            }
            Some(Err(TryRecvError::Disconnected)) => st.job = None,
            _ => ui.ctx().request_repaint_after(Duration::from_millis(100)),
        }
    } else if ui.button("Change password").clicked() {
        if let Err(e) = check_new_password(&st.new) {
            st.msg = Some((e.to_string(), true));
        } else if st.new != st.confirm {
            st.msg = Some(("The new passwords don't match.".into(), true));
        } else {
            let job = v.change_job();
            // A recovery code used as the password may be typed any way.
            let old = match as_code(&st.old) {
                Some(c) if !v.verify(&st.old) && v.verify(&c) => c.to_string(),
                _ => st.old.clone(),
            };
            let new = st.new.clone();
            let (tx, rx) = channel();
            let ctx = ui.ctx().clone();
            std::thread::spawn(move || {
                let (mut old, mut new) = (old, new);
                let r = job.run(&old, &new).map_err(|e| format!("{e:#}"));
                old.zeroize();
                new.zeroize();
                let _ = tx.send(r);
                ctx.request_repaint();
            });
            st.job = Some(rx);
            st.msg = None;
        }
    }
    if let Some((m, err)) = &st.msg {
        ui.colored_label(if *err { Color32::from_rgb(235, 90, 90) } else { Color32::from_rgb(110, 200, 120) }, m);
    }

    ui.add_space(6.0);
    if ui.button("Lock now").clicked() {
        lock = true;
    }
    ui.add_space(6.0);
    log_viewer(ui, v, &mut st);
    lock
}

/// A Mac ties a keychain entry to the exact build of an app without a paid signature.
const MAC_KEYCHAIN_NOTE: &str = "After an update, macOS may ask for your login password to allow this. Keep your master password or recovery code: it always works.";

const AMBER: Color32 = Color32::from_rgb(230, 170, 60);

fn passkey_settings(ui: &mut egui::Ui, v: &mut Vault, st: &mut ChangePw) {
    ui.add_space(6.0);
    ui.label(RichText::new(if cfg!(windows) { "Windows Hello and passkeys" } else { "Touch ID and passkeys" }).strong());
    ui.weak(if v.passkeys().is_empty() {
        "Add one to unlock with your face, fingerprint or PIN instead of typing. It comes up by itself when RustRemote starts and when you come back after a lock."
    } else {
        "It comes up by itself when RustRemote starts and when you come back after a lock."
    });
    if let (Some(why), true) = (passkey::unavailable(), v.passkeys().is_empty()) {
        ui.weak(why);
        return;
    }
    // The passkey dialog is done.
    if let Some((place, r)) = st.pk_job.as_ref().map(|(p, r)| (*p, r.try_recv())) {
        match r {
            Ok(r) => {
                st.pk_job = None;
                let what = match place {
                    passkey::Place::PhoneOrKey => "Phone or security key",
                    _ if cfg!(windows) => "Windows Hello",
                    _ => "This Mac",
                };
                let r = r.map_err(anyhow::Error::msg).and_then(|(challenge, made)| v.add_passkey(&format!("{what}, added {}", &audit::timestamp()[..10]), &challenge, &made));
                audit::log("vault.passkey_added", if r.is_ok() { "result=ok" } else { "result=failed" });
                st.pk_msg = Some(match r {
                    Ok(()) => ("Passkey added. It can now unlock this vault.".into(), false),
                    Err(e) => (format!("{e:#}"), true),
                });
            }
            Err(TryRecvError::Disconnected) => st.pk_job = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    let idle = st.pk_job.is_none() && st.code.is_none() && st.renew.is_none();
    let mut ask = None;
    for (n, s) in v.passkeys().iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("🔑 {}{}", s.name, if s.kind == passkey::KIND { "" } else { " (other kind of computer)" }));
            if ui.add_enabled(idle, egui::Button::new("Remove")).clicked() {
                ask = Some(PasskeyChange::Remove(n));
            }
        });
    }
    if passkey::unavailable().is_none() {
        ui.horizontal(|ui| {
            let (here, hint) = if cfg!(windows) { ("Add Windows Hello...", "Face, fingerprint or PIN on this PC") } else { ("Add this Mac...", "Touch ID or your Mac's login password") };
            if ui.add_enabled(idle, egui::Button::new(here)).on_hover_text(hint).clicked() {
                ask = Some(PasskeyChange::Add(passkey::Place::ThisComputer));
            }
            if cfg!(windows) && ui.add_enabled(idle, egui::Button::new("Add iPhone, Android or security key...")).on_hover_text("Windows shows a QR code to scan with the phone's camera. Bluetooth must be on, on both.").clicked() {
                ask = Some(PasskeyChange::Add(passkey::Place::PhoneOrKey));
            }
        });
    }
    if !v.passkeys().is_empty() {
        let mut req = v.passkey_required();
        let works_here = v.has_local_passkey() && passkey::unavailable().is_none();
        if ui
            .add_enabled(idle && (req || works_here), egui::Checkbox::new(&mut req, "Require the passkey (the master password alone no longer opens the vault)"))
            .on_disabled_hover_text("Add a passkey on this computer first.")
            .changed()
        {
            ask = Some(PasskeyChange::Require(req));
        }
        if v.passkey_required() {
            ui.weak("Without a passkey, you need both the master password (or first recovery code) and the recovery code made when you turned this on. Older copies of the file (backups, synced folders) still open the old way.");
        }
        if works_here && ui.add_enabled(idle, egui::Button::new("New recovery code...")).on_hover_text("If you lost your master password or first recovery code: confirm with your passkey and get a new one.").clicked() {
            st.forget_confirmation();
            (st.pk_ask, st.pk_msg, st.off_ask) = (None, None, false);
            st.renew = Some(Renew::Confirming(prove(ui)));
        }
    }
    if ask.is_some() {
        (st.pk_ask, st.pk_msg, st.off_ask) = (ask, None, false);
        st.forget_confirmation();
    }

    if let (Some(what), true) = (st.pk_ask, idle) {
        let mut cancelled = false;
        // Without the passkey, the master password is needed again. A vault
        // made with Windows Hello has its first recovery code as that password:
        // make sure the user still has it, so Windows Hello won't do here.
        let need_password = needs_password(v, what);
        if need_password {
            if matches!(what, PasskeyChange::Remove(_)) {
                ui.colored_label(AMBER, "This is the last passkey for this computer. After this, only your master password or first recovery code opens the vault here.");
            }
            ui.colored_label(AMBER, "Enter your master password. If you never chose one, it is the recovery code you got when the vault was created. You will still need it afterwards.");
            ui.weak("Lost it? Cancel, and use \"New recovery code\" first.");
        }
        let ok = confirm(ui, v, st, &mut cancelled, !need_password);
        if cancelled {
            st.pk_ask = None;
        }
        if ok && st.pk_ask.is_some() {
                (st.pk_ask, st.pk_msg) = (None, None);
                match what {
                    PasskeyChange::Add(place) => {
                        let challenge = v.passkey_challenge();
                        let (tx, rx) = channel();
                        let ctx = ui.ctx().clone();
                        std::thread::spawn(move || {
                            let _ = tx.send(passkey::create(&challenge, place).map(|c| (challenge, c)).map_err(|e| format!("{e:#}")));
                            ctx.request_repaint();
                        });
                        st.pk_job = Some((place, rx));
                    }
                    PasskeyChange::Require(true) => {
                        st.code = Some(vault::new_recovery_code());
                        st.code_saved = false;
                    }
                    PasskeyChange::Require(false) => finish(st, v.require_passkey(None), "vault.passkey_required", "enabled=no", "The master password opens the vault again."),
                    PasskeyChange::Remove(n) => {
                        let required = v.passkey_required();
                        let r = v.remove_passkey(n);
                        let done = if required && !v.passkey_required() { "Passkey removed. \"Require the passkey\" is now off: the master password opens the vault." } else { "Passkey removed." };
                        finish(st, r, "vault.passkey_removed", "", done);
                    }
                }
        }
    }
    if st.pk_job.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(if cfg!(windows) { "Follow the system's passkey dialog. It asks twice: to make the passkey, and to try it. With a phone, that means scanning twice." } else { "Follow the system's dialog." });
        });
    }
    if let Some(code) = st.code.clone() {
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(RichText::new("Your recovery code").strong());
            ui.label("Write it down and keep it away from this computer. It is shown only now.");
            ui.add(egui::Label::new(RichText::new(code.as_str()).monospace().size(18.0)).selectable(true));
            ui.colored_label(AMBER, "This code does NOT replace your master password or first recovery code. Keep both: without a passkey, the vault opens only with the two together. If you lose your passkeys and either one, nobody can open it.");
            ui.checkbox(&mut st.code_saved, "I have saved this code, and I still have my master password or first recovery code");
            ui.horizontal(|ui| {
                if ui.add_enabled(st.code_saved && st.prove_job.is_none(), egui::Button::new("Require the passkey")).on_hover_text("Your passkey is tried first.").clicked() {
                    // Turning the lock off changes the vault's key, so before the proof.
                    match if v.lock_off() { v.set_lock_off(false) } else { Ok(()) } {
                        Ok(()) => st.prove_job = Some(prove(ui)),
                        Err(e) => st.pk_msg = Some((format!("{e:#}"), true)),
                    }
                }
                if ui.button("Cancel").clicked() {
                    st.code = None;
                    st.prove_job = None;
                }
            });
        });
    }
    match st.prove_job.as_ref().map(|r| r.try_recv()) {
        Some(Ok(proof)) => {
            st.prove_job = None;
            if let Some(code) = st.code.take() {
                match proof {
                    Ok(p) => finish(st, v.require_passkey(Some((&code, &p))), "vault.passkey_required", "enabled=yes", "The passkey is now required."),
                    Err(e) => st.pk_msg = Some((format!("Not turned on, because the passkey didn't work: {e}"), true)),
                }
            }
        }
        Some(Err(TryRecvError::Disconnected)) => st.prove_job = None,
        Some(Err(TryRecvError::Empty)) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Confirm with your passkey...");
            });
        }
        None => {}
    }
    renew_code(ui, v, st);
    if let Some((m, err)) = &st.pk_msg {
        ui.colored_label(if *err { Color32::from_rgb(235, 90, 90) } else { Color32::from_rgb(110, 200, 120) }, m);
    }
}

const NOT_RENEWED: &str = "Nothing changed: your old master password or recovery code still works.";

/// "New recovery code": passkey first, then the code, then it takes effect.
fn renew_code(ui: &mut egui::Ui, v: &mut Vault, st: &mut ChangePw) {
    let fail = |e: String| Some((format!("{e} {NOT_RENEWED}"), true));
    st.renew = match st.renew.take() {
        None => None,
        Some(Renew::Confirming(rx)) => match rx.try_recv() {
            Ok(Ok(proof)) => Some(Renew::Showing(new_code(), proof, false)),
            Ok(Err(e)) => {
                st.pk_msg = fail(e);
                None
            }
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => {
                let mut cancel = false;
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Confirm with your passkey...");
                    cancel = ui.button("Cancel").clicked();
                });
                (!cancel).then_some(Renew::Confirming(rx))
            }
        },
        Some(Renew::Showing(code, proof, mut saved)) => {
            let (mut go, mut cancel) = (false, false);
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Your new recovery code").strong());
                ui.label("Write it down and keep it away from this computer. It is shown only now.");
                ui.add(egui::Label::new(RichText::new(code.as_str()).monospace().size(18.0)).selectable(true));
                ui.colored_label(AMBER, "It replaces your master password (or first recovery code), which stops working once you press the button.");
                if v.passkey_required() {
                    ui.colored_label(AMBER, "The \"Require the passkey\" recovery code stays as it is. Keep both.");
                }
                ui.checkbox(&mut saved, "I have saved this code");
                ui.horizontal(|ui| {
                    go = ui.add_enabled(saved, egui::Button::new("Use this code")).clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if go {
                let (tx, rx) = channel();
                let ctx = ui.ctx().clone();
                std::thread::spawn(move || {
                    let _ = tx.send(vault::derive_new(&code, KdfParams::DEFAULT).map_err(|e| format!("{e:#}")));
                    ctx.request_repaint();
                });
                Some(Renew::Saving(rx, proof))
            } else if cancel {
                st.pk_msg = Some((NOT_RENEWED.into(), false));
                None
            } else {
                Some(Renew::Showing(code, proof, saved))
            }
        }
        Some(Renew::Saving(rx, proof)) => match rx.try_recv() {
            Ok(r) => {
                match r.map_err(anyhow::Error::msg).and_then(|nk| v.reset_password(nk, &proof)) {
                    Ok(()) => {
                        SHORT_PASSWORD.store(false, Ordering::Relaxed);
                        audit::log("vault.password_changed", "method=passkey");
                        st.pk_msg = Some(("Done. The new code is now your master password; the old one no longer works.".into(), false));
                    }
                    Err(e) => st.pk_msg = fail(format!("{e:#}")),
                }
                None
            }
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => {
                ui.spinner();
                Some(Renew::Saving(rx, proof))
            }
        },
    };
}

fn finish(st: &mut ChangePw, r: anyhow::Result<()>, event: &str, detail: &str, done: &str) {
    if r.is_ok() {
        audit::log(event, detail);
    }
    st.pk_msg = Some(match r {
        Ok(()) => (done.into(), false),
        Err(e) => (format!("{e:#}"), true),
    });
}

/// Recent entries of the security log, with session ids shown as names.
fn log_viewer(ui: &mut egui::Ui, v: &Vault, st: &mut ChangePw) {
    let dir = store::data_dir();
    ui.collapsing("Security log", |ui| {
        let size = std::fs::metadata(audit::path(&dir)).map(|m| m.len()).unwrap_or(0);
        if st.log.as_ref().is_none_or(|(n, _, _)| *n != size) {
            let (entries, intact) = audit::read(&dir);
            st.log = Some((size, entries, intact));
        }
        let Some((_, entries, intact)) = &st.log else { return };
        ui.weak(format!("{} (no passwords, host names or user names; times are UTC)", audit::path(&dir).display()));
        if !intact {
            ui.colored_label(Color32::from_rgb(235, 90, 90), "This log has been edited or damaged: its hash chain doesn't add up.");
        }
        egui::ScrollArea::vertical().max_height(220.0).id_salt("security-log").show(ui, |ui| {
            for e in entries.iter().rev().take(200) {
                let mut detail = e.detail.clone();
                for s in v.store().sessions.iter().filter(|s| !s.id.is_empty()) {
                    detail = detail.replace(&s.id, &format!("\"{}\"", s.name));
                }
                ui.monospace(format!("{}  {}  {detail}", e.time, e.event));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_codes_can_be_typed_loosely() {
        let c = new_code();
        assert!(check_new_password(&c).is_ok());
        assert_eq!(as_code(&c).as_deref(), Some(&*c));
        let loose: String = c.to_lowercase().replace('-', " ");
        assert_eq!(as_code(&loose).as_deref(), Some(&*c));
        assert!(as_code("correct horse battery staple").is_none());
        assert!(as_code("ABCDE-FGHJK").is_none());
    }

    /// Stands in for the passkey hardware.
    fn stand_in(_: &[u8; 32], _: &[&[u8]]) -> anyhow::Result<(usize, passkey::Secret)> {
        Ok((0, zeroize::Zeroizing::new([7; 32])))
    }

    fn with_passkeys(n: u8) -> (PathBuf, Vault) {
        let dir = std::env::temp_dir().join(format!("rr-ask-{}", store::new_id()));
        let mut v = Vault::create(&dir, &new_code(), KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap();
        let c = v.passkey_challenge();
        for i in 0..n {
            v.add_passkey("Key", &c, &passkey::Created { id: vec![i; 40], secret: zeroize::Zeroizing::new([7; 32]) }).unwrap();
        }
        (dir, v)
    }

    #[test]
    fn sleep_counts_as_idle_time() {
        let (then, hour, minute) = (SystemTime::now(), Duration::from_secs(3600), Duration::from_secs(60));
        assert_eq!(idle_time(minute, then, then + hour), hour, "asleep for an hour");
        assert_eq!(idle_time(minute, then, then - hour), minute, "the clock was set back");
    }

    #[test]
    fn removing_the_last_passkey_needs_the_password() {
        let (one, v) = with_passkeys(1);
        assert!(needs_password(&v, PasskeyChange::Remove(0)));
        assert!(needs_password(&v, PasskeyChange::Require(true)));
        assert!(!needs_password(&v, PasskeyChange::Require(false)));
        let (two, v) = with_passkeys(2);
        assert!(!needs_password(&v, PasskeyChange::Remove(0)));
        let _ = (std::fs::remove_dir_all(one), std::fs::remove_dir_all(two));
    }

    #[test]
    fn a_late_passkey_answer_confirms_nothing_else() {
        let (dir, _v) = with_passkeys(1);
        let answered = || {
            let (tx, rx) = channel();
            tx.send(Vault::prove_passkey(&dir, stand_in).map_err(|e| e.to_string())).unwrap();
            let mut st = ChangePw::default();
            st.hello_job = Some(rx);
            st
        };
        assert_eq!(answered().hello_answer(true), Some(true));
        // Cancelled, or a new question: the waiting yes is gone.
        let mut st = answered();
        st.forget_confirmation();
        assert_eq!(st.hello_answer(true), None);
        // Where the password is needed, the passkey doesn't count.
        let mut st = answered();
        assert_eq!(st.hello_answer(false), None);
        assert_eq!(st.hello_answer(true), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn both_codes_can_be_typed_loosely_when_the_passkey_is_required() {
        let dir = std::env::temp_dir().join(format!("rr-both-{}", store::new_id()));
        let (first, second) = (new_code(), new_code());
        let mut v = Vault::create(&dir, &first, KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap();
        let c = v.passkey_challenge();
        let made = passkey::Created { id: vec![1; 40], secret: zeroize::Zeroizing::new([7; 32]) };
        v.add_passkey("One", &c, &made).unwrap();
        let proof = Vault::prove_passkey(&dir, stand_in).unwrap();
        v.require_passkey(Some((&second, &proof))).unwrap();
        let loose = |s: &str| s.to_lowercase().replace('-', " ");
        assert!(is_master(&v, &loose(&first)) && !is_master(&v, &second));
        let (_, used) = open_typed(&dir, &loose(&first), Some(&loose(&second))).unwrap();
        assert_eq!(&*used, &*first);
        assert!(open_typed(&dir, &loose(&second), Some(&second)).is_err(), "the new code doesn't replace the first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_passwords_slow_down() {
        let secs: Vec<u64> = (0..12).map(|n| throttle(n).as_secs()).collect();
        assert_eq!(secs, [0, 0, 0, 2, 4, 8, 16, 32, 60, 60, 60, 60]);
    }

    fn random_password() -> String {
        use rand::Rng;
        let mut r = rand::thread_rng();
        (0..24).map(|_| r.gen_range(b'!'..=b'~') as char).collect()
    }

    /// Draws one frame with the given input events, like the real window does.
    fn frame(ctx: &egui::Context, gate: &mut VaultGate, events: Vec<egui::Event>) -> Option<Store> {
        let mut out = None;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| out = gate.show(ctx));
        out
    }

    fn key(k: egui::Key) -> Vec<egui::Event> {
        [true, false]
            .map(|pressed| egui::Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE })
            .to_vec()
    }

    fn type_text(ctx: &egui::Context, gate: &mut VaultGate, text: &str) {
        frame(ctx, gate, vec![egui::Event::Text(text.into())]);
    }

    /// Presses Enter and waits for the background work.
    fn submit(ctx: &egui::Context, gate: &mut VaultGate) -> Option<Store> {
        let mut got = frame(ctx, gate, key(egui::Key::Enter));
        let start = Instant::now();
        while gate.pending.is_some() && got.is_none() && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
            got = frame(ctx, gate, vec![]);
        }
        got
    }

    /// The whole life of a vault through the real screens, with a random password.
    #[test]
    fn create_lock_fail_and_unlock_by_keyboard() {
        let dir = std::env::temp_dir().join(format!("rr-gate-{}", store::new_id()));
        // The security log goes to the data folder: keep it out of the real one.
        std::env::set_var("RUSTREMOTE_DATA_DIR", &dir);
        let pw = random_password();
        let ctx = egui::Context::default();
        let mut gate = VaultGate::new();
        gate.how = Unlock::Password; // Windows Hello can't be tested without a person
        frame(&ctx, &mut gate, vec![]);
        frame(&ctx, &mut gate, vec![]);

        // A guessable password is refused and nothing is created.
        type_text(&ctx, &mut gate, "Password12345678");
        frame(&ctx, &mut gate, key(egui::Key::Tab));
        type_text(&ctx, &mut gate, "Password12345678");
        assert!(submit(&ctx, &mut gate).is_none());
        assert!(gate.error.as_deref().unwrap_or("").contains("guess"), "{:?}", gate.error);
        assert!(!vault::vault_exists(&dir));

        // A good one creates the vault.
        gate.clear_inputs();
        gate.focus_pending = true;
        frame(&ctx, &mut gate, vec![]);
        type_text(&ctx, &mut gate, &pw);
        frame(&ctx, &mut gate, key(egui::Key::Tab));
        type_text(&ctx, &mut gate, &pw);
        let field = ctx.memory(|m| m.focused()).expect("a password field has the focus");
        assert!(egui::TextEdit::load_state(&ctx, field).is_some());
        assert!(submit(&ctx, &mut gate).is_some(), "create: {:?}", gate.error);
        assert!(egui::TextEdit::load_state(&ctx, field).is_none(), "no undo history left");
        assert!(gate.is_unlocked() && vault::is_unlocked());
        assert!(gate.pw.is_empty() && gate.pw2.is_empty(), "typed passwords are wiped");

        // Lock; three wrong passwords start the waiting time.
        gate.lock_now();
        assert!(!vault::is_unlocked());
        for _ in 0..3 {
            gate.clear_inputs();
            gate.focus_pending = true;
            frame(&ctx, &mut gate, vec![]);
            type_text(&ctx, &mut gate, "not the password at all");
            assert!(submit(&ctx, &mut gate).is_none());
        }
        assert!(gate.waiting().is_some());
        gate.clear_inputs();
        gate.focus_pending = true;
        frame(&ctx, &mut gate, vec![]);
        type_text(&ctx, &mut gate, &pw);
        assert!(submit(&ctx, &mut gate).is_none(), "even the right password has to wait");

        std::thread::sleep(gate.waiting().unwrap_or_default() + Duration::from_millis(50));
        gate.focus_pending = true;
        frame(&ctx, &mut gate, vec![]);
        assert!(submit(&ctx, &mut gate).is_some(), "unlock: {:?}", gate.error);

        let (log, intact) = audit::read(&dir);
        let count = |e: &str| log.iter().filter(|x| x.event == e).count();
        assert!(intact);
        assert_eq!((count("vault.created"), count("vault.unlock_failed"), count("vault.unlocked")), (1, 3, 1));
        for f in std::fs::read_dir(&dir).unwrap().flatten() {
            let bytes = std::fs::read(f.path()).unwrap();
            assert!(!bytes.windows(pw.len()).any(|w| w == pw.as_bytes()), "password found in {:?}", f.path());
        }
        vault::lock().unwrap();

        // A vault without a lock: made with a click, then open at the next start.
        // (On a Mac this would write to the real keychain.)
        #[cfg(windows)]
        {
        let dir2 = dir.join("open");
        std::env::set_var("RUSTREMOTE_DATA_DIR", &dir2);
        let mut gate = VaultGate::new();
        gate.how = Unlock::Never;
        gate.code_saved = true;
        frame(&ctx, &mut gate, vec![]);
        let out = ctx.run(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 700.0))), ..Default::default() }, |ctx| {
            gate.show(ctx);
        });
        let at = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == "Create vault" => Some(t.pos + t.galley.size() / 2.0),
            _ => None,
        });
        let at = at.expect("the button is on screen");
        let press = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        frame(&ctx, &mut gate, vec![egui::Event::PointerMoved(at)]);
        frame(&ctx, &mut gate, vec![press(true)]);
        frame(&ctx, &mut gate, vec![press(false)]);
        let code = gate.code.clone().unwrap();
        assert!(submit(&ctx, &mut gate).is_some(), "no lock: {:?}", gate.error);
        assert_eq!(vault::with(|v| v.lock_off()), Some(true));
        vault::lock().unwrap();
        let mut gate = VaultGate::new();
        assert!(submit(&ctx, &mut gate).is_some(), "opens by itself: {:?}", gate.error);
        vault::lock().unwrap();
        assert!(Vault::open(&dir2, &code).is_ok(), "the recovery code opens it too");
        }

        std::env::remove_var("RUSTREMOTE_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Not a test: fills RR_DEMO_DIR with a vault for trying the app by hand.
    #[test]
    #[ignore]
    fn make_demo_vault() {
        use crate::store::{Protocol, Session};
        let Some(dir) = std::env::var_os("RR_DEMO_DIR").map(PathBuf::from) else { return };
        let mut v = Vault::create(&dir, &random_password(), KdfParams::DEFAULT, false).unwrap();
        for (name, protocol, host, port) in
            [("Test RDP", Protocol::Rdp, "127.0.0.1", 1), ("Test SSH", Protocol::Ssh, "127.0.0.1", 1), ("Bad host", Protocol::Ssh, "-oProxyCommand=x", 22), ("Test 365", Protocol::CloudPc, "", 443)]
        {
            let s = Session { name: name.into(), protocol, host: host.into(), port, username: "tester".into(), ..Session::default() };
            v.set_secret(&crate::secrets::session_key(&s.id), &random_password());
            v.store_mut().sessions.push(s);
        }
        v.save().unwrap();
        v.set_windows_unlock(true).unwrap();
    }
}
