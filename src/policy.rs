//! Settings an administrator can enforce: Group Policy or Intune on Windows, a
//! configuration profile on a Mac. Users can't change them: Windows lets only
//! administrators write to the policy keys, and a Mac says which values a
//! profile forces. See deploy/RustRemote.admx for the descriptions.

use std::sync::OnceLock;

#[cfg(target_os = "macos")]
#[path = "policy_mac.rs"]
mod mac;
#[cfg(target_os = "macos")]
use mac::read;

#[derive(Default, Debug, PartialEq, Clone)]
pub struct Policies {
    /// Longest allowed time before the vault locks itself, in minutes.
    pub max_auto_lock: Option<u32>,
    pub no_windows_unlock: bool,
    pub lock_with_windows: bool,
    pub valid_rdp_certificate: bool,
    pub no_clipboard: bool,
    pub no_public_vnc: bool,
    pub no_saved_passwords: bool,
    /// No password managers, and no typing of saved logins into sessions.
    pub no_password_managers: bool,
    pub no_legacy_ssh: bool,
    pub no_export: bool,
    pub no_update_check: bool,
}

/// What the app says about a setting that a rule fixes.
pub const MANAGED: &str = "Your organization's policy doesn't allow this.";

impl Policies {
    pub fn from(get: impl Fn(&str) -> Option<u32>) -> Self {
        let on = |name| get(name).is_some_and(|v| v != 0);
        Self {
            max_auto_lock: get("MaxAutoLockMinutes").filter(|m| *m > 0),
            no_windows_unlock: on("DisableWindowsUnlock"),
            lock_with_windows: on("RequireLockWithWindows"),
            valid_rdp_certificate: on("RequireValidRdpCertificate"),
            no_clipboard: on("DisableClipboard"),
            no_public_vnc: on("BlockPublicVnc"),
            no_saved_passwords: on("DisablePasswordSaving"),
            no_password_managers: on("DisablePasswordManagers"),
            no_legacy_ssh: on("BlockLegacySsh"),
            no_export: on("DisableExport"),
            no_update_check: on("DisableUpdateCheck"),
        }
    }

    pub fn any(&self) -> bool {
        *self != Self::default()
    }

    /// The auto-lock time that applies when the user chose `minutes` (0 = never).
    pub fn auto_lock(&self, minutes: u32) -> u32 {
        match self.max_auto_lock {
            Some(max) if minutes == 0 || minutes > max => max,
            _ => minutes,
        }
    }
}

/// The policies in force, read once when the program starts.
pub fn get() -> &'static Policies {
    static P: OnceLock<Policies> = OnceLock::new();
    P.get_or_init(|| Policies::from(read))
}

/// A number from the computer's policy, else from the user's policy.
#[cfg(windows)]
fn read(name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (key, name) = (wide("Software\\Policies\\RustRemote"), wide(name));
    [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER].into_iter().find_map(|root| {
        let (mut v, mut len) = (0u32, 4u32);
        // SAFETY: both strings end in 0 and `len` is the size of `v`.
        let r = unsafe { RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut v as *mut u32).cast(), &mut len) };
        (r == 0).then_some(v)
    })
}
#[cfg(not(any(windows, target_os = "macos")))]
fn read(_: &str) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Mac's sample profile offers every rule, with all of them off.
    #[test]
    fn the_mac_profile_has_every_rule() {
        let profile = include_str!("../deploy/RustRemote.mobileconfig");
        let rules = profile.split_once("<!-- rules -->").and_then(|(_, r)| r.split_once("<!-- end of rules -->")).unwrap().0;
        Policies::from(|n| {
            assert!(rules.contains(&format!("<key>{n}</key>")), "{n} is missing from the profile");
            None
        });
        assert!(!rules.contains("<true/>"));
    }

    #[test]
    fn nothing_set_changes_nothing() {
        let p = Policies::from(|_| None);
        assert!(!p.any());
        assert_eq!((p.auto_lock(0), p.auto_lock(90)), (0, 90));
        assert!(!Policies::from(|_| Some(0)).any(), "0 = not enforced");
    }

    #[test]
    fn auto_lock_is_capped() {
        let p = Policies::from(|n| (n == "MaxAutoLockMinutes").then_some(10));
        assert!(p.any());
        assert_eq!((p.auto_lock(0), p.auto_lock(60), p.auto_lock(5)), (10, 10, 5));
    }

    /// Every policy the templates offer is one the program reads, and the other way round.
    #[test]
    fn templates_match_the_program() {
        let admx = include_str!("../deploy/RustRemote.admx");
        let seen = std::cell::RefCell::new(Vec::new());
        Policies::from(|n| {
            seen.borrow_mut().push(n.to_string());
            None
        });
        let seen = seen.into_inner();
        for n in &seen {
            assert!(admx.contains(&format!("valueName=\"{n}\"")), "{n} is missing from the template");
        }
        assert_eq!(admx.matches("valueName=\"").count(), seen.len());
        // Every text the template points to exists.
        let adml = include_str!("../deploy/en-US/RustRemote.adml");
        for id in admx.split("$(string.").skip(1).filter_map(|t| t.split(')').next()) {
            assert!(adml.contains(&format!("<string id=\"{id}\">")), "{id} has no text");
        }
    }
}
