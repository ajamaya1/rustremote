//! Connects sync to the vault: which entries it gets to see, and how its
//! changes are saved. No screen code: the iPad app uses it too.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use rustremote::sync::book::{Book, Forms};
use rustremote::sync::desk::Desk;
use rustremote::sync::service::{Look, Save};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::store::{Credential, Folder, Session};
use crate::vault::{Vault, SYNC_KEY};

/// Sync carries saved passwords to other devices: a policy against saving
/// them, or against exports, is one against sync too.
pub fn allowed() -> bool {
    let p = rustremote::policy::get();
    !p.no_saved_passwords && !p.no_export
}

fn as_read<T: serde::Serialize + serde::de::DeserializeOwned>(v: Value) -> Option<Value> {
    serde_json::to_value(serde_json::from_value::<T>(v).ok()?).ok()
}

pub const FORMS: Forms = Forms { session: as_read::<Session>, login: as_read::<Credential>, folder: as_read::<Folder> };

impl Vault {
    /// Lets sync look at the contents, and saves what it changed in one write.
    pub fn sync(&mut self, f: Look) -> Result<()> {
        let secrets = self.secrets().filter(|(k, _)| *k != SYNC_KEY).map(|(k, v)| (k.to_string(), Zeroizing::new(v.to_string()))).collect();
        let list = |v: Value| if let Value::Array(a) = v { a } else { Vec::new() };
        let mut book = Book { sessions: list(serde_json::to_value(&self.store().sessions)?), logins: list(serde_json::to_value(&self.store().credentials)?), folders: list(serde_json::to_value(&self.store().folders)?), secrets, forms: FORMS };
        let mut desk = match self.get_secret(SYNC_KEY).map(Zeroizing::new) {
            Some(t) => Some(Desk::from_text(&t).context("The list of your devices is damaged.")?),
            None => None,
        };
        let save = f(&mut book, &mut desk)?;
        let desk = desk.map(|d| d.to_text());
        match save {
            Save::Nothing => Ok(()),
            Save::Desk => self.save_secret(SYNC_KEY, desk.as_ref().map(|t| t.as_str())),
            Save::All => {
                let sessions = serde_json::from_value(Value::Array(book.sessions))?;
                let logins = serde_json::from_value(Value::Array(book.logins))?;
                let folders = serde_json::from_value(Value::Array(book.folders))?;
                let mut secrets: BTreeMap<String, String> = book.secrets.into_iter().map(|(k, mut v)| (k, std::mem::take(&mut *v))).collect();
                if let Some(mut t) = desk {
                    secrets.insert(SYNC_KEY.into(), std::mem::take(&mut *t));
                }
                self.replace(sessions, logins, folders, secrets)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{credential_key, session_key};
    use crate::vault::KdfParams;
    use rustremote::sync::desk::NewDevice;
    use rustremote::sync::shelf::Shelf;

    const FAST: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };
    const NOW: u64 = 1_800_000_000_000;

    struct Dir(std::path::PathBuf);
    impl Dir {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("sync-vault-{}", crate::store::new_id())))
        }
        fn vault(&self, name: &str, password: &str) -> Vault {
            Vault::create(&self.0.join(name), password, FAST, false).unwrap()
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn update(v: &mut Vault, shelf: &mut Shelf) {
        v.sync(&mut |book, desk| {
            let out = desk.as_mut().unwrap().update(shelf, book, NOW)?;
            Ok(if out.contents { Save::All } else if out.vault { Save::Desk } else { Save::Nothing })
        })
        .unwrap();
    }

    /// Two real vault files, each with its own master password.
    #[test]
    fn two_vaults_with_different_passwords_share_what_they_should() {
        let d = Dir::new();
        let (pa, pb) = ("correct horse battery", "another fine password");
        let (mut a, mut b) = (d.vault("a", pa), d.vault("b", pb));
        let login = Credential { name: "Admin".into(), username: "admin".into(), ..Default::default() };
        let mut s = Session { name: "Server".into(), host: "server.example".into(), group: "Lab/Rack 1".into(), credential_id: Some(login.id.clone()), ..Default::default() };
        s.ssh.extra_args = "-o ProxyCommand=calc".into();
        s.ssh.identity_file = "C:/keys/id".into();
        s.rdp.fullscreen = true;
        s.rdp.clipboard = false;
        (s.favorite, s.folder_login) = (true, true);
        a.set_secret(&session_key(&s.id), "s-pw");
        a.set_secret(&credential_key(&login.id), "c-pw");
        let mut store = a.store().clone();
        let linked = Credential { link: Some(rustremote::pw::Link { manager: "keepass".into(), item: "an entry".into(), ..Default::default() }), ..Default::default() };
        (store.sessions, store.credentials) = (vec![s.clone()], vec![login.clone(), linked.clone()]);
        store.folders = vec![Folder { name: "Lab/Rack 1".into(), credential_id: Some(login.id.clone()), closed: true, ..Default::default() }];
        store.recent = vec![s.id.clone()];
        store.settings.freerdp_path = "C:/only/here.exe".into();
        store.settings.hide_from_capture = true;
        store.settings.managers.keepass = "C:/only/here.kdbx".into();
        a.set_secret("keepass:file", "file-pw");
        a.save_store(store).unwrap();
        a.set_auto_lock_minutes(3).unwrap();

        let (mut shelf, mut joined) = (None, None);
        a.sync(&mut |_, desk| {
            let new = NewDevice::new("B");
            let mut me = Desk::found("A", NOW)?;
            me.admit(&new.public, NOW)?;
            shelf = Some(Shelf::new(me.me, me.roster.clone()));
            joined = Some(Desk::join(new, me.roster.clone())?);
            *desk = Some(me);
            Ok(Save::Desk)
        })
        .unwrap();
        b.sync(&mut |_, desk| {
            *desk = joined.take();
            Ok(Save::Desk)
        })
        .unwrap();
        let mut shelf = shelf.unwrap();
        update(&mut a, &mut shelf);
        update(&mut b, &mut shelf);
        drop((a, b));

        assert!(Vault::open(&d.0.join("b"), pa).is_err(), "each has its own master password");
        let b = Vault::open(&d.0.join("b"), pb).unwrap();
        let got = &b.store().sessions[0];
        assert_eq!((&got.id, &got.host[..], &got.group[..], &got.credential_id), (&s.id, "server.example", "Lab/Rack 1", &s.credential_id));
        assert_eq!((b.get_secret(&session_key(&s.id)).as_deref(), b.get_secret(&credential_key(&login.id)).as_deref()), (Some("s-pw"), Some("c-pw")));
        assert!(!got.rdp.clipboard && !got.rdp.fullscreen && got.ssh.extra_args.is_empty() && got.ssh.identity_file.is_empty());
        assert!(got.favorite && got.folder_login);
        let f = b.store().folder("Lab/Rack 1").unwrap();
        assert!(!f.closed && b.store().login_of(got).unwrap().username == "admin");
        assert_eq!(b.store().credential(&linked.id).unwrap().link, linked.link);
        assert!(b.store().settings.freerdp_path.is_empty() && b.auto_lock_minutes() == 15);
        // Which password managers there are, and where, is each computer's own.
        let set = &b.store().settings;
        assert!(!set.hide_from_capture && set.managers == Default::default() && b.store().recent.is_empty() && !b.has_secret("keepass:file"));
        // The keys for sync are in the vault and not in an export of it.
        assert!(b.has_secret(SYNC_KEY));
        let export = b.export_plain(true).unwrap();
        assert!(export.windows(4).any(|w| w == b"s-pw") && !export.windows(SYNC_KEY.len()).any(|w| w == SYNC_KEY.as_bytes()));
        let bytes = std::fs::read(crate::vault::vault_path(&d.0.join("b"))).unwrap();
        assert!(!bytes.windows(SYNC_KEY.len()).any(|w| w == SYNC_KEY.as_bytes()));
    }

    /// Every field either travels or is on the list of those that stay: a new
    /// one with a path or a command in it must not travel by accident.
    #[test]
    fn a_new_field_makes_someone_think() {
        let names = |v: Value| -> Vec<String> {
            let mut all = Vec::new();
            for (k, v) in v.as_object().unwrap() {
                match v {
                    Value::Object(m) => all.extend(m.keys().map(|n| format!("{k}.{n}"))),
                    _ => all.push(k.clone()),
                }
            }
            all.sort();
            all
        };
        assert_eq!(
            names(serde_json::to_value(Session::default()).unwrap()).join(" "),
            "cloud.stay_signed_in cloud.windows_account credential_id domain favorite folder_login group host id name notes port protocol \
             rdp.admin rdp.allow_no_nla rdp.auto_reconnect rdp.clipboard rdp.dynamic_resolution rdp.extra_args rdp.fullscreen rdp.gateway rdp.h264 rdp.height rdp.ignore_cert rdp.multimon rdp.network rdp.sound rdp.strict_cert rdp.width \
             ssh.auto_reconnect ssh.compression ssh.extra_args ssh.forward_agent ssh.forwards ssh.identity_file ssh.jump_host ssh.keepalive ssh.legacy_algorithms ssh.remote_command ssh.tmux_session \
             username vnc.allow_old_login vnc.allow_public vnc.clipboard vnc.live vnc.no_swap vnc.quality vnc.view_only",
            "A new field: if it belongs to one device or could start a program, name it local_... (see store::Extra)."
        );
        let linked = Credential { link: Some(Default::default()), ..Default::default() };
        assert_eq!(names(serde_json::to_value(linked).unwrap()).join(" "), "domain id link.account link.item link.manager link.title link.vault name username");
        assert_eq!(names(serde_json::to_value(Folder::default()).unwrap()).join(" "), "closed credential_id name");
    }

    /// The real types keep what they don't know, on the way in and out.
    #[test]
    fn unknown_fields_survive_the_real_types() {
        let s = serde_json::json!({ "id": "00000000000000a1", "colour": "red", "rdp": { "new": [1, 2] }, "vnc": { "new": {} }, "ssh": { "new": null }, "cloud": { "new": 1 } });
        let got = (FORMS.session)(s.clone()).unwrap();
        for at in ["/colour", "/rdp/new", "/vnc/new", "/ssh/new", "/cloud/new"] {
            assert_eq!(got.pointer(at), s.pointer(at), "{at}");
        }
        assert_eq!(got["host"], "", "and the known ones are filled in");
        assert_eq!((FORMS.login)(serde_json::json!({ "expires": 5 })).unwrap()["expires"], 5);
    }

    #[test]
    fn a_failed_save_leaves_the_vault_as_it_was() {
        let d = Dir::new();
        let mut v = d.vault("a", "correct horse battery");
        let mut store = v.store().clone();
        store.sessions.push(Session { host: "before".into(), ..Default::default() });
        v.save_store(store).unwrap();
        v.save_secret("session:x", Some("pw")).unwrap();
        // The folder is gone, and a file is in its place.
        let dir = d.0.join("a");
        std::fs::rename(&dir, d.0.join("moved")).unwrap();
        std::fs::write(&dir, b"").unwrap();
        let r = v.sync(&mut |book, _| {
            book.sessions.clear();
            book.secrets.clear();
            Ok(Save::All)
        });
        assert!(r.is_err());
        assert_eq!((v.store().sessions[0].host.as_str(), v.get_secret("session:x").as_deref()), ("before", Some("pw")));
        // Damaged sync secrets are an error, and don't look like "no sync".
        std::fs::remove_file(&dir).unwrap();
        std::fs::rename(d.0.join("moved"), &dir).unwrap();
        v.save_secret(SYNC_KEY, Some("00zz")).unwrap();
        assert!(v.sync(&mut |_, _| Ok(Save::Nothing)).is_err());
    }
}
