//! The C interface of the iPad app (ios/Core/rustremote.h).
//!
//! Rules, so that neither side can harm the other:
//! - What the app passes in is only read during the call. What it gets back is
//!   a copy that it returns with `rr_bytes_free`, which wipes it.
//! - Open connections and imports are numbers, not pointers: an old or made-up
//!   number gives an error.
//! - A panic never leaves Rust; it becomes `RR_PANIC`.
//! - Saved passwords go in and never come out. Passwords passed in are copied
//!   into memory that is wiped after use.
//!
//! Text is UTF-8, structured data is JSON.

use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use anyhow::anyhow;
use serde_json::{json, Value};
use zeroize::{Zeroize, Zeroizing};

use crate::net::Shared;
use crate::remote::{self, Login, Mods, Press, Remote, Shape, Tell, View};
use crate::store::{Credential, Protocol, Session, Store};
use crate::tailnet::{self, Tailnet};
use crate::vault::{self, Import, KdfParams, OpenError, Vault};
use crate::{audit, connect, hp, login, passkey, policy, rfb, secrets, session, store, unlock};

/// Looking after the vault: passwords, passkeys, the log and exports.
#[path = "ffi_vault.rs"]
mod care;
pub use care::*;

// ------------------------------------------------------------- replies ---

pub const RR_OK: i32 = 0;
pub const RR_ERROR: i32 = 1;
pub const RR_WRONG_PASSWORD: i32 = 2;
/// The vault only opens with its passkey, or password and recovery code.
pub const RR_NEEDS_PASSKEY: i32 = 3;
pub const RR_CANCELLED: i32 = 4;
pub const RR_LOCKED: i32 = 5;
/// The file is a copied vault that also needs its recovery code.
pub const RR_NEEDS_CODE: i32 = 6;
/// Too many wrong passwords: wait. The text says how long.
pub const RR_WAIT: i32 = 7;
/// Ask for a login. The body says which name to suggest.
pub const RR_NEEDS_LOGIN: i32 = 8;
/// The phone and tablet app can't do this yet. The body names what.
pub const RR_NOT_YET: i32 = 9;
pub const RR_PANIC: i32 = 99;

/// Borrowed text or data. `data` may be null when there is none.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct RrStr {
    pub data: *const u8,
    pub len: usize,
}

/// Data that belongs to the app until `rr_bytes_free`.
#[repr(C)]
pub struct RrBytes {
    pub data: *mut u8,
    pub len: usize,
}

/// `status` is one of the codes above. The body is JSON (or empty) for
/// `RR_OK` and `RR_NEEDS_LOGIN`, otherwise text to show.
#[repr(C)]
pub struct RrReply {
    pub status: i32,
    pub body: RrBytes,
}

#[derive(Debug)]
struct Fail(i32, String);
type Answer = Result<Value, Fail>;

impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        let text = format!("{e:#}");
        let code = if text == passkey::CANCELLED {
            RR_CANCELLED
        } else if text == vault::NEEDS_CODE {
            RR_NEEDS_CODE
        } else {
            RR_ERROR
        };
        Fail(code, text)
    }
}

fn locked() -> Fail {
    Fail(RR_LOCKED, "The vault is locked.".into())
}

impl From<Vec<u8>> for RrBytes {
    fn from(v: Vec<u8>) -> Self {
        if v.is_empty() {
            return Self { data: std::ptr::null_mut(), len: 0 };
        }
        let b = Box::leak(v.into_boxed_slice());
        Self { data: b.as_mut_ptr(), len: b.len() }
    }
}

fn reply(f: impl FnOnce() -> Answer) -> RrReply {
    let (status, body) = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(Value::Null)) => (RR_OK, Vec::new()),
        Ok(Ok(v)) => (RR_OK, v.to_string().into_bytes()),
        Ok(Err(Fail(code, text))) => (code, text.into_bytes()),
        Err(_) => (RR_PANIC, b"Something went wrong inside the app. Try again.".to_vec()),
    };
    RrReply { status, body: body.into() }
}

/// For calls that give no reply; a panic counts as "nothing happened".
fn quiet<T: Default>(f: impl FnOnce() -> T) -> T {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_default()
}

/// # Safety
/// `s.data` is null or points to `s.len` readable bytes that don't change
/// while the result is in use.
unsafe fn bytes<'a>(s: RrStr) -> &'a [u8] {
    if s.data.is_null() || s.len == 0 || s.len > isize::MAX as usize {
        return &[];
    }
    std::slice::from_raw_parts(s.data, s.len)
}

/// A copy of the text, wiped after use.
///
/// # Safety
/// As for `bytes`, during the call.
unsafe fn text(s: RrStr) -> Result<Zeroizing<String>, Fail> {
    std::str::from_utf8(bytes(s)).map(|t| Zeroizing::new(t.to_string())).map_err(|_| Fail(RR_ERROR, "That text can't be read.".into()))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Returns memory that a reply handed out, after wiping it.
///
/// # Safety
/// `b` came from this library and was not freed before.
#[no_mangle]
pub unsafe extern "C" fn rr_bytes_free(b: RrBytes) {
    if !b.data.is_null() {
        let mut b = Box::from_raw(std::ptr::slice_from_raw_parts_mut(b.data, b.len));
        b.zeroize();
    }
}

/// Call once, first thing.
#[no_mangle]
pub extern "C" fn rr_start() {
    quiet(crate::harden::harden_process);
}

/// The rules of a device-management system (`policy::managed` says how they are
/// read). Call at start and whenever they change. Gives back the rules now in
/// force, and `changed` if that is not what held before.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_policy_set(json: RrStr) -> RrReply {
    reply(|| {
        // A text that can't be read restricts everything.
        let rules = policy::managed(std::str::from_utf8(bytes(json)).unwrap_or_default());
        let changed = policy::set_app(&rules);
        let p = policy::get();
        Ok(json!({
            "changed": changed,
            "any": p.any(),
            "rules": p.ipad_words(),
            "max_auto_lock": p.max_auto_lock,
            "no_clipboard": p.no_clipboard,
            "no_public_vnc": p.no_public_vnc,
            "valid_rdp_certificate": p.valid_rdp_certificate,
            "no_saved_passwords": p.no_saved_passwords,
            "no_export": p.no_export,
            "no_legacy_ssh": p.no_legacy_ssh,
        }))
    })
}

// --------------------------------------------------------------- vault ---

/// Goes up at every lock. Whoever opens the vault meanwhile must not leave it
/// open: the app may have gone to the background in between.
static LOCKS: AtomicU64 = AtomicU64::new(0);
/// Wrong passwords in a row, and when the last one was.
static WRONG: Mutex<(u32, Option<Instant>)> = Mutex::new((0, None));

fn waiting() -> Duration {
    let (fails, last) = *lock(&WRONG);
    last.map_or(Duration::ZERO, |t| unlock::throttle(fails).saturating_sub(t.elapsed()))
}

fn wrong_password() {
    let mut w = lock(&WRONG);
    *w = (w.0.saturating_add(1), Some(Instant::now()));
}

fn too_many(wait: Duration) -> Fail {
    Fail(RR_WAIT, format!("Too many wrong passwords. Try again in {} s.", wait.as_secs() + 1))
}

/// Makes `v` the open vault, unless a lock came in between.
fn install(v: Vault, locks: u64) -> Answer {
    let mut g = vault::guard();
    if LOCKS.load(Ordering::Acquire) != locks {
        return Err(locked());
    }
    *g = Some(v);
    *lock(&WRONG) = (0, None);
    Ok(Value::Null)
}

fn open_failed(e: OpenError) -> Fail {
    let code = match e {
        OpenError::BadPassword => RR_WRONG_PASSWORD,
        OpenError::NeedsPasskey => RR_NEEDS_PASSKEY,
        _ => RR_ERROR,
    };
    Fail(code, e.to_string())
}

