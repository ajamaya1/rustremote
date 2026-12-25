//! Passkeys that unlock the vault. Not a yes/no check, which a changed program
//! could skip: the passkey computes a secret that the vault's key is encrypted
//! with. Windows: Windows Hello or a FIDO2 security key, through Windows' own
//! WebAuthn dialogs ("hmac-secret"). Mac: a key inside the Secure Enclave that
//! asks for Touch ID or the login password. iPad: the same key, which asks for
//! Face ID, Touch ID or the passcode.

use std::sync::atomic::AtomicIsize;

use anyhow::{bail, Result};
use zeroize::Zeroizing;

pub type Secret = Zeroizing<[u8; 32]>;

/// The main window, which the system's dialogs belong to.
pub static WINDOW: AtomicIsize = AtomicIsize::new(0);

pub const CANCELLED: &str = "The passkey dialog was cancelled.";

#[cfg(windows)]
pub const KIND: &str = "webauthn";
#[cfg(not(windows))]
pub const KIND: &str = "enclave";

/// Where a new passkey is kept.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Place {
    ThisComputer,
    /// An iPhone, iPad or Android phone (by scanning a QR code), or a security key.
    #[cfg_attr(not(windows), allow(dead_code))]
    PhoneOrKey,
}

pub struct Created {
    pub id: Vec<u8>,
    pub secret: Secret,
}

/// Makes a passkey and uses it once, so a passkey that can't unlock anything
/// is noticed now and not at the next start.
pub fn create(salt: &[u8; 32], place: Place) -> Result<Created> {
    let id = sys::create(place)?;
    match open(salt, &[&id]) {
        Ok((_, secret)) => Ok(Created { id, secret }),
        Err(e) => {
            forget(&id);
            Err(e)
        }
    }
}

/// Deletes a passkey the vault no longer uses, where the system lets us
/// (Windows Hello). Otherwise it stays behind, and opens nothing.
pub fn forget(id: &[u8]) {
    sys::forget(id);
}

/// Asks for one of these passkeys. Returns which one was used, and its secret.
pub fn open(salt: &[u8; 32], ids: &[&[u8]]) -> Result<(usize, Secret)> {
    if ids.is_empty() {
        bail!("This vault has no passkey for this kind of computer.");
    }
    let (n, secret) = sys::open(salt, ids)?;
    if secret.iter().all(|b| *b == 0) {
        bail!("The passkey gave no secret.");
    }
    Ok((n, secret))
}

/// Why passkeys can't be used here; `None` if they can.
pub fn unavailable() -> Option<&'static str> {
    sys::unavailable()
}

#[cfg(any(target_vendor = "apple", test))]
const HERE: &str = if cfg!(target_os = "ios") { "this device" } else { "this Mac" };

/// Tries each key in turn, for a system that takes one at a time (the Mac).
/// `open` answers 0: done, 1: cancelled, 2: made on another computer, else it
/// failed. A broken key must not hide a working one behind it.
#[cfg(any(target_vendor = "apple", test))]
fn first_usable(ids: &[&[u8]], mut open: impl FnMut(&[u8], &mut Secret) -> i32) -> Result<(usize, Secret)> {
    let mut failed = false;
    for (n, id) in ids.iter().enumerate() {
        let mut secret = Secret::new([0; 32]);
        match open(id, &mut secret) {
            0 => return Ok((n, secret)),
            1 => bail!(CANCELLED),
            2 => {}
            _ => failed = true,
        }
    }
    if failed {
        bail!("The Secure Enclave could not use the key.");
    }
    bail!("None of this vault's passkeys were made on {HERE}.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_key_does_not_hide_a_working_one() {
        let ids: [&[u8]; 3] = [b"a", b"b", b"c"];
        let run = |answers: [i32; 3]| {
            let mut asked = 0;
            let r = first_usable(&ids, |_, secret| {
                secret[0] = asked as u8 + 1;
                asked += 1;
                answers[asked - 1]
            });
            (r.map(|(n, _)| n).map_err(|e| e.to_string()), asked)
        };
        assert_eq!(run([3, 0, 0]), (Ok(1), 2));
        assert_eq!(run([2, 3, 0]), (Ok(2), 3));
        assert_eq!(run([1, 0, 0]), (Err(CANCELLED.to_string()), 1), "cancel stops");
        assert!(run([3, 2, 2]).0.unwrap_err().contains("could not use"));
        assert!(run([2, 2, 2]).0.unwrap_err().contains("this Mac"));
    }
}

