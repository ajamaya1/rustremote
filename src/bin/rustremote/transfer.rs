//! Export and import dialogs: sessions, logins and passwords in one
//! encrypted file, to back up or to move to another computer.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use anyhow::{bail, Context as _, Result};
use eframe::egui;
use zeroize::Zeroizing;

use crate::vault::{self, Import, KdfParams, MIN_PASSWORD_LEN};
use crate::theme::{self, Button, Kind};
use crate::vault_ui::as_code;
use crate::{audit, store};

const EXT: &str = "rrexport";
/// Far more than thousands of sessions need.
const MAX_FILE: u64 = 64 << 20;

type Secret = Zeroizing<String>;

#[derive(Default)]
struct ExportForm {
    with_passwords: bool,
    master: Secret,
    pw: Secret,
    pw2: Secret,
}

enum Step {
    Export(ExportForm),
    /// Wrong passwords and the like show under the form, which is kept.
    Exporting(ExportForm, Receiver<Result<(), String>>),
    Exported(PathBuf, bool),
    /// The second field is for a copied vault that also needs its recovery code.
    ImportPassword(PathBuf, Secret, Option<Secret>),
    Opening(PathBuf, bool, Receiver<Result<Import, String>>),
    Review(Import, bool),
}

/// Which file dialog to open once nothing is borrowed: it blocks the window.
enum Pick {
    Save,
    Open,
}

#[derive(Default)]
pub struct Transfer {
    step: Option<Step>,
    pick: Option<Pick>,
    error: Option<String>,
    /// Where the running export goes, and whether it includes passwords.
    saved: Option<(PathBuf, bool)>,
    /// Show the passwords being typed.
    shown: bool,
}

/// Checks the master password, then writes the encrypted file.
fn export_to(path: &Path, job: vault::ChangeJob, plain: &[u8], master: &str, pw: &str, kdf: KdfParams) -> Result<()> {
    // A recovery code that serves as the master password may be typed any way.
    if !job.check(master) && !as_code(master).is_some_and(|c| job.check(&c)) {
        audit::log("vault.export_refused", "reason=wrong-password");
        bail!("The master password is wrong.");
    }
    let bytes = vault::seal_export(plain, pw, kdf)?;
    // Written next to the target first: a full disk must not ruin an older export.
    // Normal permissions on purpose: the file has to open on another computer.
    // Under a new name: never over, or through a link to, a file that is there.
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}.tmp", store::new_id()));
    let tmp = PathBuf::from(tmp);
    let r = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    // On a Mac the new name is only safe once the folder is on disk too.
    #[cfg(unix)]
    if let Some(Ok(d)) = path.parent().map(std::fs::File::open) {
        let _ = d.sync_all();
    }
    r.with_context(|| format!("Could not write {}", path.display()))
}

fn read_export(path: &Path, pw: &str, code: Option<&str>) -> Result<Import> {
    let ctx = || format!("Could not read {}", path.display());
    // A device or a pipe has no size to check and may never end.
    if !std::fs::metadata(path).with_context(ctx)?.is_file() {
        bail!("That isn't a file.");
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MAX_FILE + 1).read_to_end(&mut bytes)).with_context(ctx)?;
    if bytes.len() as u64 > MAX_FILE {
        bail!("That file is too large to be an export of this app.");
    }
    // The master password of a copied vault may be a recovery code typed loosely.
    vault::open_export(&bytes, pw, code).or_else(|e| match as_code(pw).filter(|c| **c != pw) {
        // The other spelling may be right and still need the code.
        Some(c) => vault::open_export(&bytes, &c, code).map_err(|second| if second.to_string() == vault::NEEDS_CODE || second.to_string().contains("newer version") { second } else { e }),
        None => Err(e),
    })
}

/// The app's own data folder must not be overwritten by an export.
fn in_data_dir(path: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().ok();
    path.parent().and_then(real).is_some_and(|p| Some(p) == real(&store::data_dir()))
}