fn vault_state() -> Value {
    let dir = store::data_dir();
    let m = vault::methods(&dir);
    let open = vault::with(|v| {
        json!({
            "auto_lock_minutes": v.auto_lock_minutes(),
            "passkeys": v.passkeys().iter().map(|p| json!({ "name": p.name, "here": p.kind == passkey::KIND })).collect::<Vec<_>>(),
            "passkey_required": v.passkey_required(),
        })
    });
    json!({
        "exists": vault::vault_exists(&dir),
        "password": m.password,
        "passkey": m.passkey,
        "passkey_unavailable": passkey::unavailable(),
        "wait_seconds": waiting().as_millis().div_ceil(1000) as u64,
        "min_password": vault::MIN_PASSWORD_LEN,
        "open": open,
    })
}

/// Is there a vault, how does it open, and is it open now?
#[no_mangle]
pub extern "C" fn rr_vault_state() -> RrReply {
    reply(|| Ok(vault_state()))
}

/// Slow on purpose (key derivation): not on the main thread.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_create(password: RrStr) -> RrReply {
    reply(|| create(&text(password)?, KdfParams::DEFAULT))
}

fn create(password: &str, kdf: KdfParams) -> Answer {
    let locks = LOCKS.load(Ordering::Acquire);
    let dir = store::data_dir();
    let v = Vault::create(&dir, password, kdf, false)?;
    crate::winsec::make_private(&dir);
    audit::log("vault.created", "imported=no");
    install(v, locks)
}

/// Opens with the master password, or with it and the recovery code when the
/// passkey is required (`code` empty otherwise). Slow on purpose.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_vault_open(password: RrStr, code: RrStr) -> RrReply {
    reply(|| open(&text(password)?, &text(code)?))
}

fn open(password: &str, code: &str) -> Answer {
    let wait = waiting();
    if !wait.is_zero() {
        return Err(too_many(wait));
    }
    let locks = LOCKS.load(Ordering::Acquire);
    let r = unlock::open_typed(&store::data_dir(), password, Some(code).filter(|c| !c.is_empty()));
    audit::log(if r.is_ok() { "vault.unlocked" } else { "vault.unlock_failed" }, if code.is_empty() { "method=password" } else { "method=recovery-code" });
    match r {
        Ok((mut v, used)) => {
            if let Ok(true) = v.upgrade_kdf(&used) {
                audit::log("vault.kdf_upgraded", "");
            }
            install(v, locks)
        }
        Err(e) => {
            if matches!(e, OpenError::BadPassword) {
                wrong_password();
            }
            Err(open_failed(e))
        }
    }
}

/// Opens with Face ID or Touch ID. Waits for the person: not on the main thread.
#[no_mangle]
pub extern "C" fn rr_vault_open_passkey() -> RrReply {
    reply(|| open_passkey(passkey::open))
}

fn open_passkey(ask: impl FnOnce(&[u8; 32], &[&[u8]]) -> anyhow::Result<(usize, vault::Key)>) -> Answer {
    let locks = LOCKS.load(Ordering::Acquire);
    let r = Vault::open_passkey(&store::data_dir(), ask);
    audit::log(if r.is_ok() { "vault.unlocked" } else { "vault.unlock_failed" }, "method=passkey");
    install(r?, locks)
}

/// Turns on Face ID or Touch ID for the open vault. Waits for the person.
#[no_mangle]
pub extern "C" fn rr_vault_add_passkey() -> RrReply {
    reply(|| {
        let challenge = vault::with(|v| v.passkey_challenge()).ok_or_else(locked)?;
        let made = passkey::create(&challenge, passkey::Place::ThisComputer)?;
        let what = if cfg!(target_os = "ios") { "This device" } else { "This Mac" };
        let r = vault::with(|v| v.add_passkey(&format!("{what}, added {}", &audit::timestamp()[..10]), &challenge, &made)).ok_or_else(locked)?;
        audit::log("vault.passkey_added", if r.is_ok() { "result=ok" } else { "result=failed" });
        r?;
        Ok(Value::Null)
    })
}

/// `index` counts in the order of `rr_vault_state`.
#[no_mangle]
pub extern "C" fn rr_vault_remove_passkey(index: usize) -> RrReply {
    reply(|| {
        vault::with(|v| v.remove_passkey(index)).ok_or_else(locked)??;
        audit::log("vault.passkey_removed", "");
        Ok(Value::Null)
    })
}

#[no_mangle]
pub extern "C" fn rr_vault_set_auto_lock(minutes: u32) -> RrReply {
    reply(|| {
        vault::with(|v| v.set_auto_lock_minutes(minutes).map(|()| v.log_auto_lock())).ok_or_else(locked)??;
        Ok(Value::Null)
    })
}

/// Wipes the open vault and unfinished imports from memory. Connections stay,
/// as on the desktop; the app hides them.
#[no_mangle]
pub extern "C" fn rr_vault_lock() {
    quiet(|| {
        let was_open = {
            let mut g = vault::guard();
            LOCKS.fetch_add(1, Ordering::AcqRel);
            let was_open = g.is_some();
            // Every change here is saved at once, so nothing can be lost.
            let _ = vault::lock_in(&mut g);
            was_open
        };
        lock(&IMPORTS).clear();
        *lock(&TAILNET) = None;
        *lock(&LISTED) = Value::Null;
        if was_open {
            audit::log("vault.locked", "reason=app");
        }
    });
}

// ------------------------------------------------------------ sessions ---

/// Changes the store and saves it. If saving fails, nothing changes.
fn change<T>(f: impl FnOnce(&mut Store) -> Result<T, Fail>) -> Result<T, Fail> {
    vault::with(|v| {
        let before = v.store().clone();
        let mut new = before.clone();
        let t = f(&mut new)?;
        if let Err(e) = v.save_store(new) {
            // Back to what is on the disk. This tries to save once more, and
            // may fail again: nothing is lost by that.
            let _ = v.save_store(before);
            return Err(e.into());
        }
        Ok(t)
    })
    .ok_or_else(locked)?
}

/// `{"sessions": [...], "credentials": [...]}`, each with `has_password`.
#[no_mangle]
pub extern "C" fn rr_sessions() -> RrReply {
    reply(|| {
        vault::with(|v| {
            let with_flag = |j: serde_json::Result<Value>, key: String| -> Answer {
                let mut j = j.map_err(anyhow::Error::from)?;
                j["has_password"] = v.has_secret(&key).into();
                Ok(j)
            };
            let mut sessions: Vec<Value> = v.store().sessions.iter().map(|s| with_flag(serde_json::to_value(s), secrets::session_key(&s.id))).collect::<Result<_, _>>()?;
            for (j, s) in sessions.iter_mut().zip(&v.store().sessions) {
                j["has_key"] = v.has_secret(&key_name(&s.id)).into();
            }
            let credentials: Vec<Value> = v.store().credentials.iter().map(|c| with_flag(serde_json::to_value(c), secrets::credential_key(&c.id))).collect::<Result<_, _>>()?;
            Ok(json!({ "sessions": sessions, "credentials": credentials }))
        })
        .ok_or_else(locked)?
    })
}

/// Lays `patch` over `base`: the app only sends the fields it shows, and the
/// others (RDP options, say) stay as they are.
fn overlay(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                overlay(b.entry(k).or_insert(Value::Null), v);
            }
        }
        (b, p) => *b = p,
    }
}

fn patched<T: serde::Serialize + serde::de::DeserializeOwned>(old: &T, patch: Value) -> Result<T, Fail> {
    let mut j = serde_json::to_value(old).map_err(anyhow::Error::from)?;
    overlay(&mut j, patch);
    serde_json::from_value(j).map_err(|e| Fail(RR_ERROR, format!("Not saved: {e}")))
}

