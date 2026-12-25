//! The SSH key of a session or login, kept in the vault: add one from a file,
//! make a new one, copy its public half, remove it.

use eframe::egui;
use rustremote::ssh_key::{self, Refused, Shown};
use zeroize::{Zeroize, Zeroizing};

use crate::theme::{self, Kind};
use crate::{secrets, vault};

#[derive(Default)]
pub struct KeyBox {
    /// Whose key this is about: the name of its secret.
    of: String,
    /// A file that needs its passphrase first.
    locked: Option<Zeroizing<String>>,
    passphrase: String,
    show_passphrase: bool,
    removing: bool,
    message: Option<(String, bool)>,
    /// Read again after each change of the vault.
    seen: Option<(u64, Option<Result<Shown, Refused>>)>,
}

impl Drop for KeyBox {
    fn drop(&mut self) {
        self.passphrase.zeroize();
    }
}

impl KeyBox {
    /// `of` names the secret. Without `saved` there is nothing yet that a key
    /// could belong to.
    pub fn show(&mut self, ui: &mut egui::Ui, of: &str, saved: bool) {
        if self.of != of {
            *self = Self { of: of.into(), ..Default::default() };
        }
        let writes = vault::WRITES.load(std::sync::atomic::Ordering::Relaxed);
        if self.seen.as_ref().is_none_or(|s| s.0 != writes) {
            self.seen = Some((writes, secrets::get(of).map(Zeroizing::new).map(|k| ssh_key::show(&k))));
        }
        let key = self.seen.as_ref().and_then(|s| s.1.clone());
        ui.scope(|ui| {
            theme::wrap(ui);
            ui.spacing_mut().item_spacing.y = 6.0;
            theme::above(ui, "Key in the vault");
            match key {
                Some(k) => self.have(ui, k),
                None if rustremote::policy::get().no_saved_passwords => {
                    theme::small(ui, "Your organization doesn't allow saved keys.");
                }
                None => self.none(ui, saved),
            }
            if let Some((m, bad)) = &self.message {
                theme::result(ui, m, *bad);
            }
        });
    }

