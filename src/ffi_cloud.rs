//! Windows 365 for the iPad app: the rules of src/cloud.rs, through the C
//! interface. The app shows the page, and asks here what it may do.

use super::*;
use crate::cloud::{self, NewWindow};

pub const RR_USES_CAMERA: i32 = 0;
pub const RR_USES_LOCATION: i32 = 1;
pub const RR_USES_FILES: i32 = 2;

/// The desktop's texts say "tab"; the iPad has none.
fn say(why: &str) -> String {
    why.replace("this tab", "this session")
}

fn refused(why: &str) -> Fail {
    Fail(RR_ERROR, say(why))
}

/// Starts a Windows 365 session, given as for `rr_screen_open`. Gives back
/// `{"home": address, "private": bool, "store": UUID, "key": text,
/// "wiping": bool}`. `private`: nothing is kept. If not, the sign-in is kept in
/// WebKit's storage called `store`, and `key` is for `rr_cloud_wiped`. While
/// `wiping`, an earlier sign-in is still to be removed: nothing was started,
/// ask again later.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_open(json: RrStr) -> RrReply {
    reply(|| open(&text(json)?))
}

fn open(json: &str) -> Answer {
    let (_, id) = parse(json)?;
    let saved = vault::with(|v| v.store().sessions.iter().find(|s| s.id == id).cloned()).ok_or_else(locked)?;
    let private = saved.as_ref().is_none_or(|s| cloud::private(s, policy::get()));
    if private && saved.is_some() {
        forget(&id); // left over from a kept sign-in
    }
    let wiping = !private && cloud::is_wiping(&id);
    if !wiping {
        if !private {
            let dir = cloud::profile_dir(&id);
            std::fs::create_dir_all(&dir).map_err(anyhow::Error::from)?;
            dir.parent().map(crate::winsec::make_private);
        }
        audit::log("session.opened", &format!("session={} protocol={}", if good_id(&id) { &id } else { "other" }, Protocol::CloudPc.label()));
    }
    Ok(json!({ "home": cloud::HOME, "private": private, "store": cloud::store_id(&id), "key": cloud::file_id(&id), "wiping": wiping }))
}

/// Marks a kept sign-in as to be removed, also after a restart.
pub(super) fn forget(id: &str) {
    if cloud::has_profile(id) {
        cloud::wipe_later(id);
    }
}

/// May this page load? `main`: it takes the place of the whole page. An error's
/// text is meant to be shown.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_may_open(url: RrStr, main: bool, download: bool) -> RrReply {
    reply(|| cloud::may_open(&text(url)?, main, download).map(|()| Value::Null).map_err(refused))
}

/// May the server's answer be shown? `disposition` is its Content-Disposition.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_may_show(can_show: bool, disposition: RrStr) -> RrReply {
    reply(|| cloud::may_show(can_show, &text(disposition)?).map(|()| Value::Null).map_err(refused))
}

/// A page asks for a new window; `sized`: it also said how big. Gives back
/// true for a small window of its own, false for "in the same page instead".
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_window(url: RrStr, sized: bool) -> RrReply {
    reply(|| match cloud::new_window(&text(url)?, sized) {
        NewWindow::Block => Err(refused(cloud::WINDOW_NOT_ENCRYPTED)),
        w => Ok((w == NewWindow::Popup).into()),
    })
}

/// What to say when a page asks for one of `RR_USES_...`: always no.
#[no_mangle]
pub extern "C" fn rr_cloud_refusal(what: i32) -> RrBytes {
    let why = match what {
        RR_USES_CAMERA => cloud::NO_CAMERA,
        RR_USES_LOCATION => cloud::NO_LOCATION,
        RR_USES_FILES => cloud::NO_UPLOADS,
        _ => "",
    };
    quiet(|| say(why).into_bytes()).into()
}

/// The site an address belongs to, to show beside the lock.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_host(url: RrStr) -> RrBytes {
    quiet(|| text(url).map(|u| cloud::host_of(&u).as_bytes().to_vec()).unwrap_or_default()).into()
}

/// `{"kept": is there a kept sign-in, "wiping": is it being removed,
/// "may_keep": do company rules allow it}` for a session.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_state(id: RrStr) -> RrReply {
    reply(|| {
        let id = text(id)?;
        Ok(json!({ "kept": cloud::has_profile(&id), "wiping": cloud::is_wiping(&id), "may_keep": !policy::get().no_saved_passwords }))
    })
}

/// Marks a session's kept sign-in as to be removed: see `rr_cloud_to_wipe`.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_forget(id: RrStr) -> RrReply {
    reply(|| {
        forget(&text(id)?);
        Ok(Value::Null)
    })
}

/// The sign-ins the app still has to remove: `[{"key", "store"}]`. Also works
/// while the vault is locked.
#[no_mangle]
pub extern "C" fn rr_cloud_to_wipe() -> RrReply {
    reply(|| Ok(cloud::to_wipe().iter().map(|k| json!({ "key": k, "store": cloud::store_id(k) })).collect()))
}

/// WebKit has removed the storage of the sign-in called `key`.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_cloud_wiped(key: RrStr) -> RrReply {
    reply(|| {
        let key = text(key)?;
        let gone = std::fs::remove_dir_all(cloud::profile_dir(&key));
        if cloud::has_profile(&key) {
            gone.map_err(anyhow::Error::from)?;
        }
        cloud::wiped(&key);
        Ok(Value::Null)
    })
}
