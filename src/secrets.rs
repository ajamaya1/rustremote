//! Password access. `session:` / `credential:` secrets live in the encrypted,
//! unlocked vault (see vault.rs). `temp:` secrets (used by the SSH_ASKPASS
//! helper, which is a separate process) stay in Windows Credential Manager.

use anyhow::{anyhow, Result};
#[cfg(not(target_os = "ios"))]
use keyring::Entry;

#[cfg(not(target_os = "ios"))]
const SERVICE: &str = "RustRemote";

pub fn session_key(id: &str) -> String {
    format!("session:{id}")
}

pub fn credential_key(id: &str) -> String {
    format!("credential:{id}")
}

/// "session:ab12" -> "session=ab12".
fn audit_key(key: &str) -> String {
    key.replacen(':', "=", 1)
}

fn in_vault(key: &str) -> bool {
    key.starts_with("session:") || key.starts_with("credential:")
}

#[cfg(not(target_os = "ios"))]
fn entry(key: &str) -> Result<Entry> {
    Entry::new(SERVICE, key).map_err(|e| anyhow!("credential store: {e}"))
}

// Raw Credential Manager access (temp: keys and migration).
#[cfg(not(target_os = "ios"))]
pub fn cm_get(key: &str) -> Option<String> {
    entry(key).ok()?.get_password().ok()
}

#[cfg(not(target_os = "ios"))]
pub fn cm_set(key: &str, password: &str) -> Result<()> {
    entry(key)?.set_password(password).map_err(|e| anyhow!("could not save password: {e}"))
}

#[cfg(not(target_os = "ios"))]
pub fn cm_delete(key: &str) {
    if let Ok(e) = entry(key) {
        let _ = e.delete_credential();
    }
}

// The iPad app starts no other programs and never had an earlier version, so
// all its passwords are in the vault.
#[cfg(target_os = "ios")]
pub fn cm_get(_: &str) -> Option<String> {
    None
}
#[cfg(target_os = "ios")]
pub fn cm_set(_: &str, _: &str) -> Result<()> {
    Err(anyhow!("Passwords are only kept in the vault here."))
}
#[cfg(target_os = "ios")]
pub fn cm_delete(_: &str) {}

/// A policy against saving passwords also stops the use of saved ones.
fn usable(key: &str, no_saved: bool) -> bool {
    !(no_saved && in_vault(key))
}

pub fn get(key: &str) -> Option<String> {
    if !usable(key, rustremote::policy::get().no_saved_passwords) {
        None
    } else if in_vault(key) {
        crate::vault::with(|v| v.get_secret(key)).flatten()
    } else {
        cm_get(key)
    }
}

/// Is there one to use? Makes no copy of it.
pub fn has(key: &str) -> bool {
    if in_vault(key) {
        usable(key, rustremote::policy::get().no_saved_passwords) && crate::vault::with(|v| v.has_secret(key)).unwrap_or(false)
    } else {
        get(key).is_some()
    }
}

pub fn set(key: &str, password: &str) -> Result<()> {
    if in_vault(key) {
        if rustremote::policy::get().no_saved_passwords {
            return Err(anyhow!("Your organization's policy doesn't allow saving passwords."));
        }
        crate::vault::with(|v| {
            v.set_secret(key, password);
            crate::audit::log("password.saved", &audit_key(key));
            v.save()
        })
        .ok_or_else(|| anyhow!("the vault is locked"))?
    } else {
        cm_set(key, password)
    }
}

pub fn delete(key: &str) {
    if in_vault(key) {
        crate::vault::with(|v| {
            v.delete_secret(key);
            crate::audit::log("password.deleted", &audit_key(key));
            let _ = v.save();
        });
    } else {
        cm_delete(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_passwords_are_not_used_against_policy() {
        assert!(usable("session:a", false) && usable("temp:a", false));
        assert!(!usable("session:a", true) && !usable("credential:a", true));
        assert!(usable("temp:a", true), "a typed password on its way to ssh");
    }
}
