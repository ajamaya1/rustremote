//! Opening a vault or an export with what someone typed: recovery codes may be
//! typed loosely, and wrong passwords have to wait. For the iPad
//! app; the desktop's lock screen (vault_ui.rs) still has its own copy.

use std::path::Path;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::vault::{self, ChangeJob, Import, OpenError, Vault};

/// A recovery code as it was shown, from however it was typed: case and
/// dashes don't matter. None if it doesn't look like one.
pub fn as_code(typed: &str) -> Option<Zeroizing<String>> {
    let clean: Zeroizing<String> = Zeroizing::new(typed.chars().filter(|c| *c != '-' && *c != ' ').map(|c| c.to_ascii_uppercase()).collect());
    // Only the letters codes are made of: no I, O, 0 or 1.
    if clean.len() != 25 || !clean.chars().all(|c| c.is_ascii_alphanumeric() && !"IO01".contains(c)) {
        return None;
    }
    let mut s = Zeroizing::new(String::with_capacity(29));
    for (i, c) in clean.chars().enumerate() {
        if i > 0 && i % 5 == 0 {
            s.push('-');
        }
        s.push(c);
    }
    Some(s)
}

/// A recovery code that also works as a master password.
pub fn new_master_code() -> Zeroizing<String> {
    loop {
        let c = vault::new_recovery_code();
        if vault::check_new_password(&c).is_ok() {
            return c;
        }
    }
}

/// Is this the master password, or the code that serves as one? Gives back the
/// spelling that is right.
pub fn master(job: &ChangeJob, typed: &str) -> Option<Zeroizing<String>> {
    let typed = Zeroizing::new(typed.to_string());
    if job.check(&typed) {
        return Some(typed);
    }
    as_code(&typed).filter(|c| job.check(c))
}

/// Opens with what was typed: as it is, else read as a recovery code. With
/// `code`, this is the way in when the passkey is required. Also returns the
/// spelling that worked.
pub fn open_typed(dir: &Path, typed: &str, code: Option<&str>) -> Result<(Vault, Zeroizing<String>), OpenError> {
    let open = |pw: &str| match code {
        Some(c) => Vault::open_recovery(dir, pw, c),
        None => Vault::open(dir, pw),
    };
    match open(typed) {
        Ok(v) => Ok((v, Zeroizing::new(typed.to_string()))),
        Err(e) => match as_code(typed).filter(|c| **c != typed) {
            // "Newer" means this spelling was right: say that, not "wrong password".
            Some(c) => open(&c).map(|v| (v, c)).map_err(|second| if matches!(second, OpenError::Newer) { second } else { e }),
            None => Err(e),
        },
    }
}

/// An export, or a copied vault, whose master password may be a recovery code.
pub fn open_export(bytes: &[u8], pw: &str, code: Option<&str>) -> anyhow::Result<Import> {
    vault::open_export(bytes, pw, code).or_else(|e| match as_code(pw).filter(|c| **c != pw) {
        // The other spelling may be right and still need the code.
        Some(c) => vault::open_export(bytes, &c, code).map_err(|second| if second.to_string() == vault::NEEDS_CODE || second.to_string().contains("newer version") { second } else { e }),
        None => Err(e),
    })
}

/// Wrong passwords allowed before each further try has to wait.
const FREE_TRIES: u32 = 3;

/// Wait after `fails` wrong passwords in a row: 2 s, 4 s, ... up to a minute.
pub fn throttle(fails: u32) -> Duration {
    if fails < FREE_TRIES {
        Duration::ZERO
    } else {
        Duration::from_secs((2u64 << (fails - FREE_TRIES).min(5)).min(60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_may_be_typed_loosely_and_wrong_passwords_wait() {
        let c = vault::new_recovery_code();
        assert_eq!(as_code(&c.to_lowercase().replace('-', " ")).as_deref(), Some(&*c));
        assert!(as_code("correct horse battery staple").is_none());
        assert_eq!([0, 2, 3, 4, 8, 99].map(|n| throttle(n).as_secs()), [0, 0, 2, 4, 60, 60]);
    }
}