fn parse(json: &str) -> Result<(Value, String), Fail> {
    let v: Value = serde_json::from_str(json).map_err(anyhow::Error::from)?;
    let id = v["id"].as_str().unwrap_or_default().to_string();
    Ok((v, id))
}

/// Only ids like the ones made here: they end up in the log.
fn good_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Adds or changes a session: a JSON object with an `id` (left out for a new
/// one) and the fields to change. An empty password leaves the saved one
/// alone. Gives back `{"id": ...}`.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_session_save(json: RrStr, password: RrStr) -> RrReply {
    reply(|| {
        let (patch, id) = parse(&text(json)?)?;
        let password = text(password)?;
        let id = change(|st| {
            let old = st.sessions.iter().position(|s| s.id == id);
            let new = old.map_or_else(Session::default, |i| st.sessions[i].clone());
            let mut s = patched(&new, patch)?;
            if old.is_none() && !good_id(&s.id) {
                s.id = store::new_id();
            }
            s.group = s.group.trim().to_string();
            let id = s.id.clone();
            match old {
                Some(i) => st.sessions[i] = s,
                None => st.sessions.push(s),
            }
            Ok(id)
        })?;
        save_password(&secrets::session_key(&id), &password)?;
        Ok(json!({ "id": id }))
    })
}

/// The same for a shared login.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_credential_save(json: RrStr, password: RrStr) -> RrReply {
    reply(|| {
        let (patch, id) = parse(&text(json)?)?;
        let password = text(password)?;
        let id = change(|st| {
            let old = st.credentials.iter().position(|c| c.id == id);
            let new = old.map_or_else(Credential::default, |i| st.credentials[i].clone());
            let mut c = patched(&new, patch)?;
            if old.is_none() && !good_id(&c.id) {
                c.id = store::new_id();
            }
            let id = c.id.clone();
            match old {
                Some(i) => st.credentials[i] = c,
                None => st.credentials.push(c),
            }
            Ok(id)
        })?;
        save_password(&secrets::credential_key(&id), &password)?;
        Ok(json!({ "id": id }))
    })
}

fn save_password(key: &str, password: &str) -> Result<(), Fail> {
    if !password.is_empty() {
        secrets::set(key, password).map_err(|e| Fail(RR_ERROR, format!("Password not saved: {e:#}")))?;
    }
    Ok(())
}

/// Only if there is one, or the log would tell of passwords that never were.
fn delete_saved(key: &str) -> Result<(), Fail> {
    if vault::with(|v| v.has_secret(key)).ok_or_else(locked)? {
        secrets::delete(key)?;
    }
    Ok(())
}

/// Deletes a session with its password.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_session_delete(id: RrStr) -> RrReply {
    reply(|| {
        let id = text(id)?;
        change(|st| {
            st.sessions.retain(|s| s.id != *id);
            Ok(())
        })?;
        audit::log("session.deleted", &format!("session={}", if good_id(&id) { &id } else { "other" }));
        delete_saved(&key_name(&id))?;
        delete_saved(&secrets::session_key(&id))?;
        Ok(Value::Null)
    })
}

/// Deletes a shared login with its password. Sessions that used it will ask.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_credential_delete(id: RrStr) -> RrReply {
    reply(|| {
        let id = text(id)?;
        change(|st| {
            st.credentials.retain(|c| c.id != *id);
            for s in st.sessions.iter_mut().filter(|s| s.credential_id.as_deref() == Some(id.as_str())) {
                s.credential_id = None;
            }
            Ok(())
        })?;
        audit::log("credential.deleted", &format!("credential={}", if good_id(&id) { &id } else { "other" }));
        delete_saved(&secrets::credential_key(&id))?;
        Ok(Value::Null)
    })
}

/// Saves the private key an SSH session logs in with, or removes it if the
/// text is empty.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_session_set_key(id: RrStr, key: RrStr) -> RrReply {
    reply(|| {
        let (id, key) = (text(id)?, text(key)?);
        if !vault::with(|v| v.store().sessions.iter().any(|s| s.id == *id)).ok_or_else(locked)? {
            return Err(Fail(RR_ERROR, "Save the session first.".into()));
        }
        if key.trim().is_empty() {
            secrets::delete(&key_name(&id))?;
        } else if !key.contains("PRIVATE KEY") && !key.trim_start().starts_with("PuTTY-User-Key-File") {
            return Err(Fail(RR_ERROR, "That isn't a private key. It starts with a line like \"-----BEGIN OPENSSH PRIVATE KEY-----\".".into()));
        } else {
            secrets::set(&key_name(&id), &format!("{}\n", key.trim()))?;
        }
        Ok(Value::Null)
    })
}

/// Forgets the key of an SSH session's server, so that the next connection
/// asks about it again. Gives back whether it was known.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_session_forget_server(id: RrStr) -> RrReply {
    reply(|| {
        let id = text(id)?;
        let s = vault::with(|v| v.store().sessions.iter().find(|s| s.id == *id).cloned()).ok_or_else(locked)?;
        let s = s.ok_or_else(|| anyhow!("That session is gone."))?;
        forget_server(&s)
    })
}

#[cfg(target_os = "ios")]
fn forget_server(s: &Session) -> Answer {
    let known = crate::ssh_core::known_hosts::forget(&store::data_dir().join("known_hosts"), s.host.trim(), s.port).map_err(anyhow::Error::from)?;
    if known {
        audit::log("ssh.server_forgotten", &format!("session={}", if good_id(&s.id) { &s.id } else { "other" }));
    }
    Ok(known.into())
}
#[cfg(not(target_os = "ios"))]
fn forget_server(_: &Session) -> Answer {
    Err(Fail(RR_NOT_YET, "SSH".into()))
}

/// Forgets a session's own saved password.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_session_forget_password(id: RrStr) -> RrReply {
    reply(|| {
        secrets::delete(&secrets::session_key(&text(id)?))?;
        Ok(Value::Null)
    })
}

/// Moves every session in folder `from` to folder `to`.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_folder_rename(from: RrStr, to: RrStr) -> RrReply {
    reply(|| {
        let (from, to) = (text(from)?, text(to)?);
        change(|st| {
            st.sessions.iter_mut().filter(|s| s.group == *from).for_each(|s| s.group = to.trim().to_string());
            Ok(())
        })?;
        Ok(Value::Null)
    })
}

// -------------------------------------------------------------- import ---

static IMPORTS: Mutex<Vec<(u64, Import)>> = Mutex::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Far more than thousands of sessions need.
const MAX_FILE: usize = 64 << 20;

/// Decrypts an export from the desktop app (or a copied vault). Slow on
/// purpose. Says what is in it, and its number for `rr_import_apply`.
///
/// # Safety
/// The data and texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_import_open(file: RrStr, password: RrStr, code: RrStr) -> RrReply {
    reply(|| {
        if file.len > MAX_FILE {
            return Err(Fail(RR_ERROR, "That file is too large to be an export of your sessions.".into()));
        }
        let (password, code) = (text(password)?, text(code)?);
        let locks = LOCKS.load(Ordering::Acquire);
        let import = unlock::open_export(bytes(file), &password, Some(code.as_str()).filter(|c| !c.is_empty()))?;
        let g = vault::guard();
        let v = g.as_ref().filter(|_| LOCKS.load(Ordering::Acquire) == locks).ok_or_else(locked)?;
        let (c, items) = (v.compare(&import), v.preview(&import));
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut all = lock(&IMPORTS);
        all.clear(); // one at a time
        all.push((id, import));
        Ok(json!({ "id": id, "sessions": c.sessions, "credentials": c.credentials, "passwords": c.passwords, "keys": c.keys, "existing": c.existing, "extra_args": c.extra_args, "items": items }))
    })
}

