//! The part of the C interface that looks after the vault: its passwords and
//! passkeys, the security log, and export files. The desktop app does the same
//! in vault_ui.rs and transfer.rs.

use super::*;

/// The master password as it has to be spelled, or why not. Wrong ones count
/// together with those on the lock screen, so guessing is as slow here. Slow.
fn master(typed: &str) -> Result<Zeroizing<String>, Fail> {
    let job = vault::with(|v| v.change_job()).ok_or_else(locked)?;
    let wait = waiting();
    if !wait.is_zero() {
        return Err(too_many(wait));
    }
    match unlock::master(&job, typed) {
        Some(right) => {
            *lock(&WRONG) = (0, None);
            Ok(right)
        }
        None => {
            wrong_password();
            Err(Fail(RR_WRONG_PASSWORD, "That is not your master password.".into()))
        }
    }
}

/// Changes the vault that was open when `locks` was read, and no later one.
pub(super) fn still_open<T>(locks: u64, f: impl FnOnce(&mut Vault) -> anyhow::Result<T>) -> Result<T, Fail> {
    let mut g = vault::guard();
    let v = g.as_mut().filter(|_| LOCKS.load(Ordering::Acquire) == locks).ok_or_else(locked)?;
    Ok(f(v)?)
}

/// What is wrong with a new master password, or with one for an export file.
/// Quick, for while it is being typed.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_password_problem(password: RrStr, for_file: bool) -> RrReply {
    reply(|| match vault::check_new_password(&text(password)?) {
        Ok(()) => Ok(Value::Null),
        Err(e) if for_file => Err(Fail(RR_ERROR, e.to_string().replace("master password", "password"))),
        Err(e) => Err(e.into()),
    })
}

/// Is this the master password, or the recovery code that serves as one? Asked
/// before a passkey is added or removed. Slow on purpose.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_check(password: RrStr) -> RrReply {
    reply(|| master(&text(password)?).map(|_| Value::Null))
}

/// Slow on purpose.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_change_password(old: RrStr, new: RrStr) -> RrReply {
    reply(|| change_password(&text(old)?, &text(new)?, KdfParams::DEFAULT))
}

pub(super) fn change_password(old: &str, new: &str, kdf: KdfParams) -> Answer {
    vault::check_new_password(new)?;
    let locks = LOCKS.load(Ordering::Acquire);
    master(old)?;
    let key = vault::derive_new(new, kdf)?;
    still_open(locks, |v| v.apply_new_key(key))?;
    audit::log("vault.password_changed", "");
    Ok(Value::Null)
}

/// `{"code"}`: a new recovery code. It opens nothing until it is used as the
/// password of a new vault, or given to one of the next two calls.
#[no_mangle]
pub extern "C" fn rr_vault_new_code() -> RrReply {
    reply(|| Ok(json!({ "code": *unlock::new_master_code() })))
}

/// Puts a new recovery code in place of the master password, for someone who
/// lost that. Asks for Face ID or Touch ID first. Slow.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_use_code(code: RrStr) -> RrReply {
    reply(|| use_code(&text(code)?, KdfParams::DEFAULT, passkey::open))
}

pub(super) fn use_code(code: &str, kdf: KdfParams, ask: impl FnOnce(&[u8; 32], &[&[u8]]) -> anyhow::Result<(usize, vault::Key)>) -> Answer {
    let locks = LOCKS.load(Ordering::Acquire);
    vault::with(|_| ()).ok_or_else(locked)?;
    vault::check_new_password(code)?;
    let proof = Vault::prove_passkey(&store::data_dir(), ask)?;
    let key = vault::derive_new(code, kdf)?;
    still_open(locks, |v| v.reset_password(key, &proof))?;
    audit::log("vault.password_changed", "method=passkey");
    Ok(Value::Null)
}

/// From now on the master password alone doesn't open the vault: without the
/// passkey it also takes `code`. Checks the password, then tries the passkey.
/// Slow.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_require_passkey(password: RrStr, code: RrStr) -> RrReply {
    reply(|| require_passkey(&text(password)?, &text(code)?, passkey::open))
}