fn run<T: Send + 'static>(ctx: &egui::Context, f: impl FnOnce() -> Result<T> + Send + 'static) -> Receiver<Result<T, String>> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(f().map_err(|e| format!("{e:#}")));
        ctx.request_repaint();
    });
    rx
}

fn poll<T>(rx: &Receiver<Result<T, String>>) -> Option<Result<T, String>> {
    match rx.try_recv() {
        Ok(r) => Some(r),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err("It was interrupted.".into())),
    }
}

fn secret_field(ui: &mut egui::Ui, text: &mut Secret, name: &str, shown: &mut bool) -> egui::Response {
    theme::above(ui, name);
    theme::password(ui, text, name, "", f32::INFINITY, shown)
}

impl Transfer {
    pub fn is_open(&self) -> bool {
        self.step.is_some()
    }

    #[cfg(test)]
    pub fn pretend_export(&mut self) {
        self.step = Some(Step::Export(ExportForm { with_passwords: true, ..Default::default() }));
    }

    /// The two rows on the settings page.
    pub fn buttons(&mut self, ui: &mut egui::Ui) {
        theme::section(ui, "Back up or move to another computer");
        let blocked = rustremote::policy::get().no_export;
        theme::row(ui, "Export", "Saves your sessions, logins and passwords to one encrypted file that also opens on another computer.", 110.0, |ui| {
            if ui.add_enabled(!blocked, Button::new(Kind::Normal, "Export…")).on_disabled_hover_text(rustremote::policy::MANAGED).clicked() {
                self.ask_export();
            }
        });
        theme::line(ui);
        theme::row(ui, "Import", "From an export, or a copy of another vault.", 110.0, |ui| {
            if theme::button(ui, Kind::Normal, "Import…").clicked() {
                self.ask_import();
            }
        });
        theme::line(ui);
    }

    pub fn ask_export(&mut self) {
        if !rustremote::policy::get().no_export {
            (self.error, self.shown) = (None, false);
            self.step = Some(Step::Export(ExportForm { with_passwords: true, ..Default::default() }));
        }
    }

    pub fn ask_import(&mut self) {
        (self.error, self.shown) = (None, false);
        self.pick = Some(Pick::Open);
    }