#[cfg(windows)]
mod sys {
    use super::*;
    use std::sync::atomic::Ordering;
    use windows::core::{w, HRESULT, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{BOOL, HWND};
    use windows::Win32::Networking::WindowsWebServices::*;

    const SITE: PCWSTR = w!("rustremote.local");
    const TIMEOUT_MS: u32 = 300_000; // finding the phone and scanning takes a while

    pub fn unavailable() -> Option<&'static str> {
        // SAFETY: no arguments. Version 6 can ask for a key-making passkey.
        (unsafe { WebAuthNGetApiVersionNumber() } < 6).then_some("Passkeys need a newer version of Windows 11.")
    }

    fn explain(e: windows::core::Error) -> anyhow::Error {
        const NOT_SUPPORTED: HRESULT = HRESULT(0x80090029u32 as i32);
        const BUSY: HRESULT = HRESULT(0x800706FFu32 as i32);
        const CANCEL: [u32; 3] = [0x800704C7, 0x80090036, 0x80004004];
        if CANCEL.contains(&(e.code().0 as u32)) {
            anyhow::anyhow!(CANCELLED)
        } else if e.code() == BUSY {
            anyhow::anyhow!("Another passkey window is open, perhaps from your browser. Finish or close it first.")
        } else if e.code() == NOT_SUPPORTED {
            anyhow::anyhow!("That passkey can't protect a vault. Try Windows Hello or another security key.")
        } else {
            anyhow::anyhow!("Windows could not use the passkey: {} (0x{:08X})", e.message(), e.code().0)
        }
    }

    /// Normally a website's challenge goes here. We use the secret, not the
    /// signature, so it only has to be well formed.
    fn client_data(kind: &str) -> Vec<u8> {
        let challenge = format!("{}{}", crate::store::new_id(), crate::store::new_id());
        format!(r#"{{"type":"webauthn.{kind}","challenge":"{challenge}","origin":"https://rustremote.local"}}"#).into_bytes()
    }

    fn wrap(json: &mut [u8]) -> WEBAUTHN_CLIENT_DATA {
        WEBAUTHN_CLIENT_DATA { dwVersion: WEBAUTHN_CLIENT_DATA_CURRENT_VERSION, cbClientDataJSON: json.len() as u32, pbClientDataJSON: json.as_mut_ptr(), pwszHashAlgId: w!("SHA-256") }
    }

    fn window() -> HWND {
        // Windows refuses the request without a window.
        match WINDOW.load(Ordering::Relaxed) {
            // SAFETY: no arguments.
            0 => unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() },
            w => HWND(w as *mut _),
        }
    }

    /// An id is how to reach the passkey (Windows' transport flags, 4 bytes),
    /// so unlocking goes straight to the phone, followed by Windows' own id.
    fn split(id: &[u8]) -> Result<(u32, &[u8])> {
        match id.split_at_checked(4) {
            Some((t, id)) if !id.is_empty() => Ok((u32::from_le_bytes(t.try_into()?) & WEBAUTHN_CTAP_TRANSPORT_FLAGS_MASK, id)),
            _ => bail!("The vault's passkey entry is damaged."),
        }
    }