    fn have(&mut self, ui: &mut egui::Ui, key: Result<Shown, Refused>) {
        match &key {
            Ok(k) => {
                ui.label(format!("{} key", k.kind));
                theme::small(ui, k.fingerprint.as_str());
            }
            Err(Refused::Locked) => {
                theme::warn(ui, "This key still has a passphrase, so it can't be used here. Remove it, then add it again.");
            }
            Err(e) => {
                theme::warn(ui, e.to_string());
            }
        }
        if self.removing {
            theme::warn(ui, "Remove this key? Servers that only know this key won't let you in any more.");
            ui.horizontal(|ui| {
                if theme::button(ui, Kind::Danger, "Yes, remove it").clicked() {
                    self.removing = false;
                    self.message = Some(match secrets::delete(&self.of) {
                        Ok(()) => ("The key is removed.".into(), false),
                        Err(e) => (format!("The key couldn't be removed: {e:#}"), true),
                    });
                }
                if theme::button(ui, Kind::Normal, "Cancel").clicked() {
                    self.removing = false;
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            if let Ok(k) = &key {
                if theme::button(ui, Kind::Normal, "Copy public key").on_hover_text("Add it on the server, as a line in ~/.ssh/authorized_keys.").clicked() {
                    ui.ctx().copy_text(k.public.clone());
                    self.message = Some(("Copied. On the server, add it as a line in ~/.ssh/authorized_keys.".into(), false));
                }
            }
            if theme::button(ui, Kind::Quiet, "Remove").clicked() {
                (self.removing, self.message) = (true, None);
            }
        });
    }

    fn none(&mut self, ui: &mut egui::Ui, saved: bool) {
        if self.locked.is_some() {
            theme::small(ui, "This key has a passphrase. Type it once: from then on your vault protects the key.");
            theme::password(ui, &mut self.passphrase, "Passphrase", "Passphrase", 300.0, &mut self.show_passphrase);
            ui.horizontal(|ui| {
                if theme::button_if(ui, !self.passphrase.is_empty(), Kind::Main, "Add key").clicked() {
                    let text = self.locked.clone().unwrap_or_default();
                    self.add(&text);
                }
                if theme::button(ui, Kind::Normal, "Cancel").clicked() {
                    self.forget_typed();
                    self.message = None;
                }
            });
            return;
        }
        theme::small(ui, "Encrypted, and on all your devices. No key file is needed then.");
        ui.horizontal(|ui| {
            let wait = "Save this first.";
            if theme::button_if(ui, saved, Kind::Normal, "Add a key file").on_disabled_hover_text(wait).clicked() {
                self.pick();
            }
            if theme::button_if(ui, saved, Kind::Normal, "Make a new key").on_disabled_hover_text(wait).clicked() {
                let made = ssh_key::generate(rustremote::NAME);
                self.keep(made, "Made. Copy the public key and add it on the server.");
            }
        });
    }

    fn pick(&mut self) {
        let d = rfd::FileDialog::new().set_title("Private key");
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let d = match home.map(|h| std::path::Path::new(&h).join(".ssh")).filter(|p| p.is_dir()) {
            Some(p) => d.set_directory(p),
            None => d,
        };
        let Some(path) = d.pick_file() else { return };
        let small = std::fs::metadata(&path).is_ok_and(|m| m.len() <= ssh_key::MAX as u64);
        let text = if small { std::fs::read(&path).ok().and_then(|b| String::from_utf8(b).ok()) } else { None };
        // An unreadable file is no key either.
        self.add(&Zeroizing::new(text.unwrap_or_default()));
    }

    fn add(&mut self, text: &str) {
        let r = ssh_key::keep(text, Some(&self.passphrase).filter(|p| !p.is_empty()).map(|p| p.as_str()));
        if let Err(Refused::Locked) = r {
            (self.locked, self.message) = (Some(Zeroizing::new(text.to_string())), None);
            return;
        }
        self.keep(r, "The key is in the vault. The file isn't needed any more here.");
    }

    fn keep(&mut self, key: Result<Zeroizing<String>, Refused>, done: &str) {
        let wrong = matches!(key, Err(Refused::WrongPassphrase));
        self.message = Some(match key.map_err(anyhow::Error::from).and_then(|k| secrets::set(&self.of, &k)) {
            Ok(()) => (done.into(), false),
            Err(e) => (format!("{e:#}"), true),
        });
        if wrong {
            self.passphrase.zeroize();
        } else {
            self.forget_typed();
        }
    }

    fn forget_typed(&mut self) {
        self.passphrase.zeroize();
        self.locked = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_passphrase_is_asked_for_and_forgotten() {
        let mut b = KeyBox::default();
        b.add("not a key");
        assert!(b.message.as_ref().unwrap().1 && b.locked.is_none());
        b.locked = Some(Zeroizing::new("x".into()));
        b.passphrase = "typed".into();
        b.keep(Err(Refused::WrongPassphrase), "");
        assert!(b.locked.is_some() && b.passphrase.is_empty(), "it can be typed again");
        b.passphrase = "typed".into();
        b.keep(Err(Refused::NotAKey), "");
        assert!(b.locked.is_none() && b.passphrase.is_empty());
    }

    #[test]
    fn every_state_draws() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let k = Shown { kind: "Ed25519", fingerprint: "SHA256:x".into(), public: "ssh-ed25519 AAAA".into() };
        for key in [None, Some(Ok(k)), Some(Err(Refused::Locked)), Some(Err(Refused::NotAKey))] {
            for (removing, locked) in [(false, false), (true, false), (false, true)] {
                let mut b = KeyBox { of: "session:a:key".into(), removing, locked: locked.then(Default::default), ..Default::default() };
                let _ = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        b.seen = Some((vault::WRITES.load(std::sync::atomic::Ordering::Relaxed), key.clone()));
                        b.show(ui, "session:a:key", false);
                        b.show(ui, "session:a:key", true);
                    });
                });
            }
        }
    }
}