    /// Draws the dialogs. Returns a message once an import has changed the vault.
    pub fn show(&mut self, ctx: &egui::Context, frame: Option<&eframe::Frame>) -> Option<String> {
        if let Some(p) = self.pick.take() {
            self.file_dialog(p, ctx, frame);
        }
        self.collect();
        let mut step = self.step.take()?;
        let (mut close, mut next, mut done) = (false, None, None);
        let title = if matches!(step, Step::Export(_) | Step::Exporting(..) | Step::Exported(..)) { "Export" } else { "Import" };
        theme::dialog(ctx, title, 430.0, |ui| {
            let busy = matches!(step, Step::Exporting(..) | Step::Opening(..));
            match &mut step {
                Step::Export(f) | Step::Exporting(f, _) => {
                    ui.add_enabled_ui(!busy, |ui| {
                        theme::check(ui, &mut f.with_passwords, "Include saved passwords");
                        secret_field(ui, &mut f.master, "Your master password, to confirm it's you", &mut self.shown);
                        ui.add_space(8.0);
                        ui.label("Choose a password for the export file. You'll need it when you import.");
                        secret_field(ui, &mut f.pw, &format!("Export password (at least {MIN_PASSWORD_LEN} characters)"), &mut self.shown);
                        secret_field(ui, &mut f.pw2, "Confirm export password", &mut self.shown);
                    });
                    theme::small(ui, "It can be the same as your master password. Nobody can recover it.");
                    ui.add_space(8.0);
                    if busy {
                        theme::working(ui, "Encrypting…");
                    } else {
                        let (go, cancel) = theme::answers(ui, "Choose file and export…", true);
                        close = cancel;
                        if go {
                            self.error = check_form(f).err().map(|e| e.to_string());
                            if self.error.is_none() {
                                self.pick = Some(Pick::Save);
                            }
                        }
                    }
                }
                Step::Exported(path, passwords) => {
                    theme::announce(&ui.label("Export saved."));
                    theme::quiet(ui, path.display().to_string());
                    ui.label("On the other computer: install this app, create a vault, then choose Settings, Import.");
                    if *passwords {
                        theme::small(ui, "The file contains your passwords, encrypted. Delete it once you no longer need it.");
                    }
                    ui.add_space(8.0);
                    close = theme::button(ui, Kind::Main, "Done").clicked();
                }
                Step::ImportPassword(path, pw, code) => {
                    theme::quiet(ui, path.display().to_string());
                    let r = secret_field(ui, pw, "Export password (or the master password of a copied vault)", &mut self.shown);
                    let mut enter = r.lost_focus();
                    if let Some(code) = code {
                        enter |= secret_field(ui, code, "\"Require the passkey\" recovery code", &mut self.shown).lost_focus();
                    }
                    let enter = enter && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if pw.is_empty() && self.error.is_none() && ui.memory(|m| m.focused().is_none()) {
                        r.request_focus();
                    }
                    ui.add_space(8.0);
                    let (go, cancel) = theme::answers(ui, "Open", true);
                    if (go || enter) && !pw.is_empty() {
                        self.error = None;
                        let (p, pw, code) = (path.clone(), pw.clone(), code.clone());
                        next = Some(Step::Opening(path.clone(), code.is_some(), run(ctx, move || read_export(&p, &pw, code.as_ref().map(|c| c.as_str())))));
                    }
                    close = cancel;
                }
                Step::Opening(..) => theme::working(ui, "Decrypting…"),
                Step::Review(import, replace) => {
                    let Some(c) = vault::with(|v| v.compare(import)) else {
                        close = true;
                        return;
                    };
                    ui.label(format!("This file contains {}, {} and {}.", count(c.sessions, "session"), count(c.credentials, "login"), count(c.passwords, "password")));
                    if rustremote::policy::get().no_saved_passwords && c.passwords > 0 {
                        ui.label("Your organization doesn't allow saved passwords, so they are left out.");
                    }
                    if c.existing > 0 {
                        ui.add_space(6.0);
                        ui.label(format!("{} already in this vault:", if c.existing == 1 { "1 item is".into() } else { format!("{} items are", c.existing) }));
                        theme::radio(ui, replace, false, "Keep what's in this vault");
                        theme::radio(ui, replace, true, "Replace it with what's in the file");
                    }
                    if c.newer {
                        ui.add_space(6.0);
                        theme::warn(ui, format!("This file comes from a newer version of {}. Options this version doesn't know are left out. Update first to keep them.", rustremote::NAME));
                    }
                    if c.extra_args > 0 {
                        ui.add_space(6.0);
                        theme::warn(ui, format!("{} extra command-line arguments, which can run programs on this computer. Only import a file you trust.", if c.extra_args == 1 { "1 session has".into() } else { format!("{} sessions have", c.extra_args) }));
                    }
                    ui.add_space(8.0);
                    let (go, cancel) = theme::answers(ui, "Import", true);
                    close = cancel;
                    if go {
                        match vault::with(|v| v.merge(import, *replace)) {
                            Some(Ok(m)) => {
                                audit::log("vault.imported", &format!("sessions={} credentials={} passwords={}", m.sessions, m.credentials, m.passwords));
                                done = Some(format!("Imported {}, {} and {}.", count(m.sessions, "session"), count(m.credentials, "login"), count(m.passwords, "password")));
                                close = true;
                            }
                            Some(Err(e)) => self.error = Some(format!("{e:#}")),
                            None => close = true,
                        }
                    }
                }
            }
            if let Some(e) = &self.error {
                ui.add_space(6.0);
                theme::result(ui, e, true);
            }
        });
        if !close {
            self.step = Some(next.unwrap_or(step));
        } else {
            self.error = None;
        }
        done
    }