    pub fn create(place: Place) -> Result<Vec<u8>> {
        if let Some(why) = unavailable() {
            bail!(why);
        }
        // A new passkey replaces one for the same "user", so each gets its own.
        let mut user_id = crate::store::new_id().into_bytes();
        let mut json = client_data("create");
        let mut yes = BOOL::from(true);
        let mut ext = WEBAUTHN_EXTENSION {
            pwszExtensionIdentifier: WEBAUTHN_EXTENSIONS_IDENTIFIER_HMAC_SECRET,
            cbExtension: std::mem::size_of::<BOOL>() as u32,
            pvExtension: (&mut yes as *mut BOOL).cast(),
        };
        let mut algs = [-7i32, -257].map(|a| WEBAUTHN_COSE_CREDENTIAL_PARAMETER {
            dwVersion: WEBAUTHN_COSE_CREDENTIAL_PARAMETER_CURRENT_VERSION,
            pwszCredentialType: w!("public-key"),
            lAlg: a,
        });
        let params = WEBAUTHN_COSE_CREDENTIAL_PARAMETERS { cCredentialParameters: algs.len() as u32, pCredentialParameters: algs.as_mut_ptr() };
        let (app, vault) = (HSTRING::from(rustremote::NAME), HSTRING::from(format!("{} vault", rustremote::NAME)));
        let site = WEBAUTHN_RP_ENTITY_INFORMATION { dwVersion: 1, pwszId: SITE, pwszName: PCWSTR(app.as_ptr()), pwszIcon: PCWSTR::null() };
        let user = WEBAUTHN_USER_ENTITY_INFORMATION {
            dwVersion: 1,
            cbId: user_id.len() as u32,
            pbId: user_id.as_mut_ptr(),
            pwszName: PCWSTR(vault.as_ptr()),
            pwszIcon: PCWSTR::null(),
            pwszDisplayName: PCWSTR(vault.as_ptr()),
        };
        // SAFETY: plain data; every pointer refers to a local that outlives
        // the call, and the result is copied before it is freed.
        unsafe {
            let mut o: WEBAUTHN_AUTHENTICATOR_MAKE_CREDENTIAL_OPTIONS = std::mem::zeroed();
            o.dwVersion = 6;
            o.dwTimeoutMilliseconds = TIMEOUT_MS;
            o.Extensions = WEBAUTHN_EXTENSIONS { cExtensions: 1, pExtensions: &mut ext };
            o.dwUserVerificationRequirement = WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED;
            o.dwAttestationConveyancePreference = WEBAUTHN_ATTESTATION_CONVEYANCE_PREFERENCE_NONE;
            o.dwAuthenticatorAttachment = match place {
                Place::ThisComputer => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_PLATFORM,
                Place::PhoneOrKey => WEBAUTHN_AUTHENTICATOR_ATTACHMENT_CROSS_PLATFORM,
            };
            // Phones only keep passkeys that are stored on them.
            o.bPreferResidentKey = yes;
            o.bEnablePrf = yes;
            #[cfg(test)]
            {
                o.pCancellationId = (&raw const tests::CANCEL_ID).cast_mut();
            }
            let r = WebAuthNAuthenticatorMakeCredential(window(), &site, &user, &params, &wrap(&mut json), Some(&o)).map_err(explain)?;
            let transport = if (*r).dwVersion >= 3 { (*r).dwUsedTransport } else { 0 };
            let id = [&transport.to_le_bytes(), std::slice::from_raw_parts((*r).pbCredentialId, (*r).cbCredentialId as usize)].concat();
            WebAuthNFreeCredentialAttestation(Some(r));
            Ok(id)
        }
    }

    pub fn forget(id: &[u8]) {
        if let Ok((_, id)) = split(id) {
            // SAFETY: the slice is only read.
            let _ = unsafe { WebAuthNDeletePlatformCredential(id) };
        }
    }