pub(super) fn require_passkey(password: &str, code: &str, ask: impl FnOnce(&[u8; 32], &[&[u8]]) -> anyhow::Result<(usize, vault::Key)>) -> Answer {
    let locks = LOCKS.load(Ordering::Acquire);
    vault::with(|_| ()).ok_or_else(locked)?;
    if unlock::as_code(code).is_none_or(|c| *c != code) {
        return Err(Fail(RR_ERROR, "That is not a recovery code.".into()));
    }
    // Without the passkey it is needed again: make sure it is still known.
    master(password)?;
    let proof = Vault::prove_passkey(&store::data_dir(), ask)?;
    still_open(locks, |v| v.require_passkey(Some((code, &proof))))?;
    audit::log("vault.passkey_required", "enabled=yes");
    Ok(Value::Null)
}

/// The master password alone opens the vault again. Slow.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_stop_requiring_passkey(password: RrStr) -> RrReply {
    reply(|| {
        let locks = LOCKS.load(Ordering::Acquire);
        master(&text(password)?)?;
        still_open(locks, |v| v.require_passkey(None))?;
        audit::log("vault.passkey_required", "enabled=no");
        Ok(Value::Null)
    })
}

/// Entries shown at once, as on the desktop.
const SHOWN: usize = 200;

/// `{"intact", "entries": [{"time", "text"}]}`, newest first. Only while the
/// vault is open, which knows the names of the sessions.
#[no_mangle]
pub extern "C" fn rr_security_log() -> RrReply {
    reply(|| {
        let names: Vec<(String, String)> = vault::with(|v| {
            let s = v.store();
            s.sessions.iter().map(|s| (s.id.clone(), s.name.clone())).chain(s.credentials.iter().map(|c| (c.id.clone(), c.name.clone()))).collect()
        })
        .ok_or_else(locked)?;
        let name = |id: &str| names.iter().find(|(i, _)| i == id).map(|(_, n)| n.clone());
        let (entries, intact) = audit::read(&store::data_dir());
        let entries: Vec<Value> = entries.iter().rev().take(SHOWN).map(|e| json!({ "time": e.time, "text": audit::words(e, name) })).collect();
        Ok(json!({ "intact": intact, "entries": entries }))
    })
}

/// For the log: whether the vault's folder is part of the device's backups.
#[no_mangle]
pub extern "C" fn rr_vault_note_backups(on: bool) {
    quiet(|| audit::log("vault.in_backups", if on { "enabled=yes" } else { "enabled=no" }));
}

/// Everything in one encrypted file that also opens on a Mac or PC. `master`
/// confirms who asks; `password` seals the file. The body is the file. Slow.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_export(with_passwords: bool, master_password: RrStr, password: RrStr) -> RrReply {
    let mut file = Vec::new();
    let r = reply(|| {
        file = export(with_passwords, &text(master_password)?, &text(password)?, KdfParams::DEFAULT)?;
        Ok(Value::Null)
    });
    if r.status == RR_OK { RrReply { body: file.into(), ..r } } else { r }
}

pub(super) fn export(with_passwords: bool, typed: &str, password: &str, kdf: KdfParams) -> Result<Vec<u8>, Fail> {
    if policy::get().no_export {
        return Err(Fail(RR_ERROR, "Your organization's policy doesn't allow this.".into()));
    }
    let locks = LOCKS.load(Ordering::Acquire);
    if let Err(e) = master(typed) {
        if e.0 == RR_WRONG_PASSWORD {
            audit::log("vault.export_refused", "reason=wrong-password");
        }
        return Err(e);
    }
    let plain = still_open(locks, |v| v.export_plain(with_passwords))?;
    let file = vault::seal_export(&plain, password, kdf)?;
    audit::log("vault.exported", if with_passwords { "passwords=yes" } else { "passwords=no" });
    Ok(file)
}