/// Adds what is in the file to the vault. Items that are there already only
/// change with `replace`.
#[no_mangle]
pub extern "C" fn rr_import_apply(id: u64, replace: bool) -> RrReply {
    reply(|| {
        let found = {
            let mut all = lock(&IMPORTS);
            all.iter().position(|(n, _)| *n == id).map(|at| all.remove(at).1)
        };
        let import = found.ok_or_else(|| Fail(RR_ERROR, "Open the file again.".into()))?;
        let m = vault::with(|v| v.merge(&import, replace)).ok_or_else(locked)??;
        audit::log("vault.imported", &format!("sessions={} credentials={} passwords={}", m.sessions, m.credentials, m.passwords));
        Ok(json!({ "sessions": m.sessions, "credentials": m.credentials, "passwords": m.passwords }))
    })
}

/// Forgets an import that wasn't applied.
#[no_mangle]
pub extern "C" fn rr_import_close(id: u64) {
    quiet(|| lock(&IMPORTS).retain(|(n, _)| *n != id));
}

// ----------------------------------------------------------- Tailscale ---

/// The last list. None: nothing asked yet, or being asked right now for the
/// first time.
static TAILNET: Mutex<Option<Tailnet>> = Mutex::new(None);
/// What the app sees while a new list is on its way.
static LISTED: Mutex<Value> = Mutex::new(Value::Null);
static ASKING: Mutex<()> = Mutex::new(());
/// Goes up when the key changes, so that an answer for the old one is dropped.
static KEYS: AtomicU64 = AtomicU64::new(0);

/// Sends one request and returns the HTTP status, or 0 for no answer. `post`
/// is null for a GET, `bearer` is null without one. The body goes to
/// `rr_answer_add`, during the call only. See `tailnet::Web` for the rules.
pub type RrWeb = extern "C" fn(context: *mut c_void, url: RrStr, post: RrStr, bearer: RrStr, timeout_seconds: u32, answer: *mut c_void) -> u16;

struct AppWeb(RrWeb, *mut c_void);

impl tailnet::Web for AppWeb {
    fn send(&mut self, r: &tailnet::Request, answer: &mut tailnet::Answer) -> Option<u16> {
        let some = |b: Option<&[u8]>| b.map_or(RrStr { data: std::ptr::null(), len: 0 }, |b| RrStr { data: b.as_ptr(), len: b.len() });
        let status = (self.0)(
            self.1,
            some(Some(r.url.as_bytes())),
            some(r.post),
            some(r.bearer.map(str::as_bytes)),
            r.timeout.as_secs() as u32,
            std::ptr::from_mut(answer).cast(),
        );
        Some(status).filter(|s| *s != 0)
    }
}

/// A part of the answer to an `RrWeb` request. False: stop, it is too big.
///
/// # Safety
/// `answer` is what the running `RrWeb` call was given, used by one thread at
/// a time, and `part` is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_answer_add(answer: *mut c_void, part: RrStr) -> bool {
    quiet(|| answer.cast::<tailnet::Answer>().as_mut().is_some_and(|a| a.add(bytes(part))))
}

/// Saves the Tailscale key in the vault, or removes it if the text is empty.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_tailnet_set_key(key: RrStr) -> RrReply {
    reply(|| {
        let key = text(key)?;
        let key = key.trim();
        vault::with(|_| ()).ok_or_else(locked)?;
        if key.is_empty() {
            secrets::delete(tailnet::VAULT_KEY)?;
        } else {
            tailnet::check_key(key).map_err(|p| Fail(RR_ERROR, p.to_string()))?;
            secrets::set(tailnet::VAULT_KEY, key)?;
        }
        let _g = vault::guard();
        KEYS.fetch_add(1, Ordering::AcqRel);
        *lock(&TAILNET) = None;
        *lock(&LISTED) = Value::Null;
        Ok(Value::Null)
    })
}

/// `{"has_key", "problem", "computers": [{"name", "host", "known_as",
/// "protocol", "online", "mine"}]}`. Quick; `rr_tailnet_refresh` updates it.
#[no_mangle]
pub extern "C" fn rr_tailnet_state() -> RrReply {
    reply(|| {
        // A rule against saved passwords also stops a key saved earlier.
        let has_key = vault::with(|v| v.has_secret(tailnet::VAULT_KEY)).ok_or_else(locked)? && !policy::get().no_saved_passwords;
        let l = lock(&LISTED);
        let list = l.get("computers").cloned().unwrap_or_else(|| json!([]));
        Ok(json!({ "has_key": has_key, "problem": l["problem"], "computers": if has_key { list } else { json!([]) } }))
    })
}

/// Asks Tailscale again if the list is old, or `by_hand`. `own` is a JSON list
/// of this device's addresses. Slow. Does nothing while another one runs.
///
/// # Safety
/// The text is readable during the call; `web` is called with `context` before
/// it returns, on the same thread.
#[no_mangle]
pub unsafe extern "C" fn rr_tailnet_refresh(own: RrStr, by_hand: bool, web: RrWeb, context: *mut c_void) -> RrReply {
    reply(|| {
        let own: Vec<String> = serde_json::from_str(&text(own)?).unwrap_or_default();
        let own: Vec<std::net::IpAddr> = own.iter().filter_map(|a| a.parse().ok()).collect();
        let Ok(_one) = ASKING.try_lock() else { return Ok(Value::Null) };
        let now = || (LOCKS.load(Ordering::Acquire), KEYS.load(Ordering::Acquire));
        let then = now();
        if !vault::with(|v| v.has_secret(tailnet::VAULT_KEY)).ok_or_else(locked)? {
            return Ok(Value::Null);
        }
        let mut net = lock(&TAILNET).take().unwrap_or_default();
        let key = || secrets::get(tailnet::VAULT_KEY).map(Zeroizing::new);
        net.refresh(&mut AppWeb(web, context), key, &own, std::time::SystemTime::now(), by_hand);
        let computers: Vec<Value> = net.computers().iter().map(|c| {
            json!({ "name": c.name, "host": c.ip, "known_as": c.known_as, "protocol": Protocol::from(c.kind), "online": c.online, "mine": c.mine })
        }).collect();
        // Not if the vault was locked, or the key changed, in the meantime.
        let _g = vault::guard();
        if now() == then {
            *lock(&LISTED) = json!({ "problem": net.problem().map(|p| p.to_string()), "computers": computers });
            *lock(&TAILNET) = Some(net);
        }
        Ok(Value::Null)
    })
}

/// The computers on this network, from what Bonjour reported: a JSON list of
/// `{"name", "service", "host", "ips", "port"}`. Cleaned, and each once:
/// `[{"name", "ip", "host", "ways": [{"protocol", "port"}]}]`. `known` is a JSON
/// list of hosts to leave out, since they are in the app's list already.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_nearby(heard: RrStr, known: RrStr) -> RrReply {
    reply(|| {
        let heard: Vec<crate::nearby::Heard> = serde_json::from_str(&text(heard)?).map_err(anyhow::Error::from)?;
        let known: Vec<String> = serde_json::from_str(&text(known)?).map_err(anyhow::Error::from)?;
        let known = known.iter().map(|h| h.trim().to_lowercase()).collect();
        let all = crate::nearby::computers(&heard, &known);
        Ok(all.iter().map(|c| {
            let ways: Vec<Value> = c.ways.iter().map(|(k, port)| json!({ "protocol": Protocol::from(*k), "port": port })).collect();
            json!({ "name": c.name, "ip": c.ip.to_string(), "host": c.host, "ways": ways })
        }).collect())
    })
}

// ------------------------------------------------------------- screens ---