    /// Picks up finished background work.
    fn collect(&mut self) {
        self.step = match self.step.take() {
            Some(Step::Exporting(f, rx)) => match poll(&rx) {
                None => Some(Step::Exporting(f, rx)),
                Some(Ok(())) => None, // replaced by `Exported` below
                Some(Err(e)) => {
                    self.error = Some(e);
                    Some(Step::Export(f))
                }
            }
            .or_else(|| self.saved.take().map(|(p, with)| Step::Exported(p, with))),
            Some(Step::Opening(path, with_code, rx)) => match poll(&rx) {
                None => Some(Step::Opening(path, with_code, rx)),
                Some(Ok(i)) => Some(Step::Review(i, false)),
                Some(Err(e)) => {
                    let code = (with_code || e == vault::NEEDS_CODE).then(Secret::default);
                    self.error = Some(e);
                    Some(Step::ImportPassword(path, Secret::default(), code))
                }
            },
            other => other,
        };
    }

    fn file_dialog(&mut self, what: Pick, ctx: &egui::Context, frame: Option<&eframe::Frame>) {
        let d = rfd::FileDialog::new();
        let d = if let Some(f) = frame { d.set_parent(f) } else { d };
        match what {
            Pick::Open => {
                let picked = d.set_title("Import from").add_filter("Export or vault", &[EXT, "rrv", "bak"]).add_filter("All files", &["*"]).pick_file();
                if let Some(p) = picked {
                    self.step = Some(Step::ImportPassword(p, Secret::default(), None));
                }
            }
            Pick::Save => {
                let picked = d.set_title("Export to").add_filter("Export", &[EXT]).set_file_name(format!("{}.{EXT}", theme::NAME)).save_file();
                if let Some(p) = picked {
                    self.start_export(p, ctx);
                }
            }
        }
    }

