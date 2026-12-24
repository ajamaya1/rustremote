//! RDP through Windows' built-in Remote Desktop client (mstsc.exe).
//!
//! The password is handed over by writing a "TERMSRV/<host>" entry into the
//! Windows credential store (the same thing `cmdkey` does, but without the
//! password ever appearing on a command line). Domain-password credentials
//! can't be read back by ordinary programs. The entry is removed again when
//! the connection ends.

use std::path::PathBuf;

use anyhow::{bail, Result};

use crate::launch::ResolvedCreds;
use crate::store::{RdpNetwork, Session};

pub fn mstsc_path() -> Option<PathBuf> {
    let p = crate::winsec::system32().join("mstsc.exe");
    p.is_file().then_some(p)
}

/// Writes a .rdp file (no password in it) for this session and returns its path.
pub fn write_rdp_file(s: &Session, c: &ResolvedCreds) -> Result<PathBuf> {
    let r = &s.rdp;
    let mut l: Vec<String> = Vec::new();
    let mut set = |k: &str, v: String| l.push(format!("{k}:{v}"));

    let addr = if s.port == 3389 { s.host.clone() } else { format!("{}:{}", s.host, s.port) };
    set("full address:s", addr);
    if !c.username.is_empty() {
        let user = if c.domain.is_empty() { c.username.clone() } else { format!("{}\\{}", c.domain, c.username) };
        set("username:s", user);
    }
    set("prompt for credentials:i", "0".into());
    set("screen mode id:i", if r.fullscreen { "2" } else { "1" }.into());
    if !r.fullscreen && r.width > 0 && r.height > 0 {
        set("desktopwidth:i", r.width.to_string());
        set("desktopheight:i", r.height.to_string());
    }
    set("dynamic resolution:i", (r.dynamic_resolution as u8).to_string());
    set("smart sizing:i", "1".into());
    set("use multimon:i", (r.multimon as u8).to_string());
    set("redirectclipboard:i", (r.clipboard as u8).to_string());
    set("audiomode:i", if r.sound { "0" } else { "2" }.into());
    set("administrative session:i", (r.admin as u8).to_string());
    set("authentication level:i", r.auth_level().to_string());
    // mstsc shares these devices unless told not to.
    for k in ["redirectprinters:i", "redirectcomports:i", "redirectsmartcards:i", "redirectposdevices:i", "audiocapturemode:i"] {
        set(k, "0".into());
    }
    for k in ["drivestoredirect:s", "devicestoredirect:s", "usbdevicestoredirect:s", "camerastoredirect:s"] {
        set(k, String::new());
    }
    set("autoreconnection enabled:i", (r.auto_reconnect as u8).to_string());
    set("autoreconnect max retries:i", "30".into());
    set("compression:i", "1".into());
    set("bitmapcachepersistenable:i", "1".into());

    // Network profile. "Auto" lets Windows measure the link and adapt (and
    // use the UDP transport when the server allows it) - best on cellular.
    let slow = matches!(r.network, RdpNetwork::Cellular | RdpNetwork::VerySlow);
    let (conn_type, autodetect) = match r.network {
        RdpNetwork::Auto => ("7", "1"),
        RdpNetwork::Lan => ("6", "0"),
        RdpNetwork::Broadband => ("4", "0"),
        RdpNetwork::Cellular => ("2", "0"),
        RdpNetwork::VerySlow => ("1", "0"),
    };
    set("connection type:i", conn_type.into());
    set("networkautodetect:i", autodetect.into());
    set("bandwidthautodetect:i", "1".into());
    if slow {
        for k in ["disable wallpaper:i", "disable full window drag:i", "disable menu anims:i", "disable themes:i"] {
            set(k, "1".into());
        }
        set("allow font smoothing:i", "0".into());
        set("allow desktop composition:i", "0".into());
    }
    if r.network == RdpNetwork::VerySlow {
        set("session bpp:i", "16".into());
    }
    if !r.gateway.trim().is_empty() {
        set("gatewayhostname:s", r.gateway.trim().to_string());
        set("gatewayusagemethod:i", "1".into());
        set("gatewayprofileusagemethod:i", "1".into());
        set("promptcredentialonce:i", "1".into());
    }

    let dir = std::env::temp_dir().join("RustRemote");
    std::fs::create_dir_all(&dir)?;
    crate::winsec::make_private(&dir);
    let path = dir.join(format!("{}.rdp", s.id));
    crate::winsec::write_private(&path, (l.join("\r\n") + "\r\n").as_bytes())?;
    Ok(path)
}

pub fn credential_target(host: &str) -> String {
    format!("TERMSRV/{host}")
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Stores the login for mstsc. Returns true if an entry already existed (we
/// then leave it in place afterwards rather than deleting the user's own).
#[cfg(windows)]
pub fn store_credential(target: &str, user: &str, password: &str) -> Result<bool> {
    use windows_sys::Win32::Security::Credentials::{
        CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_SESSION, CRED_TYPE_DOMAIN_PASSWORD,
    };
    let target_w = wide(target);
    let mut user_w = wide(user);
    let mut target_mut = target_w.clone();
    let blob: zeroize::Zeroizing<Vec<u8>> = zeroize::Zeroizing::new(password.encode_utf16().flat_map(u16::to_le_bytes).collect());

    // (user name, persistence) of an entry the user already has.
    let existing = unsafe {
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        if CredReadW(target_w.as_ptr(), CRED_TYPE_DOMAIN_PASSWORD, 0, &mut p) != 0 && !p.is_null() {
            let u = (*p).UserName;
            let n = if u.is_null() { 0 } else { (0..).take_while(|&i| *u.add(i) != 0).count() };
            let name = if n == 0 { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(u, n)) };
            let persist = (*p).Persist;
            CredFree(p as _);
            Some((name, persist))
        } else {
            None
        }
    };
    if let Some((name, _)) = &existing {
        if !name.eq_ignore_ascii_case(user) {
            bail!(
                "Windows already has a saved login for this PC (\"{name}\"), and it was left alone. Open the session \
                 in a tab instead, or remove that entry in Windows Credential Manager."
            );
        }
    }

    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    cred.Type = CRED_TYPE_DOMAIN_PASSWORD;
    cred.TargetName = target_mut.as_mut_ptr();
    cred.UserName = user_w.as_mut_ptr();
    cred.CredentialBlobSize = blob.len() as u32;
    cred.CredentialBlob = blob.as_ptr() as *mut u8;
    // Gone at the latest when you sign out of Windows.
    // (An entry the user had already keeps its own lifetime.)
    cred.Persist = existing.as_ref().map_or(CRED_PERSIST_SESSION, |(_, p)| *p);
    if unsafe { CredWriteW(&cred, 0) } == 0 {
        bail!("could not hand the password to Remote Desktop: {}", std::io::Error::last_os_error());
    }
    Ok(existing.is_some())
}

#[cfg(windows)]
pub fn delete_credential(target: &str) {
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_DOMAIN_PASSWORD};
    let t = wide(target);
    unsafe {
        CredDeleteW(t.as_ptr(), CRED_TYPE_DOMAIN_PASSWORD, 0);
    }
}

#[cfg(not(windows))]
pub fn store_credential(_: &str, _: &str, _: &str) -> Result<bool> {
    bail!("the built-in Remote Desktop client is only available on Windows")
}
#[cfg(not(windows))]
pub fn delete_credential(_: &str) {}