/// Something changed: `RR_WAKE_STATE` or `RR_WAKE_PICTURE`. Comes from any
/// thread and must return at once, without calling this library.
pub type RrWake = extern "C" fn(context: *mut c_void, what: i32);
pub const RR_WAKE_STATE: i32 = 0;
pub const RR_WAKE_PICTURE: i32 = 1;

struct Wake(RrWake, *mut c_void);
// SAFETY: the pointer is only handed back to the app, whose callback may run
// on any thread (see the header).
unsafe impl Send for Wake {}

#[derive(Default)]
struct State {
    /// "connecting", "connected", "reconnecting" or "closed".
    status: &'static str,
    reason: Option<String>,
    name: String,
    detail: String,
    log: Vec<String>,
    clipboard: Option<String>,
    /// Shown by the app, answered with `rr_screen_answer`.
    question: Option<Value>,
    /// Ask for a login before connecting again.
    login_refused: bool,
}

/// A connected computer whose screen is shown.
struct Screen {
    session: String,
    view_only: bool,
    clipboard: bool,
    /// Why there is no live video although the session asks for it.
    live_missing: Option<String>,
    state: Mutex<State>,
    /// The connection, unless it is VNC: that uses the next two.
    remote: OnceLock<Box<dyn Remote>>,
    shared: Mutex<Option<Arc<Shared>>>,
    input: Mutex<Input>,
    /// The mouse pointer's new shape, unless it is VNC.
    pointer: Mutex<Option<Shape>>,
    wake: Mutex<Option<Wake>>,
    /// Size the app was last told.
    size: Mutex<(usize, usize)>,
    /// Ends a login that is under way, too.
    cancelled: login::Stop,
    /// An SSH terminal, where pasting stays allowed without clipboard sharing.
    terminal: bool,
}

static SCREENS: Mutex<Option<HashMap<u64, Arc<Screen>>>> = Mutex::new(None);

fn screen(id: u64) -> Option<Arc<Screen>> {
    lock(&SCREENS).as_ref()?.get(&id).cloned()
}

impl Screen {
    fn wake(&self, what: i32) {
        if let Some(Wake(f, context)) = &*lock(&self.wake) {
            f(*context, what);
        }
    }

    fn say(&self, status: Option<&'static str>, reason: Option<String>, line: String) {
        {
            let mut s = lock(&self.state);
            if let Some(status) = status {
                (s.status, s.reason) = (status, reason);
            }
            s.log.push(line);
            let excess = s.log.len().saturating_sub(200);
            s.log.drain(..excess);
        }
        self.wake(RR_WAKE_STATE);
    }

    fn shared(&self) -> Option<Arc<Shared>> {
        lock(&self.shared).clone()
    }

    fn remote(&self) -> Option<&dyn Remote> {
        self.remote.get().map(|r| &**r)
    }

    /// Input goes only to a working connection the user may control.
    fn send(&self, f: impl FnOnce(&mut Input, bool)) {
        if self.view_only || lock(&self.state).status != "connected" {
            return;
        }
        let Some(sh) = self.shared() else { return };
        // Held while sending, so that what two threads send stays in order.
        let mut i = lock(&self.input);
        f(&mut i, sh.is_live());
        let out = std::mem::take(&mut i.out);
        if !out.is_empty() {
            sh.input(&out);
        }
    }

    fn close(&self) {
        *lock(&self.wake) = None;
        self.cancelled.store(true, Ordering::Release);
        if let Some(sh) = self.shared() {
            sh.close();
        }
    }
}

/// News from a connection that isn't VNC. Weak: the screen owns the connection.
struct News(Weak<Screen>);

impl News {
    fn with(&self, f: impl FnOnce(&Screen)) {
        if let Some(sc) = self.0.upgrade() {
            f(&sc);
        }
    }
}

impl Tell for News {
    fn status(&self, status: &'static str, reason: Option<String>) {
        self.with(|sc| {
            let line = reason.as_ref().map_or(status.into(), |r| format!("{status}: {r}"));
            sc.say(Some(status), reason, line);
        });
    }

    fn login_refused(&self) {
        self.with(|sc| lock(&sc.state).login_refused = true);
    }

    fn ask(&self, question: Option<Value>) {
        self.with(|sc| {
            let old = std::mem::replace(&mut lock(&sc.state).question, question.clone());
            if old != question {
                sc.wake(RR_WAKE_STATE);
            }
        });
    }

    fn picture(&self) {
        self.with(|sc| sc.wake(RR_WAKE_PICTURE));
    }

    fn pointer(&self, shape: Shape) {
        self.with(|sc| {
            *lock(&sc.pointer) = Some(shape);
            sc.wake(RR_WAKE_PICTURE);
        });
    }

    fn clipboard(&self, text: String) {
        self.with(|sc| {
            if sc.clipboard {
                lock(&sc.state).clipboard = Some(text);
                sc.wake(RR_WAKE_STATE);
            }
        });
    }

    fn security(&self, what: &str, detail: &str) {
        audit::log(what, detail);
    }
}

/// Touches and keys as messages for the other computer.
#[derive(Default)]
struct Input {
    out: Vec<u8>,
    keys: Vec<u32>,
    mask: u8,
    at: (u16, u16),
    sent: Option<Instant>,
    /// A move that waits for its turn, on slow links.
    waiting: bool,
    interval: Duration,
    wheel: (f32, f32),
}

/// Scrolling in the standard mode: points for one "click" of a wheel.
const POINTS_PER_CLICK: f32 = 50.0;

impl Input {
    fn point(&mut self) {
        self.out.extend(rfb::pointer_event(self.mask, self.at.0, self.at.1));
        (self.sent, self.waiting) = (Some(Instant::now()), false);
    }

    fn due(&self) -> bool {
        self.sent.is_none_or(|t| t.elapsed() >= self.interval)
    }

    /// Clicks go out at once; moves no faster than the link takes them.
    fn pointer(&mut self, mask: u8, x: u16, y: u16) {
        let (clicked, moved) = (mask != self.mask, (x, y) != self.at || self.sent.is_none());
        (self.mask, self.at) = (mask, (x, y));
        if clicked || (moved && self.due()) {
            self.point();
        } else {
            self.waiting |= moved;
        }
    }

    fn overdue(&mut self) {
        if self.waiting && self.due() {
            self.point();
        }
    }

    /// Positive: the content moves right and down.
    fn scroll(&mut self, dx: f32, dy: f32, live: bool) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        self.wheel.0 += dx.clamp(-5000.0, 5000.0);
        self.wheel.1 += dy.clamp(-5000.0, 5000.0);
        let (x, y) = self.at;
        if live {
            let whole = (self.wheel.0.trunc(), self.wheel.1.trunc());
            self.wheel = (self.wheel.0 - whole.0, self.wheel.1 - whole.1);
            if whole != (0.0, 0.0) {
                self.out.extend(hp::scroll(x, y, whole.0 as i32, whole.1 as i32));
            }
            return;
        }
        for (acc, plus, minus) in [(&mut self.wheel.1, 8, 16), (&mut self.wheel.0, 32, 64)] {
            let n = (*acc / POINTS_PER_CLICK).trunc();
            *acc -= n * POINTS_PER_CLICK;
            let bit = if n > 0.0 { plus } else { minus };
            for _ in 0..n.abs() as usize {
                self.out.extend(rfb::pointer_event(self.mask | bit, x, y));
                self.out.extend(rfb::pointer_event(self.mask, x, y));
            }
        }
    }

    fn key(&mut self, down: bool, keysym: u32) {
        let held = self.keys.iter().position(|k| *k == keysym);
        match (down, held) {
            (true, None) => self.keys.push(keysym),
            (true, Some(_)) => {} // repeats
            (false, Some(i)) => drop(self.keys.remove(i)),
            (false, None) => return,
        }
        self.out.extend(rfb::key_event(down, keysym));
    }

    fn release_all(&mut self) {
        while let Some(k) = self.keys.pop() {
            self.out.extend(rfb::key_event(false, k));
        }
        if self.mask != 0 {
            self.mask = 0;
            self.point();
        }
    }
}

