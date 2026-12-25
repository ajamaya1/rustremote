//! Security audit log (`security.log` in the data folder, one JSON object per
//! line). It never holds passwords, host names or user names: sessions appear
//! as their random id, which only the unlocked vault can turn into a name.
//!
//! Each entry carries a hash over itself and the entry before it, so an edited
//! or removed line shows up. The hash is not keyed: someone who can write the
//! file could rebuild the whole chain, so copy the log elsewhere if that matters.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use blake2::{Blake2s256, Digest};
use serde::{Deserialize, Serialize};

const FILE: &str = "security.log";
const MAX_BYTES: u64 = 1 << 20;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Entry {
    pub time: String,
    pub event: String,
    pub detail: String,
    prev: String,
    hash: String,
}

static LOCK: Mutex<()> = Mutex::new(());

pub fn path(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

fn digest(time: &str, event: &str, detail: &str, prev: &str) -> String {
    let mut h = Blake2s256::new();
    for part in [time, event, detail, prev] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// UTC time as 2026-12-19T23:22:02Z.
pub fn timestamp() -> String {
    format_time(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0))
}

pub fn format_time(s: u64) -> String {
    let (days, t) = ((s / 86400) as i64, s % 86400);
    // Days to civil date (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", t / 3600, t / 60 % 60, t % 60)
}

/// Adds an entry. A log that can't be written must never block the app.
pub fn log(event: &str, detail: &str) {
    log_in(&crate::store::data_dir(), event, detail);
}

pub fn log_in(dir: &Path, event: &str, detail: &str) {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let p = path(dir);
    if fs::metadata(&p).map(|m| m.len() > MAX_BYTES).unwrap_or(false) {
        let _ = fs::rename(&p, dir.join(format!("{FILE}.1")));
    }
    let prev = fs::read_to_string(&p)
        .ok()
        .and_then(|t| t.lines().last().and_then(|l| serde_json::from_str::<Entry>(l).ok()))
        .map(|e| e.hash)
        .unwrap_or_default();
    let time = timestamp();
    let hash = digest(&time, event, detail, &prev);
    let e = Entry { time, event: event.into(), detail: detail.into(), prev, hash };
    let Ok(line) = serde_json::to_string(&e) else { return };
    let _ = fs::create_dir_all(dir);
    let new = !p.exists();
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&p) {
        if new {
            crate::winsec::make_private(&p);
        }
        let _ = writeln!(f, "{line}");
    }
}

/// All entries, oldest first, and whether the chain is intact.
pub fn read(dir: &Path) -> (Vec<Entry>, bool) {
    let text = fs::read_to_string(path(dir)).unwrap_or_default();
    let mut out: Vec<Entry> = Vec::new();
    let mut intact = true;
    for line in text.lines() {
        let Ok(e) = serde_json::from_str::<Entry>(line) else {
            intact = false;
            continue;
        };
        let linked = out.last().map_or(e.prev.is_empty(), |p| p.hash == e.prev);
        intact &= linked && digest(&e.time, &e.event, &e.detail, &e.prev) == e.hash;
        out.push(e);
    }
    (out, intact)
}

/// An entry in plain words. `name` turns the id of a session or credential into
/// its name, if it is still there. What has no words here is shown as it is.
pub fn words(e: &Entry, name: impl Fn(&str) -> Option<String>) -> String {
    let get = |key: &str| e.detail.split(' ').find_map(|p| p.strip_prefix(key)?.strip_prefix('='));
    let on = || if get("enabled") == Some("yes") { "on" } else { "off" };
    let with = || match get("method") {
        Some("passkey") => " with a passkey",
        Some("recovery-code") => " with the password and the recovery code",
        Some("password") => " with the master password",
        _ => "",
    };
    // "session=ID" or "credential=ID"; a private key is "session=ID:key".
    let who = || {
        let id = get("session").or(get("credential")).unwrap_or("");
        name(id.trim_end_matches(":key")).map_or(if get("session").is_some() { "a deleted session" } else { "a deleted login" }.into(), |n| format!("\"{n}\""))
    };
    let what = || if get("session").is_some_and(|id| id.ends_with(":key")) { "SSH key" } else { "Password" };
    match e.event.as_str() {
        "vault.created" => "Vault made".into(),
        "vault.unlocked" => format!("Vault unlocked{}", with()),
        "vault.unlock_failed" => format!("Unlocking failed{}", with()),
        "vault.locked" => "Vault locked".into(),
        "vault.auto_lock" => match get("minutes") {
            Some("0") => "Automatic lock turned off".into(),
            Some("1") => "Automatic lock set to 1 minute".into(),
            m => format!("Automatic lock set to {} minutes", m.unwrap_or("?")),
        },
        "vault.passkey_added" if get("result") == Some("ok") => "Passkey added".into(),
        "vault.passkey_added" => "Adding a passkey failed".into(),
        "vault.passkey_removed" => "Passkey removed".into(),
        "vault.passkey_required" => format!("Passkey always required: {}", on()),
        "vault.password_changed" if get("method") == Some("passkey") => "New recovery code made".into(),
        "vault.password_changed" => "Master password changed".into(),
        "vault.kdf_upgraded" => "Vault encryption made stronger".into(),
        "vault.in_backups" => format!("Vault in this device's backups: {}", on()),
        "vault.exported" => format!("Exported, {} passwords", if get("passwords") == Some("yes") { "with" } else { "without" }),
        "vault.export_refused" => "Export refused: wrong master password".into(),
        "vault.imported" => {
            let n = |key| get(key).unwrap_or("0");
            format!("Imported: sessions {}, logins {}, passwords {}", n("sessions"), n("credentials"), n("passwords"))
        }
        "password.saved" => format!("{} saved for {}", what(), who()),
        "password.deleted" => format!("{} removed from {}", what(), who()),
        "session.deleted" => "Session deleted".into(),
        "credential.deleted" => "Shared login deleted".into(),
        "session.opened" => format!("Connected to {}", who()),
        "ssh.server_forgotten" => format!("Server key forgotten for {}", who()),
        "rdp.certificate" => format!("A PC's certificate {}", if get("changed") == Some("true") { "had changed" } else { "was new" }) + &get("decision").map_or(String::new(), |d| format!(" ({})", d.replace('-', " "))),
        _ => format!("{} {}", e.event, e.detail).trim_end().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_format() {
        assert_eq!(format_time(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_time(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_time(1_709_164_800 + 3661), "2024-02-29T01:01:01Z");
    }

    #[test]
    fn chain_detects_edits_and_removals() {
        let d = std::env::temp_dir().join(format!("rr-audit-{}", crate::store::new_id()));
        for i in 0..4 {
            log_in(&d, "test", &format!("n={i}"));
        }
        let (e, ok) = read(&d);
        assert!(ok && e.len() == 4);
        let text = fs::read_to_string(path(&d)).unwrap();
        fs::write(path(&d), text.replace("n=1", "n=9")).unwrap();
        assert!(!read(&d).1, "edit");
        let cut: String = text.lines().enumerate().filter(|(i, _)| *i != 2).map(|(_, l)| format!("{l}\n")).collect();
        fs::write(path(&d), cut).unwrap();
        assert!(!read(&d).1, "removal");
        let _ = fs::remove_dir_all(&d);
    }
}