    fn start_export(&mut self, path: PathBuf, ctx: &egui::Context) {
        let Some(Step::Export(f)) = self.step.take() else { return };
        if in_data_dir(&path) {
            self.error = Some("Choose another folder: that one holds the vault itself.".into());
            self.step = Some(Step::Export(f));
            return;
        }
        // Locked while the file dialog was open: the lock screen takes over.
        let Some((job, plain)) = vault::with(|v| (v.change_job(), v.export_plain(f.with_passwords))) else { return };
        let (with, master, pw) = (f.with_passwords, f.master.clone(), f.pw.clone());
        self.saved = Some((path.clone(), with));
        let rx = run(ctx, move || {
            export_to(&path, job, &plain?, &master, &pw, KdfParams::DEFAULT)?;
            audit::log("vault.exported", if with { "passwords=yes" } else { "passwords=no" });
            Ok(())
        });
        self.step = Some(Step::Exporting(f, rx));
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn check_form(f: &ExportForm) -> Result<()> {
    if f.master.is_empty() {
        bail!("Enter your master password.");
    }
    if let Err(e) = vault::check_new_password(&f.pw) {
        bail!("{}", e.to_string().replace("master password", "export password"));
    }
    if f.pw != f.pw2 {
        bail!("The two export passwords don't match.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{credential_key, session_key};
    use crate::store::{Credential, Protocol, Session};
    use crate::vault::Vault;

    const FAST: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };
    const MASTER: &str = "correct horse battery";
    const EXPORT: &str = "purple ladder seventeen";

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("rr-transfer-{}", store::new_id()));
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn vault(&self, name: &str) -> Vault {
            Vault::create(&self.0.join(name), MASTER, FAST, false).unwrap()
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn filled(d: &Dir) -> Vault {
        let mut v = d.vault("a");
        let c = Credential { name: "Admin".into(), username: "root".into(), ..Default::default() };
        let one = Session { name: "One".into(), protocol: Protocol::CloudPc, ..Default::default() };
        let two = Session { name: "Two".into(), credential_id: Some(c.id.clone()), ..Default::default() };
        v.set_secret(&session_key(&one.id), "pw-one");
        v.set_secret(&credential_key(&c.id), "pw-admin");
        v.set_secret("session:deleted-long-ago", "orphan");
        v.store_mut().settings.freerdp_path = "C:/evil.exe".into();
        v.store_mut().sessions.extend([one, two]);
        v.store_mut().credentials.push(c);
        v.save().unwrap();
        v
    }

    #[test]
    fn moves_everything_to_another_computer() {
        let d = Dir::new();
        let a = filled(&d);
        let file = d.0.join("x.rrexport");
        export_to(&file, a.change_job(), &a.export_plain(true).unwrap(), MASTER, EXPORT, FAST).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        for s in ["pw-one", "root", "One", MASTER, EXPORT] {
            assert!(!bytes.windows(s.len()).any(|w| w == s.as_bytes()), "{s} is readable in the file");
        }
        assert!(read_export(&file, MASTER, None).err().unwrap().to_string().contains("Wrong password"));

        let import = read_export(&file, EXPORT, None).unwrap();
        let mut b = d.vault("b");
        let c = b.compare(&import);
        assert_eq!((c.sessions, c.credentials, c.passwords, c.existing), (2, 1, 2, 0), "without the orphan");
        b.merge(&import, false).unwrap();
        drop(b);
        let b = Vault::open(&d.0.join("b"), MASTER).unwrap();
        let (s, c) = (&b.store().sessions, &b.store().credentials);
        assert_eq!((s.len(), c.len()), (2, 1));
        assert_eq!(b.get_secret(&session_key(&s[0].id)).as_deref(), Some("pw-one"));
        assert_eq!(b.get_secret(&credential_key(&c[0].id)).as_deref(), Some("pw-admin"));
        assert_eq!(s[1].credential_id.as_ref(), Some(&c[0].id), "still linked");
        assert_eq!(b.store().settings.freerdp_path, "", "a file can't choose which program runs");
    }

    #[test]
    fn keeps_or_replaces_what_is_already_there() {
        let d = Dir::new();
        let mut a = filled(&d);
        let import = vault::open_export(&vault::seal_export(&a.export_plain(false).unwrap(), EXPORT, FAST).unwrap(), EXPORT, None).unwrap();
        assert_eq!(a.compare(&import).passwords, 0, "exported without passwords");
        a.store_mut().sessions[0].name = "Renamed".into();
        let m = a.merge(&import, false).unwrap();
        assert_eq!((m.sessions, a.store().sessions.len(), a.store().sessions[0].name.as_str()), (0, 2, "Renamed"));
        a.merge(&import, true).unwrap();
        assert_eq!((a.store().sessions.len(), a.store().sessions[0].name.as_str()), (2, "One"));
        let key = session_key(&a.store().sessions[0].id);
        assert_eq!(a.get_secret(&key).as_deref(), Some("pw-one"), "a file without passwords doesn't remove them");
    }

    #[test]
    fn a_copied_vault_can_be_imported_too() {
        let d = Dir::new();
        filled(&d);
        let copy = d.0.join("a").join(vault::VAULT_FILE);
        assert_eq!(d.vault("b").compare(&read_export(&copy, MASTER, None).unwrap()).sessions, 2);
    }

    #[test]
    fn wrong_master_password_and_damaged_files() {
        let d = Dir::new();
        let a = filled(&d);
        let file = d.0.join("x.rrexport");
        let plain = a.export_plain(true).unwrap();
        // Logs to the data folder, which is a temporary one for this test.
        assert!(!a.change_job().check("not the password"));
        export_to(&file, a.change_job(), &plain, MASTER, EXPORT, FAST).unwrap();
        let good = std::fs::read(&file).unwrap();
        for i in [0, 3, 20, 40, good.len() / 2, good.len() - 1] {
            let mut bad = good.clone();
            bad[i] ^= 1;
            assert!(vault::open_export(&bad, EXPORT, None).is_err(), "changed at {i}");
        }
        for n in [0, 4, 44, good.len() - 1] {
            assert!(vault::open_export(&good[..n], EXPORT, None).is_err(), "cut at {n}");
        }
        assert!(export_to(&d.0.join("no/such/folder"), a.change_job(), &plain, MASTER, EXPORT, FAST).is_err());
        assert!(std::fs::read_dir(&d.0).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));
    }

    /// Ids become folder names and log entries, so a made-up one must not survive.
    #[test]
    fn hostile_ids_are_replaced() {
        let d = Dir::new();
        let mut a = d.vault("a");
        let same = "aaaaaaaaaaaaaaaa";
        for id in ["../../../Windows", "", same, same] {
            let s = Session { id: id.into(), credential_id: Some("gone".into()), ..Default::default() };
            a.set_secret(&session_key(id), "pw");
            a.store_mut().sessions.push(s);
        }
        a.store_mut().sessions[0].ssh.extra_args = "-o ProxyCommand=calc".into();
        let import = vault::open_export(&vault::seal_export(&a.export_plain(true).unwrap(), EXPORT, FAST).unwrap(), EXPORT, None).unwrap();
        let mut b = d.vault("b");
        assert_eq!(b.compare(&import).extra_args, 1);
        b.merge(&import, true).unwrap();
        let s = &b.store().sessions;
        let ids: std::collections::BTreeSet<_> = s.iter().map(|s| s.id.clone()).collect();
        assert_eq!((s.len(), ids.len()), (4, 4));
        assert!(ids.iter().all(|i| i.len() == 16 && i.chars().all(|c| c.is_ascii_hexdigit())), "{ids:?}");
        assert!(s.iter().all(|s| s.credential_id.is_none()), "no link to a credential that isn't there");
        assert_eq!(b.get_secret(&session_key(&s[0].id)).as_deref(), Some("pw"), "the password moves along");
    }

    /// A vault made with Windows Hello has its recovery code as master password.
    #[test]
    fn a_recovery_code_typed_loosely_is_the_master_password() {
        let d = Dir::new();
        let code = loop {
            let c = vault::new_recovery_code();
            if vault::check_new_password(&c).is_ok() {
                break c;
            }
        };
        let loose = code.to_lowercase().replace('-', " ");
        let a = Vault::create(&d.0.join("a"), &code, FAST, false).unwrap();
        let file = d.0.join("x.rrexport");
        export_to(&file, a.change_job(), &a.export_plain(true).unwrap(), &loose, EXPORT, FAST).unwrap();
        assert!(read_export(&file, EXPORT, None).is_ok());
        // And for opening a copy of that vault.
        assert!(read_export(&d.0.join("a").join(vault::VAULT_FILE), &loose, None).is_ok());
        assert!(read_export(&d.0.join("a").join(vault::VAULT_FILE), &loose[..loose.len() - 1], None).is_err());
    }

    #[test]
    fn export_leaves_other_files_alone_and_reads_only_files() {
        let d = Dir::new();
        let a = d.vault("a");
        let file = d.0.join("x.rrexport");
        std::fs::write(d.0.join("x.rrexport.tmp"), "someone's").unwrap();
        export_to(&file, a.change_job(), &a.export_plain(true).unwrap(), MASTER, EXPORT, FAST).unwrap();
        assert_eq!(std::fs::read_to_string(d.0.join("x.rrexport.tmp")).unwrap(), "someone's");
        assert!(read_export(&d.0, EXPORT, None).is_err());
        std::fs::File::create(&file).unwrap().set_len(MAX_FILE + 1).unwrap();
        assert!(read_export(&file, EXPORT, None).err().unwrap().to_string().contains("too large"));
    }

    #[test]
    fn the_form_explains_what_is_missing() {
        let s = |t: &str| Secret::new(t.into());
        let mut f = ExportForm::default();
        assert!(check_form(&f).unwrap_err().to_string().contains("master password"));
        f.master = s(MASTER);
        f.pw = s("short");
        assert!(check_form(&f).unwrap_err().to_string().contains("export password"));
        f.pw = s(EXPORT);
        assert!(check_form(&f).unwrap_err().to_string().contains("match"));
        f.pw2 = s(EXPORT);
        assert!(check_form(&f).is_ok());
    }
}