/// Finds the login of a session, or says that it has to be asked for.
fn login_for(s: &Session, saved: bool, typed: Option<Login>, remember: bool) -> Result<Login, Fail> {
    let shared = match s.credential_id.as_deref() {
        Some(id) => vault::with(|v| v.store().credential(id).cloned()).flatten(),
        None => None,
    };
    let key = match &shared {
        Some(c) => Some(secrets::credential_key(&c.id)),
        None => saved.then(|| secrets::session_key(&s.id)),
    };
    let username = shared.as_ref().map_or(&s.username, |c| &c.username).clone();
    if let Some(l) = typed {
        if let Some(key) = key.filter(|_| remember && !policy::get().no_saved_passwords) {
            secrets::set(&key, &l.password)?;
        }
        if saved && shared.is_none() && l.username != s.username {
            change(|st| {
                st.sessions.iter_mut().filter(|x| x.id == s.id).for_each(|x| x.username = l.username.clone());
                Ok(())
            })?;
        }
        return Ok(l);
    }
    match key.as_deref().and_then(secrets::get) {
        Some(p) => Ok(Login { username, password: Zeroizing::new(p) }),
        // SSH asks later, for what the server wants. That may be a key only.
        None if s.protocol == Protocol::Ssh => Ok(Login { username, password: Zeroizing::default() }),
        None => {
            let ask = json!({ "username": username, "can_remember": key.is_some() && !policy::get().no_saved_passwords });
            Err(Fail(RR_NEEDS_LOGIN, ask.to_string()))
        }
    }
}

/// Where an SSH session's private key is kept.
fn key_name(session: &str) -> String {
    secrets::private_key(session)
}

/// The number called `name` in `v`, or 0.
fn number(v: &Value, name: &str) -> u32 {
    v[name].as_u64().and_then(|n| n.try_into().ok()).unwrap_or(0)
}

/// Connects to a session, given as JSON: `{"id": ...}` for a saved one, or its
/// fields for one that isn't saved. `view` in it is the room there is: `width`
/// and `height` in pixels, `scale` in percent, `cols` and `rows`. Without a typed login (`username` and
/// `password` null) the saved one is used, or `RR_NEEDS_LOGIN` comes back.
/// Gives back `{"screen": number}`; the rest follows through `wake`.
///
/// # Safety
/// The texts are readable during the call. `wake` may be called with `context`
/// from any thread until `rr_screen_close` has returned.
#[no_mangle]
pub unsafe extern "C" fn rr_screen_open(json: RrStr, username: RrStr, password: RrStr, remember: bool, wake: RrWake, context: *mut c_void) -> RrReply {
    reply(|| {
        let (fields, id) = parse(&text(json)?)?;
        let v = &fields["view"];
        let view = View { width: number(v, "width"), height: number(v, "height"), scale: number(v, "scale"), cols: number(v, "cols") as u16, rows: number(v, "rows") as u16 };
        let typed = if username.data.is_null() && password.data.is_null() { None } else { Some(Login { username: text(username)?.to_string(), password: text(password)? }) };
        let saved = vault::with(|v| v.store().sessions.iter().find(|s| s.id == id).cloned()).ok_or_else(locked)?;
        let is_saved = saved.is_some();
        let mut s = match saved {
            Some(s) => s,
            // Never with a saved login: it isn't known whose computer this is.
            None => Session { credential_id: None, ..patched(&Session::default(), fields)? },
        };
        s.host = s.host.trim().to_string();
        if s.protocol == Protocol::CloudPc {
            return Err(Fail(RR_NOT_YET, "Windows 365".into()));
        }
        if s.host.is_empty() {
            return Err(Fail(RR_ERROR, "Enter a host name or IP address first.".into()));
        }
        if s.host.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(Fail(RR_ERROR, "The host name contains characters that aren't allowed there.".into()));
        }
        // Someone who types "name@company" or "DOMAIN\name" means just that.
        let own_domain = typed.as_ref().is_some_and(|l| l.username.contains(['\\', '@']));
        let domain = match s.credential_id.as_deref() {
            _ if own_domain => String::new(),
            Some(id) => vault::with(|v| v.store().credential(id).map(|c| c.domain.clone())).flatten().unwrap_or_default(),
            None => s.domain.clone(),
        };
        let login = login_for(&s, is_saved, typed, remember)?;
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let what = format!("session={} protocol={}", if good_id(&s.id) { &s.id } else { "other" }, s.protocol.label());
        if s.protocol == Protocol::Vnc {
            audit::log("session.opened", &what);
            start(n, s, login, Wake(wake, context));
        } else {
            let sc = Arc::new(new_screen(&s, Wake(wake, context)));
            let remote = start_remote(&s, &domain, login, view, Arc::new(News(Arc::downgrade(&sc))))?;
            audit::log("session.opened", &what);
            let _ = sc.remote.set(remote);
            lock(&SCREENS).get_or_insert_with(HashMap::new).insert(n, sc.clone());
            // News that came before the app could look.
            sc.wake(RR_WAKE_STATE);
            sc.wake(RR_WAKE_PICTURE);
        }
        Ok(json!({ "screen": n }))
    })
}

#[allow(unused_variables)] // the two engines aren't built everywhere
fn start_remote(s: &Session, domain: &str, login: Login, view: View, news: Arc<dyn Tell>) -> Result<Box<dyn Remote>, Fail> {
    let (folder, rules) = (store::data_dir(), policy::get());
    match s.protocol {
        #[cfg(not(windows))]
        Protocol::Rdp => Ok(remote::rdp::start(remote::rdp::options(s, domain, login, view, folder.join("rdp-known-pcs.txt"), rules), s.rdp.dynamic_resolution, news)),
        #[cfg(target_os = "ios")]
        Protocol::Ssh => {
            let key = secrets::get(&key_name(&s.id)).filter(|_| good_id(&s.id)).map(Zeroizing::new);
            let failed = |e| Fail(RR_ERROR, e);
            let o = remote::ssh::options(s, login, key, view, folder.join("known_hosts"), rules).map_err(failed)?;
            remote::ssh::start(o, news).map_err(failed)
        }
        p => Err(Fail(RR_NOT_YET, p.label().into())),
    }
}

/// Live video needs an iPad whose chip can decode it. Without one the session
/// uses the standard mode, and says so.
fn live_video(s: &Session) -> Result<bool, String> {
    if !s.vnc.live {
        return Ok(false);
    }
    hp::usable().map(|_| true)
}

fn new_screen(s: &Session, wake: Wake) -> Screen {
    let is_vnc = s.protocol == Protocol::Vnc;
    let clipboard = match s.protocol {
        Protocol::Vnc => s.vnc.clipboard,
        Protocol::Rdp => s.rdp.clipboard,
        Protocol::Ssh | Protocol::CloudPc => false,
    };
    Screen {
        session: s.id.clone(),
        view_only: is_vnc && s.vnc.view_only,
        clipboard: clipboard && !policy::get().no_clipboard,
        live_missing: None,
        state: Mutex::new(State { status: "connecting", log: vec![format!("Connecting to {}:{} ...", s.host, s.port)], ..State::default() }),
        remote: OnceLock::new(),
        shared: Mutex::new(None),
        input: Mutex::new(Input::default()),
        pointer: Mutex::new(None),
        wake: Mutex::new(Some(wake)),
        size: Mutex::new((0, 0)),
        cancelled: login::Stop::default(),
        terminal: s.protocol == Protocol::Ssh,
    }
}

