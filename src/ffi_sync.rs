//! "Your devices" for the iPad app. It joins and calls the computers; they
//! can't call it, as apps on an iPad only run while they are on the screen.
//!
//! Everything here ends when the vault is locked: `rr_sync_start` again after
//! unlocking.

use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use super::*;
use crate::sync::service::{tailscale, Attention, Host, Look, Service};
use crate::sync::{words, Id};
use crate::sync_vault;

struct Pad;

impl Host for Pad {
    fn vault(&self, f: Look) -> Option<anyhow::Result<()>> {
        vault::with(|v| v.sync(f))
    }
    fn write(&self, path: &Path, data: &[u8]) -> anyhow::Result<()> {
        crate::winsec::write_private(path, data)
    }
    // The key it calls with is only in the vault.
    fn protect(&self, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn unprotect(&self, _: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        None
    }
    fn wants_network(&self) -> bool {
        true
    }
    fn allowed(&self, ip: IpAddr) -> bool {
        tailscale(ip) || cfg!(test) && ip.is_loopback()
    }
    #[cfg(test)]
    fn port(&self) -> u16 {
        tests::PORT.load(Ordering::Relaxed)
    }
    fn changed(&self) {} // the app asks for the state while it shows it
    fn log(&self, event: &str, detail: &str) {
        audit::log(event, detail);
    }
}

struct Running {
    service: Service,
    /// Vault and shelf were compared at least once.
    ready: AtomicBool,
    /// The app's callback. Gone once this is stopped.
    wake: Mutex<Option<(RrWake, usize)>>,
}

static SYNC: Mutex<Option<Arc<Running>>> = Mutex::new(None);

impl Running {
    /// Until it is stopped: moves changes between the vault and the shelf.
    fn tend(&self) {
        let mut seen = None;
        while lock(&self.wake).is_some() {
            let writes = vault::WRITES.load(Ordering::Relaxed);
            if self.service.needs_update() || seen != Some(writes) {
                let news = self.service.update().and_then(Result::ok).is_some_and(|o| o.contents);
                seen = Some(vault::WRITES.load(Ordering::Relaxed));
                self.ready.store(true, Ordering::Relaxed);
                if let Some((wake, context)) = lock(&self.wake).filter(|_| news) {
                    wake(context as *mut c_void, RR_WAKE_STATE);
                }
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

pub(super) fn stop() {
    if let Some(r) = lock(&SYNC).take() {
        *lock(&r.wake) = None;
    }
}

fn running() -> Result<Arc<Running>, Fail> {
    vault::with(|_| ()).ok_or_else(locked)?;
    lock(&SYNC).clone().ok_or_else(|| Fail(RR_ERROR, "Turn this on first.".into()))
}

fn hex(id: &Id) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// # Safety
/// The text is readable during the call.
unsafe fn id_in(s: RrStr) -> Result<Id, Fail> {
    let t = text(s)?;
    let b: Option<Vec<u8>> = (0..t.len()).step_by(2).map(|n| u8::from_str_radix(t.get(n..n + 2)?, 16).ok()).collect();
    b.and_then(|b| b.try_into().ok()).ok_or_else(|| Fail(RR_ERROR, "That entry isn't there any more.".into()))
}

/// Call after each unlock, also if sync is off. `wake` says that sessions or
/// logins came in: read `rr_sessions` again. It is called until `rr_sync_stop`
/// or `rr_vault_lock` returns, from any thread, and must not call back.
#[no_mangle]
pub extern "C" fn rr_sync_start(wake: RrWake, context: *mut c_void) -> RrReply {
    reply(|| {
        vault::with(|_| ()).ok_or_else(locked)?;
        stop();
        if !sync_vault::allowed() {
            return Ok(Value::Null);
        }
        let r = Arc::new(Running { service: Service::open(&store::data_dir(), Arc::new(Pad)), ready: AtomicBool::new(false), wake: Mutex::new(Some((wake, context as usize))) });
        *lock(&SYNC) = Some(r.clone());
        std::thread::spawn(move || r.tend());
        Ok(Value::Null)
    })
}

#[no_mangle]
pub extern "C" fn rr_sync_stop() {
    quiet(stop);
}

/// `{"allowed", "ready", "on", "busy", "removed", "warning", "can_dismiss",
/// "devices": [{"id", "name", "this", "contact"}]}`. `warning` and `contact`
/// are text to show, or null.
#[no_mangle]
pub extern "C" fn rr_sync_state() -> RrReply {
    reply(|| {
        vault::with(|_| ()).ok_or_else(locked)?;
        let r = lock(&SYNC).clone();
        let st = r.as_ref().map(|r| r.service.status()).unwrap_or_default();
        let devices: Vec<Value> = st.devices.iter().map(|d| json!({ "id": hex(&d.id), "name": d.name, "this": d.this, "contact": words::contact(d, words::now()) })).collect();
        Ok(json!({
            "allowed": sync_vault::allowed(),
            "ready": r.is_some_and(|r| r.ready.load(Ordering::Relaxed)),
            "on": st.on,
            "busy": st.busy,
            "removed": matches!(st.attention, Some(Attention::RemovedBy(_))),
            "warning": st.attention.as_ref().map(words::words),
            "can_dismiss": matches!(st.attention, Some(Attention::Deleted(_) | Attention::Problem(_))),
            "devices": devices,
        }))
    })
}

/// Joins the devices of the computer at `address` (its Tailscale address),
/// which shows `code`. `name` is what the others will call this iPad. Slow.
///
/// # Safety
/// The texts are readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_sync_join(address: RrStr, code: RrStr, name: RrStr) -> RrReply {
    reply(|| {
        let (at, code, name) = (text(address)?, text(code)?, text(name)?);
        let at = at.trim().parse().map_err(|_| Fail(RR_ERROR, "Type the computer's Tailscale address, like 100.64.0.5.".into()))?;
        running()?.service.join(at, &code, &name)?;
        Ok(Value::Null)
    })
}

/// Turns it on again after `rr_sync_off`.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_sync_on(name: RrStr) -> RrReply {
    reply(|| {
        let name = text(name)?;
        running()?.service.turn_on(&name)?;
        Ok(Value::Null)
    })
}

fn with_service<T>(f: impl FnOnce(&Service) -> anyhow::Result<T>) -> RrReply {
    reply(|| {
        f(&running()?.service)?;
        Ok(Value::Null)
    })
}

/// Nothing is sent or received any more. The devices stay known.
#[no_mangle]
pub extern "C" fn rr_sync_off() -> RrReply {
    with_service(Service::turn_off)
}

/// Forgets the other devices. The sessions stay.
#[no_mangle]
pub extern "C" fn rr_sync_start_over() -> RrReply {
    with_service(Service::start_over)
}

#[no_mangle]
pub extern "C" fn rr_sync_now() {
    quiet(|| running().is_ok_and(|r| {
        r.service.sync_now();
        true
    }));
}

/// The warning was read.
#[no_mangle]
pub extern "C" fn rr_sync_dismiss() {
    quiet(|| running().is_ok_and(|r| {
        r.service.dismiss();
        true
    }));
}

/// Removes another device, by its `id` from `rr_sync_state`.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_sync_remove(id: RrStr) -> RrReply {
    match id_in(id) {
        Ok(id) => with_service(|s| s.remove(id)),
        Err(e) => reply(|| Err(e)),
    }
}

/// What was deleted in the last 30 days: `[{"version", "name", "about"}]`.
#[no_mangle]
pub extern "C" fn rr_sync_deleted() -> RrReply {
    reply(|| {
        let now = words::now();
        let list = running()?.service.deleted()?;
        Ok(list.iter().map(|o| {
            let about = format!("{}deleted {} on {}, {} left", words::lead(&o.detail), words::ago(o.when, now), o.by, words::days(o.days_left));
            json!({ "version": hex(&o.version), "name": o.name, "about": about })
        }).collect())
    })
}

/// Brings one of them back, with its password.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_sync_bring_back(version: RrStr) -> RrReply {
    match id_in(version) {
        Ok(v) => with_service(|s| s.bring_back(v)),
        Err(e) => reply(|| Err(e)),
    }
}

/// The computers on Tailscale as one of the user's computers saw them, or
/// null: `{"from", "seen", "computers"}`, these as in `rr_tailnet_state`.
#[no_mangle]
pub extern "C" fn rr_sync_network() -> RrReply {
    reply(|| {
        let Some(n) = running()?.service.network() else { return Ok(Value::Null) };
        let computers: Vec<Value> = n.computers.iter().map(|c| {
            json!({ "name": c.name, "host": c.ip, "known_as": c.known_as, "protocol": Protocol::from(c.kind), "online": c.online, "mine": c.mine })
        }).collect();
        Ok(json!({ "from": n.from, "seen": words::ago(n.seen, words::now()), "computers": computers }))
    })
}

#[cfg(test)]
#[path = "ffi_sync_tests.rs"]
mod tests;
