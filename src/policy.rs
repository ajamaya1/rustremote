//! Settings an administrator can enforce: Group Policy or Intune on Windows, a
//! configuration profile on a Mac. Users can't change them: Windows lets only
//! administrators write to the policy keys, and a Mac says which values a
//! profile forces. See deploy/RustRemote.admx for the descriptions. On an iPad
//! the app hands over what device management says (`managed`, `set_app`).

use std::sync::{OnceLock, RwLock};

use serde_json::Value;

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

    /// Both sets of rules together.
    pub fn and(&self, o: &Self) -> Self {
        Self {
            max_auto_lock: self.max_auto_lock.into_iter().chain(o.max_auto_lock).min(),
            no_windows_unlock: self.no_windows_unlock || o.no_windows_unlock,
            lock_with_windows: self.lock_with_windows || o.lock_with_windows,
            valid_rdp_certificate: self.valid_rdp_certificate || o.valid_rdp_certificate,
            no_clipboard: self.no_clipboard || o.no_clipboard,
            no_public_vnc: self.no_public_vnc || o.no_public_vnc,
            no_saved_passwords: self.no_saved_passwords || o.no_saved_passwords,
            no_password_managers: self.no_password_managers || o.no_password_managers,
            no_legacy_ssh: self.no_legacy_ssh || o.no_legacy_ssh,
            no_export: self.no_export || o.no_export,
            no_update_check: self.no_update_check || o.no_update_check,
        }
    }

    /// The rules that change something on an iPad, in plain words. It has no
    /// update check and no unlock without a prompt.
    pub fn ipad_words(&self) -> Vec<String> {
        let mut words = Vec::new();
        if let Some(m) = self.max_auto_lock {
            words.push(format!("The vault locks after {m} minute{} or less.", if m == 1 { "" } else { "s" }));
        }
        for (on, text) in [
            (self.lock_with_windows, "The vault locks when you leave the app."),
            (self.no_saved_passwords, "Passwords and SSH keys are not saved."),
            (self.valid_rdp_certificate, "Windows PCs need a valid certificate."),
            (self.no_clipboard, "The clipboard is not shared."),
            (self.no_public_vnc, "No Mac connections over the open internet."),
            (self.no_legacy_ssh, "No old SSH algorithms or jump hosts."),
            (self.no_export, "Exporting is turned off."),
        ] {
            if on {
                words.push(text.into());
            }
        }
        words
    }

    /// May this VNC connection go to a public address?
    pub fn vnc_public(&self, wanted: bool) -> bool {
        wanted && !self.no_public_vnc
    }

    /// The auto-lock time that applies when the user chose `minutes` (0 = never).
    pub fn auto_lock(&self, minutes: u32) -> u32 {
        match self.max_auto_lock {
            Some(max) if minutes == 0 || minutes > max => max,
            _ => minutes,
        }
    }
}

/// The rules the app was given, on top of the computer's own.
static APP: RwLock<Option<&'static Policies>> = RwLock::new(None);

/// What the computer itself says, read once when the program starts.
fn system() -> &'static Policies {
    static P: OnceLock<Policies> = OnceLock::new();
    P.get_or_init(|| Policies::from(read))
}

/// The policies in force.
pub fn get() -> &'static Policies {
    APP.read().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(system)
}

/// The iPad app's rules, instead of the ones it gave before. They only add to
/// the computer's: nothing here can lift a rule. True if anything changed.
pub fn set_app(p: &Policies) -> bool {
    let all = system().and(p);
    let mut app = APP.write().unwrap_or_else(|e| e.into_inner());
    if *app.unwrap_or_else(system) == all {
        return false;
    }
    // Kept for good, as readers may still hold the old one. Rules change
    // hardly ever.
    *app = Some(Box::leak(Box::new(all)));
    true
}