fn start(n: u64, s: Session, login: Login, wake: Wake) {
    let p = policy::get();
    let live = live_video(&s);
    let sc = Arc::new(Screen { live_missing: live.as_ref().err().cloned(), ..new_screen(&s, wake) });
    lock(&SCREENS).get_or_insert_with(HashMap::new).insert(n, sc.clone());
    let allow_public = p.vnc_public(s.vnc.allow_public);
    let conn = session::connector_with(s.host.clone(), s.port, login.username.clone(), login.password.to_string(), s.vnc.quality, allow_public, live.unwrap_or(false), s.vnc.allow_old_login, sc.cancelled.clone());
    std::thread::spawn(move || {
        if catch_unwind(AssertUnwindSafe(|| run(&sc, conn))).is_err() {
            if let Some(sh) = sc.shared() {
                sh.close();
            }
            sc.say(Some("closed"), Some("Something went wrong inside the app.".into()), "Disconnected".into());
        }
    });
}

/// Text the server chose, for one line.
fn one_line(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).take(100).collect()
}

fn run(sc: &Arc<Screen>, conn: session::Connector) {
    let failed = |e: anyhow::Error| {
        let e = format!("{e:#}");
        lock(&sc.state).login_refused = e.contains("authentication failed");
        sc.say(Some("closed"), Some(e.clone()), format!("Connection failed: {e}"));
    };
    let (link, info) = match conn() {
        Ok(v) => v,
        Err(e) => return failed(e),
    };
    if sc.cancelled.load(Ordering::Acquire) {
        return; // dropping the link ends it
    }
    let (detail, name, interval) = (session::describe(&info), one_line(&info.name), info.tuning.pointer_interval);
    let session::Session { shared, events } = match session::start(link, info, Some(conn)) {
        Ok(s) => s,
        Err(e) => return failed(e),
    };
    lock(&sc.input).interval = interval;
    *lock(&sc.shared) = Some(shared.clone());
    // Not an Arc: the connection must not keep the screen alive.
    let me = Arc::downgrade(sc);
    shared.set_wake(Arc::new(move || {
        if let Some(sc) = me.upgrade() {
            sc.wake(RR_WAKE_PICTURE);
        }
    }));
    if sc.cancelled.load(Ordering::Acquire) {
        shared.close();
    }
    {
        let mut st = lock(&sc.state);
        (st.name, st.detail) = (name.clone(), detail.clone());
    }
    sc.say(Some("connected"), None, format!("Connected to \"{name}\": {detail}"));
    for ev in events {
        match ev {
            session::Event::Clipboard(t) if sc.clipboard => {
                lock(&sc.state).clipboard = Some(t);
                sc.wake(RR_WAKE_STATE);
            }
            session::Event::Bell | session::Event::Clipboard(_) => {}
            session::Event::Reconnecting(why) => {
                sc.say(Some("reconnecting"), Some(why.clone()), format!("Connection lost ({why}); reconnecting ..."));
                // The other side forgets held keys when the line drops.
                let mut i = lock(&sc.input);
                *i = Input { interval: i.interval, ..Input::default() };
            }
            session::Event::Reconnected(d) => {
                lock(&sc.state).detail = d.clone();
                sc.say(Some("connected"), None, format!("Reconnected: {d}"));
            }
            session::Event::Closed(e) => {
                let line = e.as_ref().map_or("Disconnected".into(), |e| format!("Disconnected: {e}"));
                return sc.say(Some("closed"), e, line);
            }
        }
    }
}

/// How the connection is doing.
#[no_mangle]
pub extern "C" fn rr_screen_state(screen_id: u64) -> RrReply {
    reply(|| {
        let sc = screen(screen_id).ok_or_else(|| anyhow!("This connection is closed."))?;
        let sh = sc.shared();
        let st = lock(&sc.state);
        Ok(json!({
            "session": sc.session,
            "status": st.status,
            "reason": st.reason,
            "name": st.name,
            "detail": st.detail,
            "log": st.log,
            "view_only": sc.view_only,
            "live": sh.as_ref().is_some_and(|s| s.is_live()),
            "live_missing": sc.live_missing,
            "pictures": sh.as_ref().map_or(0, |s| s.pictures.load(Ordering::Relaxed)),
            "rtt_ms": sh.as_ref().map_or(0, |s| s.rtt_us.load(Ordering::Relaxed).div_ceil(1000)),
            "has_clipboard": st.clipboard.is_some(),
            "question": st.question,
            "login_refused": st.login_refused,
        }))
    })
}

pub type RrSize = extern "C" fn(context: *mut c_void, width: usize, height: usize);
/// `pixels` is the top left pixel of the rectangle (0x00RRGGBB, little
/// endian), `stride` the pixels from one row to the next.
pub type RrRect = extern "C" fn(context: *mut c_void, x: usize, y: usize, width: usize, height: usize, pixels: *const u32, stride: usize);

/// Hands over what changed since the last call: `size` first if the screen has
/// a new size, then `rect` for each area. Both are called before this returns,
/// must not call this library, and the pixels are only valid inside `rect`.
/// Call it once per display frame while the screen is shown. True if anything
/// changed.
#[no_mangle]
pub extern "C" fn rr_screen_frame(screen_id: u64, context: *mut c_void, size: RrSize, rect: RrRect) -> bool {
    quiet(|| {
        let Some(sc) = screen(screen_id) else { return false };
        if let Some(r) = sc.remote() {
            return r.frame(&mut |w, h| size(context, w, h), &mut |x, y, w, h, px, stride| rect(context, x, y, w, h, px.as_ptr(), stride));
        }
        sc.send(|i, _| i.overdue());
        let Some(sh) = sc.shared() else { return false };
        let mut areas = sh.take_damage();
        let fb = lock(&sh.fb);
        let (w, h) = (fb.width, fb.height);
        if w == 0 || h == 0 || fb.pixels.len() < w * h {
            return false;
        }
        let mut told = lock(&sc.size);
        if *told != (w, h) {
            *told = (w, h);
            areas = vec![crate::net::Rect { x: 0, y: 0, w, h }];
            size(context, w, h);
        }
        for a in &areas {
            let (x2, y2) = ((a.x + a.w).min(w), (a.y + a.h).min(h));
            if a.x < x2 && a.y < y2 {
                rect(context, a.x, a.y, x2 - a.x, y2 - a.y, fb.pixels[a.y * w + a.x..].as_ptr(), w);
            }
        }
        !areas.is_empty()
    })
}

/// The next `rr_screen_frame` gives size and picture in full, for a new view.
#[no_mangle]
pub extern "C" fn rr_screen_redraw(screen_id: u64) {
    quiet(|| {
        if let Some(sc) = screen(screen_id) {
            *lock(&sc.size) = (0, 0);
            if let Some(sh) = sc.shared() {
                sh.cursor_changed.store(true, Ordering::Release);
            }
            if let Some(r) = sc.remote() {
                r.redraw();
            }
            sc.wake(RR_WAKE_PICTURE);
        }
    });
}

/// `pixels`: `width` x `height`, 0xAARRGGBB in little endian (BGRA bytes),
/// colours multiplied by the opacity. `width` 0 hides the pointer.
pub type RrCursor = extern "C" fn(context: *mut c_void, width: usize, height: usize, hot_x: usize, hot_y: usize, pixels: *const u32);

