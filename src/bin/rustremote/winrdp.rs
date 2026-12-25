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

/// A session's id as a file or folder name. Ids come from the vault, which can
/// be filled by importing a file: one that isn't a plain word (it could name a
/// folder elsewhere, which would then be written to or deleted) is hashed.
pub fn file_id(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let plain = !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if plain {
        return id.into();
    }
    Sha256::digest(id.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// Writes a .rdp file (no password in it) for this session and returns its path.
pub fn write_rdp_file(s: &Session, c: &ResolvedCreds) -> Result<PathBuf> {
    let text = rdp_text(s, c)?;
    let dir = std::env::temp_dir().join("RustRemote");
    std::fs::create_dir_all(&dir)?;
    crate::winsec::make_private(&dir);
    let path = dir.join(format!("{}.rdp", file_id(&s.id)));
    crate::winsec::write_private(&path, text.as_bytes())?;
    Ok(path)
}

/// The .rdp file's contents. Each setting is a line, so a value with a line
/// break in it would add settings of its own (drive sharing, another program).
fn rdp_text(s: &Session, c: &ResolvedCreds) -> Result<String> {
    let r = &s.rdp;
    let mut l: Vec<String> = Vec::new();
    let mut set = |k: &str, v: String| l.push(format!("{k}:{v}"));

    let addr = if s.port == 3389 {
        s.host.clone()
    } else if s.host.contains(':') && !s.host.starts_with('[') {
        format!("[{}]:{}", s.host, s.port) // IPv6
    } else {
        format!("{}:{}", s.host, s.port)
    };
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

    if l.iter().any(|line| line.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))) {
        bail!("the host, login or gateway contains a line break or control character");
    }
    Ok(l.join("\r\n") + "\r\n")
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
                "Windows already has a saved login for that PC (\"{name}\"), and it was left alone. Open the session \
                 in a tab instead, or remove that entry in Windows Credential Manager."
            );
        }
    }

    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    // Ours, so that one left behind by a crash can be recognised and removed.
    let mut mark = wide("RustRemote");
    if existing.is_none() {
        cred.Comment = mark.as_mut_ptr();
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{Rng, SeedableRng};

    fn creds(user: &str, domain: &str) -> ResolvedCreds {
        ResolvedCreds { username: user.into(), domain: domain.into(), password: "test-only-secret".into() }
    }

    fn session(host: &str, gateway: &str) -> Session {
        let mut s = Session { host: host.into(), port: 3389, ..Session::default() };
        s.rdp.gateway = gateway.into();
        s
    }

    #[test]
    fn no_value_can_add_a_setting() {
        let evil = "x\r\ndrivestoredirect:s:*";
        for (s, c) in [
            (session(evil, ""), creds("u", "")),
            (session("h", evil), creds("u", "")),
            (session("h", ""), creds(evil, "")),
            (session("h", ""), creds("u", evil)),
            (session("h\n", ""), creds("u", "")),
        ] {
            assert!(rdp_text(&s, &c).is_err());
        }
        let text = rdp_text(&session("h", ""), &creds("u", "D")).unwrap();
        assert!(text.contains("username:s:D\\u\r\n") && !text.contains("test-only-secret"));
    }

    #[test]
    fn random_values_never_add_a_line() {
        const SOME: [char; 12] = ['a', ':', 's', ' ', '\r', '\n', '\0', '\u{85}', '\u{2028}', '/', '-', '\\'];
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        let lines = rdp_text(&session("h", "g"), &creds("u", "d")).unwrap().lines().count();
        for _ in 0..3000 {
            let mut word = || (0..rng.gen_range(1..8)).map(|_| SOME[rng.gen_range(0..SOME.len())]).collect::<String>();
            let (h, g, u, d) = (word(), format!("g{}g", word()), format!("u{}", word()), word());
            if let Ok(t) = rdp_text(&session(&h, &g), &creds(&u, &d)) {
                assert_eq!(t.matches('\r').count(), lines, "{t:?}");
                assert_eq!(t.matches('\n').count(), lines, "{t:?}");
            }
        }
    }

    #[test]
    fn ipv6_with_a_port_and_strict_certificates() {
        let mut s = session("fd7a::5", "");
        s.port = 3390;
        s.rdp.strict_cert = true;
        s.rdp.ignore_cert = true;
        let t = rdp_text(&s, &creds("", "")).unwrap();
        assert!(t.contains("full address:s:[fd7a::5]:3390\r\n") && t.contains("authentication level:i:1\r\n"));
    }

    #[test]
    fn ids_stay_inside_their_folder() {
        assert_eq!(file_id("0123456789abcdef"), "0123456789abcdef");
        for bad in ["", ".", "..", "..\\..\\x", "../x", "C:\\Windows", "/etc", "a:b", "a.b"] {
            let id = file_id(bad);
            assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()), "{bad} -> {id}");
        }
    }
}