/// Rules from a device-management system, as JSON: the dictionary of the
/// managed app configuration, or `null` if there is none. Names are those of
/// the Mac profile. Anything of the wrong kind counts as "restricted".
pub fn managed(json: &str) -> Policies {
    const MINUTES: &str = "MaxAutoLockMinutes";
    match serde_json::from_str::<Value>(json) {
        Ok(Value::Null) => Policies::default(),
        Ok(Value::Object(rules)) => Policies::from(|name| {
            rules.get(name).map(|v| match v {
                Value::Bool(on) if name != MINUTES => u32::from(*on),
                // 1: the rule is on, or the shortest time there is.
                v => v.as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(1),
            })
        }),
        _ => Policies::from(|_| Some(1)),
    }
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

    const NAMES: [&str; 10] = [
        "MaxAutoLockMinutes", "DisableWindowsUnlock", "RequireLockWithWindows", "RequireValidRdpCertificate", "DisableClipboard",
        "BlockPublicVnc", "DisablePasswordSaving", "BlockLegacySsh", "DisableExport", "DisableUpdateCheck",
    ];

    fn all() -> Policies {
        Policies::from(|_| Some(1))
    }

    #[test]
    fn managed_rules_are_read_by_the_macs_names() {
        assert_eq!(managed("null"), Policies::default());
        assert_eq!(managed("{}"), Policies::default());
        assert_eq!(managed(r#"{"Other":true,"disableclipboard":true}"#), Policies::default());
        for name in NAMES.into_iter().skip(1) {
            let one = Policies::from(|n| (n == name).then_some(1));
            assert!(one.any(), "{name}");
            for on in ["true", "1", "7"] {
                assert_eq!(managed(&format!(r#"{{"{name}":{on}}}"#)), one, "{name} {on}");
            }
            for off in ["false", "0"] {
                assert_eq!(managed(&format!(r#"{{"{name}":{off}}}"#)), Policies::default(), "{name} {off}");
            }
        }
        assert_eq!(managed(r#"{"MaxAutoLockMinutes":10}"#).max_auto_lock, Some(10));
        assert_eq!(managed(r#"{"MaxAutoLockMinutes":0}"#).max_auto_lock, None);
    }

    #[test]
    fn a_wrong_kind_of_value_restricts() {
        for wrong in [r#""false""#, "null", "-1", "0.5", "[]", "{}", "99999999999"] {
            assert!(managed(&format!(r#"{{"DisableClipboard":{wrong}}}"#)).no_clipboard, "{wrong}");
            assert_eq!(managed(&format!(r#"{{"MaxAutoLockMinutes":{wrong}}}"#)).max_auto_lock, Some(1), "{wrong}");
        }
        for wrong in ["true", "false"] {
            assert_eq!(managed(&format!(r#"{{"MaxAutoLockMinutes":{wrong}}}"#)).max_auto_lock, Some(1), "{wrong}");
        }
        // Not a dictionary at all, or not readable: everything.
        for wrong in ["", "x", "[]", r#""wrong""#, "5"] {
            assert_eq!(managed(wrong), all(), "{wrong}");
        }
    }

    #[test]
    fn rules_only_add_up() {
        let (a, b) = (Policies { max_auto_lock: Some(30), no_clipboard: true, ..Default::default() }, Policies { max_auto_lock: Some(10), no_export: true, ..Default::default() });
        let both = a.and(&b);
        assert_eq!((both.max_auto_lock, both.no_clipboard, both.no_export), (Some(10), true, true));
        assert_eq!(a.and(&Policies::default()), a);
        assert_eq!(all().and(&Policies::default()), all());
        assert!(!all().vnc_public(true) && Policies::default().vnc_public(true) && !Policies::default().vnc_public(false));
    }

    #[test]
    fn words_for_the_ipad() {
        assert!(Policies::default().ipad_words().is_empty());
        assert_eq!(all().ipad_words().len(), 8);
        let none = Policies { no_update_check: true, no_windows_unlock: true, ..Default::default() };
        assert!(none.ipad_words().is_empty());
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