/// Calls `cursor` before returning if the pointer has a new shape.
#[no_mangle]
pub extern "C" fn rr_screen_cursor(screen_id: u64, context: *mut c_void, cursor: RrCursor) -> bool {
    quiet(|| {
        let Some(sc) = screen(screen_id) else { return false };
        if sc.remote().is_some() {
            let Some(p) = lock(&sc.pointer).take() else { return false };
            let is_whole = p.width > 0 && p.width.checked_mul(p.height) == Some(p.pixels.len());
            let (w, h) = if is_whole { (p.width, p.height) } else { (0, 0) };
            cursor(context, w, h, p.hot_x, p.hot_y, p.pixels.as_ptr());
            return true;
        }
        let Some(sh) = sc.shared() else { return false };
        if !sh.cursor_changed.swap(false, Ordering::AcqRel) {
            return false;
        }
        let Some(c) = lock(&sh.cursor).clone() else { return false };
        let n = c.w * c.h;
        // An empty shape would make the pointer vanish.
        if n == 0 || c.pixels.len() < n || c.mask.len() < n || !c.mask.contains(&true) {
            return false;
        }
        let px: Vec<u32> = (0..n).map(|i| if c.mask[i] { 0xff00_0000 | c.pixels[i] } else { 0 }).collect();
        cursor(context, c.w, c.h, c.hot_x, c.hot_y, px.as_ptr());
        true
    })
}

/// Pointer at `x`, `y` in the other screen's pixels. `buttons`: 1 left,
/// 2 middle, 4 right, added up; and not with VNC 8 back, 16 forward.
#[no_mangle]
pub extern "C" fn rr_screen_pointer(screen_id: u64, buttons: u8, x: u16, y: u16) {
    quiet(|| {
        let Some(sc) = screen(screen_id) else { return };
        match sc.remote() {
            Some(r) => r.pointer(buttons & 31, x, y),
            None => sc.send(|i, _| i.pointer(buttons & 7, x, y)),
        }
    });
}

/// Scrolls at the pointer, in points. Positive moves the content right / down.
#[no_mangle]
pub extern "C" fn rr_screen_scroll(screen_id: u64, dx: f32, dy: f32) {
    quiet(|| {
        let Some(sc) = screen(screen_id) else { return };
        match sc.remote() {
            Some(r) => r.scroll(dx, dy),
            None => sc.send(|i, live| i.scroll(dx, dy, live)),
        }
    });
}

/// A key for anything but VNC: which one it is (USB HID usage), what it types
/// now and what it would type alone. `mods`, added up: 1 Control, 2 Option,
/// 4 Command, 8 Shift, 16 the Windows key.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_screen_press(screen_id: u64, usage: u16, down: bool, mods: u8, typed: RrStr, base: RrStr) {
    quiet(|| {
        let (Some(sc), Ok(typed), Ok(base)) = (screen(screen_id), text(typed), text(base)) else { return };
        if let Some(r) = sc.remote() {
            r.press(&Press { usage, down, mods: Mods::from_bits(mods), typed: &typed, base: &base });
        }
    });
}

/// The session's room on this device changed: pixels, the scale in percent,
/// and characters for a terminal.
#[no_mangle]
pub extern "C" fn rr_screen_resize(screen_id: u64, width: u32, height: u32, scale: u32, cols: u16, rows: u16) {
    quiet(|| {
        if let Some(r) = screen(screen_id).as_ref().and_then(|s| s.remote()) {
            r.resize(View { width, height, scale, cols, rows });
        }
    });
}

/// Answers the `question` with this number in `rr_screen_state`. `answer`: 0
/// no, 1 yes (or here is the text), 2 yes and remember it. False if it isn't
/// open any more.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_screen_answer(screen_id: u64, question: u64, answer: i32, typed: RrStr) -> bool {
    quiet(|| {
        let (Some(sc), Ok(typed)) = (screen(screen_id), text(typed)) else { return false };
        {
            let mut st = lock(&sc.state);
            if st.question.as_ref().is_none_or(|q| q["id"] != question) {
                return false;
            }
            st.question = None;
        }
        let answer = match answer {
            1 => remote::Answer::Yes,
            2 => remote::Answer::Always,
            _ => remote::Answer::No,
        };
        sc.remote().is_some_and(|r| r.answer(question, answer, typed))
    })
}

/// A terminal's screen, and the lines that left it from number `since` on.
#[no_mangle]
pub extern "C" fn rr_screen_terminal(screen_id: u64, since: u64) -> RrReply {
    reply(|| Ok(screen(screen_id).and_then(|s| s.remote().map(|r| r.terminal(since))).unwrap_or_default()))
}

/// A key as X11 keysym, pressed or released: for VNC.
#[no_mangle]
pub extern "C" fn rr_screen_key(screen_id: u64, down: bool, keysym: u32) {
    quiet(|| {
        if let Some(sc) = screen(screen_id) {
            sc.send(|i, _| i.key(down, keysym));
        }
    });
}

/// Types text, whatever the keyboard layout. Line breaks are Return.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_screen_text(screen_id: u64, typed: RrStr) {
    quiet(|| {
        let (Some(sc), Ok(t)) = (screen(screen_id), text(typed)) else { return };
        if let Some(r) = sc.remote() {
            return r.text(&t);
        }
        sc.send(|i, _| {
            for c in t.chars() {
                let sym = match c {
                    '\n' => Some(0xff0d),
                    '\t' => Some(0xff09),
                    c => crate::keys::char_keysym(c as u32),
                };
                if let Some(sym) = sym {
                    i.out.extend(rfb::key_event(true, sym));
                    i.out.extend(rfb::key_event(false, sym));
                }
            }
        });
    });
}

/// Lets go of every held key and button.
#[no_mangle]
pub extern "C" fn rr_screen_release_all(screen_id: u64) {
    quiet(|| {
        let Some(sc) = screen(screen_id) else { return };
        match sc.remote() {
            Some(r) => r.release_all(),
            None => sc.send(|i, _| i.release_all()),
        }
    });
}

/// Puts text on the other computer's clipboard, or pastes it into a terminal.
/// False if it can't take it.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_screen_send_clipboard(screen_id: u64, clip: RrStr) -> bool {
    quiet(|| {
        let (Some(sc), Ok(t)) = (screen(screen_id), text(clip)) else { return false };
        // Against the rules: say it is dealt with, or the app would type it.
        if policy::get().no_clipboard && !sc.terminal {
            return true;
        }
        if let Some(r) = sc.remote() {
            return r.paste(&t);
        }
        sc.clipboard && !sc.view_only && sc.shared().is_some_and(|sh| sh.send_clipboard(&t))
    })
}

/// What was copied on the other computer since the last call, as plain text.
#[no_mangle]
pub extern "C" fn rr_screen_take_clipboard(screen_id: u64) -> RrBytes {
    quiet(|| {
        let text = screen(screen_id).and_then(|sc| lock(&sc.state).clipboard.take());
        // A rule may have arrived since the connection was made.
        text.filter(|_| !policy::get().no_clipboard).unwrap_or_default().into_bytes()
    })
    .into()
}

/// Nobody is looking: saves bandwidth, and lets go of held keys.
#[no_mangle]
pub extern "C" fn rr_screen_set_visible(screen_id: u64, visible: bool) {
    quiet(|| {
        let Some(sc) = screen(screen_id) else { return };
        if let Some(r) = sc.remote() {
            return if visible { r.hurry() } else { r.release_all() };
        }
        if !visible {
            sc.send(|i, _| i.release_all());
        }
        if let Some(sh) = sc.shared() {
            sh.set_hidden(!visible);
        }
    });
}

/// Disconnects and forgets the connection. After this returns, its `wake` is
/// never called again.
#[no_mangle]
pub extern "C" fn rr_screen_close(screen_id: u64) {
    quiet(|| {
        let gone = lock(&SCREENS).as_mut().and_then(|m| m.remove(&screen_id));
        if let Some(sc) = gone {
            sc.close();
        }
    });
}

/// May VNC be used with this address without asking (this device, a private
/// network, or Tailscale)? A hint for the editor; a name gives true.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_host_is_private(host: RrStr) -> bool {
    quiet(|| text(host).ok().and_then(|h| h.trim().parse().ok()).is_none_or(connect::is_private))
}

#[cfg(test)]
#[path = "ffi_tests.rs"]
mod tests;