    pub fn open(salt: &[u8; 32], ids: &[&[u8]]) -> Result<(usize, Secret)> {
        if let Some(why) = unavailable() {
            bail!(why);
        }
        let mut json = client_data("get");
        let mut salt = *salt;
        let ids = ids.iter().map(|i| split(i)).collect::<Result<Vec<_>>>()?;
        let mut ids_mut: Vec<(u32, Vec<u8>)> = ids.iter().map(|(t, i)| (*t, i.to_vec())).collect();
        let mut creds: Vec<WEBAUTHN_CREDENTIAL_EX> = ids_mut
            .iter_mut()
            .map(|(t, i)| WEBAUTHN_CREDENTIAL_EX { dwVersion: WEBAUTHN_CREDENTIAL_EX_CURRENT_VERSION, cbId: i.len() as u32, pbId: i.as_mut_ptr(), pwszCredentialType: w!("public-key"), dwTransports: *t })
            .collect();
        let mut ptrs: Vec<*mut WEBAUTHN_CREDENTIAL_EX> = creds.iter_mut().map(|c| c as *mut _).collect();
        let mut allow = WEBAUTHN_CREDENTIAL_LIST { cCredentials: ptrs.len() as u32, ppCredentials: ptrs.as_mut_ptr() };
        // SAFETY: as above.
        unsafe {
            let mut first: WEBAUTHN_HMAC_SECRET_SALT = std::mem::zeroed();
            first.cbFirst = salt.len() as u32;
            first.pbFirst = salt.as_mut_ptr();
            let mut salts: WEBAUTHN_HMAC_SECRET_SALT_VALUES = std::mem::zeroed();
            salts.pGlobalHmacSalt = &mut first;
            let mut o: WEBAUTHN_AUTHENTICATOR_GET_ASSERTION_OPTIONS = std::mem::zeroed();
            o.dwVersion = 6;
            o.dwTimeoutMilliseconds = TIMEOUT_MS;
            o.dwUserVerificationRequirement = WEBAUTHN_USER_VERIFICATION_REQUIREMENT_REQUIRED;
            o.dwFlags = WEBAUTHN_AUTHENTICATOR_HMAC_SECRET_VALUES_FLAG;
            o.pAllowCredentialList = &mut allow;
            o.pHmacSecretSaltValues = &mut salts;
            #[cfg(test)]
            {
                o.pCancellationId = (&raw const tests::CANCEL_ID).cast_mut();
            }
            let r = WebAuthNAuthenticatorGetAssertion(window(), SITE, &wrap(&mut json), Some(&o)).map_err(explain)?;
            let used = std::slice::from_raw_parts((*r).Credential.pbId, (*r).Credential.cbId as usize).to_vec();
            let mut secret = Secret::new([0; 32]);
            let h = (*r).pHmacSecret;
            let ok = (*r).dwVersion >= 3 && !h.is_null() && (*h).cbFirst == 32;
            if ok {
                std::ptr::copy_nonoverlapping((*h).pbFirst, secret.as_mut_ptr(), 32);
                std::ptr::write_bytes((*h).pbFirst, 0, 32);
            }
            WebAuthNFreeAssertion(r);
            if !ok {
                bail!("That passkey can't protect a vault: it doesn't offer encryption keys. Update Windows, or use a security key that supports it.");
            }
            match ids.iter().position(|(_, i)| *i == &used[..]) {
                Some(n) => Ok((n, secret)),
                None => bail!("Windows used a passkey that doesn't belong to this vault."),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::core::GUID;

        pub static CANCEL_ID: GUID = GUID::from_u128(0x7b1c_52b0_6f0e_4c3e_9a53_0d5c_3a1f_77e1);

        /// Shows Windows' dialogs for a moment and closes them again: proof
        /// that Windows accepts what we ask for. Nothing is created.
        #[test]
        #[ignore = "opens dialogs"]
        fn windows_accepts_our_requests() {
            let timed = |f: &dyn Fn() -> Result<()>| {
                let (done, finished) = std::sync::mpsc::channel::<()>();
                let closer = std::thread::spawn(move || {
                    // Again and again: a dialog that is still opening ignores it.
                    while finished.recv_timeout(std::time::Duration::from_millis(2500)).is_err() {
                        let _ = unsafe { WebAuthNCancelCurrentOperation(&CANCEL_ID) };
                    }
                });
                let e = f().unwrap_err().to_string();
                done.send(()).unwrap();
                closer.join().unwrap();
                assert_eq!(e, CANCELLED);
            };
            timed(&|| super::create(Place::ThisComputer).map(drop));
            timed(&|| super::create(Place::PhoneOrKey).map(drop));
            for transport in [0, WEBAUTHN_CTAP_TRANSPORT_HYBRID] {
                let id = [&transport.to_le_bytes()[..], &[7; 32]].concat();
                timed(&|| super::open(&[1; 32], &[&id]).map(drop));
            }
        }
    }
}

#[cfg(target_vendor = "apple")]
mod sys {
    use super::*;

    extern "C" {
        fn rr_enclave_available() -> i32;
        fn rr_enclave_create(ask: i32, out: *mut u8, cap: usize) -> isize;
        fn rr_enclave_open(id: *const u8, len: usize, salt: *const u8, secret: *mut u8) -> i32;
    }

    pub fn unavailable() -> Option<&'static str> {
        // SAFETY: no arguments.
        (unsafe { rr_enclave_available() } == 0).then_some(if cfg!(target_os = "ios") { "This device has no Secure Enclave." } else { "This Mac has no Secure Enclave." })
    }

    pub(super) fn make(ask: bool) -> Result<Vec<u8>> {
        let mut id = vec![0u8; 4096];
        // SAFETY: the callee writes at most `cap` bytes and returns how many.
        let n = unsafe { rr_enclave_create(ask as i32, id.as_mut_ptr(), id.len()) };
        if n <= 0 {
            bail!(if cfg!(target_os = "ios") { "This device could not make a key. Set a passcode in Settings first." } else { "The Secure Enclave could not make a key." });
        }
        id.truncate(n as usize);
        Ok(id)
    }

    pub fn create(_: Place) -> Result<Vec<u8>> {
        make(true)
    }

    /// The key only exists in the id, so there is nothing to delete.
    pub fn forget(_id: &[u8]) {}

    pub fn open(salt: &[u8; 32], ids: &[&[u8]]) -> Result<(usize, Secret)> {
        // SAFETY: lengths match; the callee writes 32 bytes.
        super::first_usable(ids, |id, secret| unsafe { rr_enclave_open(id.as_ptr(), id.len(), salt.as_ptr(), secret.as_mut_ptr()) })
    }

    /// Without the Touch ID / password question, so it runs unattended.
    #[test]
    fn enclave_keys_give_a_stable_secret() {
        if unavailable().is_some() {
            return;
        }
        // The keys only exist while the Mac is unlocked, so a locked one (a
        // build over SSH) refuses. Asks the system itself, as an SSH login
        // can't see the screen's session.
        if make(false).is_err() {
            let io = std::process::Command::new("/usr/sbin/ioreg").args(["-n", "Root", "-d1", "-a"]).output().unwrap();
            let io: String = String::from_utf8_lossy(&io.stdout).split_whitespace().collect();
            assert!(io.contains("<key>CGSSessionScreenIsLocked</key><true/>"), "the Secure Enclave made no key on an unlocked Mac");
            eprintln!("NOT TESTED: the Secure Enclave needs an unlocked screen");
            return;
        }
        let (a, b) = (make(false).unwrap(), make(false).unwrap());
        let s = |salt: u8, ids: &[&[u8]]| super::open(&[salt; 32], ids).unwrap();
        assert_eq!(s(1, &[&a]).1, s(1, &[&a]).1);
        assert_ne!(s(1, &[&a]).1, s(2, &[&a]).1);
        assert_ne!(s(1, &[&a]).1, s(1, &[&b]).1);
        let mut foreign = a.clone();
        foreign[40] ^= 1;
        assert_eq!(s(1, &[&foreign, &b]).0, 1, "a key from another Mac is skipped");
        assert!(super::open(&[1; 32], &[&foreign]).is_err());
        assert!(super::open(&[1; 32], &[&a[..10]]).is_err());
    }
}

#[cfg(not(any(windows, target_vendor = "apple")))]
mod sys {
    use super::*;
    pub fn unavailable() -> Option<&'static str> {
        Some("Passkeys aren't available on this system.")
    }
    pub fn create(_: Place) -> Result<Vec<u8>> {
        bail!("Passkeys aren't available on this system.")
    }
    pub fn forget(_: &[u8]) {}
    pub fn open(_: &[u8; 32], _: &[&[u8]]) -> Result<(usize, Secret)> {
        bail!("Passkeys aren't available on this system.")
    }
}
