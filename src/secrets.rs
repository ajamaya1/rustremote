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

/// Where the SSH key of a session, or of a shared login, is kept.
pub fn session_ssh_key(id: &str) -> String {
    session_key(&format!("{id}:key"))
}

pub fn credential_ssh_key(id: &str) -> String {
    credential_key(&format!("{id}:key"))
}

/// The key in the vault that a session logs in with: its login's, or its own.
pub fn ssh_key_for(s: &crate::store::Session) -> Option<String> {
    let login = crate::vault::with(|v| v.store().login_of(s).map(|c| credential_ssh_key(&c.id))).flatten();
    [login, Some(session_ssh_key(&s.id))].into_iter().flatten().find(|k| has(k))
}

/// "session:ab12" -> "session=ab12".
pub fn audit_key(key: &str) -> String {
    key.replacen(':', "=", 1)
}

fn in_vault(key: &str) -> bool {
    key.starts_with("session:") || key.starts_with("credential:") || key.starts_with("keepass:")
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

/// Fine if there is no such entry.
#[cfg(not(target_os = "ios"))]
pub fn cm_delete(key: &str) -> Result<()> {
    match entry(key)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(anyhow!("could not remove password: {e}")),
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
pub fn cm_delete(_: &str) -> Result<()> {
    Ok(())
}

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
        crate::vault::with(|v| v.save_secret(key, Some(password))).ok_or_else(|| anyhow!("the vault is locked"))??;
        crate::audit::log("password.saved", &audit_key(key));
        Ok(())
    } else {
        cm_set(key, password)
    }
}

/// After an error the password is still there.
pub fn delete(key: &str) -> Result<()> {
    if !in_vault(key) {
        return cm_delete(key);
    }
    crate::vault::with(|v| v.save_secret(key, None)).ok_or_else(|| anyhow!("the vault is locked"))??;
    crate::audit::log("password.deleted", &audit_key(key));
    Ok(())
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
