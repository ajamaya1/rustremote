//! The list of servers whose key you accepted, in OpenSSH's known_hosts form.
//! Only the app writes it. A line that is damaged or can't be understood never
//! counts as "no key known": then the server is refused, not asked about anew.

use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::Mutex;

use russh::keys::{Algorithm, PublicKey};

#[derive(Debug, PartialEq)]
pub enum Known {
    /// This very key was accepted before.
    Yes,
    /// Never seen: ask.
    New,
    /// Another key is on the list, or this one was withdrawn: refuse.
    Changed,
}

/// "host", or "[host]:port" when it isn't the usual port.
pub fn name(host: &str, port: u16) -> String {
    let host = host.to_lowercase();
    if port == 22 {
        host
    } else {
        format!("[{host}]:{port}")
    }
}

/// The keys on the lines for this server: Err for a line that can't be read,
/// and whether the key is marked as withdrawn.
fn keys(list: &str, name: &str) -> Vec<(Result<PublicKey, ()>, bool)> {
    let mut found = Vec::new();
    for line in list.lines() {
        let mut words = line.split_whitespace().peekable();
        let mark = words.next_if(|w| w.starts_with('@'));
        let Some(hosts) = words.next().filter(|h| !h.starts_with('#')) else { continue };
        if !hosts.split(',').any(|h| h.eq_ignore_ascii_case(name)) {
            continue;
        }
        let text = [words.next(), words.next()].map(Option::unwrap_or_default).join(" ");
        found.push((PublicKey::from_openssh(&text).map_err(drop), mark.is_some()));
    }
    found
}

fn read(path: &Path) -> io::Result<String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        r => r,
    }
}

fn judge(list: &str, name: &str, key: &PublicKey) -> Known {
    let known = keys(list, name);
    let same = |k: &Result<PublicKey, ()>| k.as_ref().is_ok_and(|k| k.key_data() == key.key_data());
    if known.is_empty() {
        Known::New
    } else if known.iter().any(|(k, _)| same(k)) && !known.iter().any(|(k, marked)| *marked && same(k)) {
        Known::Yes
    } else {
        Known::Changed
    }
}

pub fn check(path: &Path, name: &str, key: &PublicKey) -> io::Result<Known> {
    Ok(judge(&read(path)?, name, key))
}

/// The kinds of key known for this server. Asking for these first keeps a
/// server that has several from looking changed.
pub fn algorithms(path: &Path, name: &str) -> Vec<Algorithm> {
    let list = read(path).unwrap_or_default();
    keys(&list, name).into_iter().filter_map(|(k, _)| k.ok()).map(|k| k.algorithm()).collect()
}

/// Two connections may write at the same time.
static WRITING: Mutex<()> = Mutex::new(());

/// Adds a key the user accepted. If another tab accepted a different key
/// meanwhile, nothing is written and that one stands.
pub fn add(path: &Path, name: &str, key: &PublicKey) -> io::Result<Known> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let list = read(path)?;
    match judge(&list, name, key) {
        Known::New => {}
        other => return Ok(other),
    }
    let mut key = key.clone();
    key.set_comment("");
    let key = key.to_openssh().map_err(io::Error::other)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let gap = if list.is_empty() || list.ends_with('\n') { "" } else { "\n" };
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(path)?;
    f.write_all(format!("{gap}{name} {}\n", key.trim()).as_bytes())?;
    f.sync_all()?;
    Ok(Known::Yes)
}

/// Forgets a server, for when you know why its key changed. The next
/// connection asks about the new key. Returns whether it was on the list.
/// Lines that share the server with others lose only its name.
pub fn forget(path: &Path, host: &str, port: u16) -> io::Result<bool> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let (list, name) = (read(path)?, name(host, port));
    let mut kept = String::new();
    for line in list.lines() {
        let hosts = line.split_whitespace().next().unwrap_or_default();
        let others: Vec<&str> = hosts.split(',').filter(|h| !h.eq_ignore_ascii_case(&name)).collect();
        // A withdrawn key (its line starts with @revoked) stays withdrawn.
        if hosts.starts_with(['#', '@']) || others.len() == hosts.split(',').count() {
            kept.push_str(line);
        } else if others.is_empty() {
            continue;
        } else {
            kept.push_str(&line.replacen(hosts, &others.join(","), 1));
        }
        kept.push('\n');
    }
    if kept.lines().eq(list.lines()) {
        return Ok(false);
    }
    // A crash half-way must not lose the list.
    let new = path.with_extension("new");
    std::fs::write(&new, kept)?;
    std::fs::rename(&new, path)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::{key::safe_rng, PrivateKey};

    fn key(a: Algorithm) -> PublicKey {
        PrivateKey::random(&mut safe_rng(), a).unwrap().public_key().clone()
    }

    #[test]
    fn asks_once_then_knows_and_refuses_another() {
        let dir = super::super::tests::temp_dir();
        let path = dir.join("sub").join("known_hosts");
        let (a, b) = (key(Algorithm::Ed25519), key(Algorithm::Ed25519));
        let other_kind = key(Algorithm::Ecdsa { curve: russh::keys::EcdsaCurve::NistP256 });
        let n = name("Server.Example", 22);
        assert_eq!(check(&path, &n, &a).unwrap(), Known::New);
        assert_eq!(add(&path, &n, &a).unwrap(), Known::Yes);
        assert_eq!(check(&path, &n, &a).unwrap(), Known::Yes);
        assert_eq!(check(&path, &n, &b).unwrap(), Known::Changed);
        // A key of another kind is no way around it.
        assert_eq!(check(&path, &n, &other_kind).unwrap(), Known::Changed);
        assert_eq!(add(&path, &n, &b).unwrap(), Known::Changed);
        assert_eq!(algorithms(&path, &n), [Algorithm::Ed25519]);
        // Another port is another server.
        let p = name("server.example", 2222);
        assert_eq!(p, "[server.example]:2222");
        assert_eq!(check(&path, &p, &b).unwrap(), Known::New);
        add(&path, &p, &b).unwrap();
        assert!(forget(&path, "SERVER.example", 22).unwrap());
        assert!(!forget(&path, "server.example", 22).unwrap());
        assert_eq!(check(&path, &n, &b).unwrap(), Known::New);
        assert_eq!(check(&path, &p, &b).unwrap(), Known::Yes);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn damage_and_withdrawn_keys_refuse() {
        let a = key(Algorithm::Ed25519);
        let good = a.to_openssh().unwrap();
        assert_eq!(judge(&format!("x,h {good}"), "h", &a), Known::Yes);
        assert_eq!(judge(&format!("# h {good}"), "h", &a), Known::New);
        assert_eq!(judge("h", "h", &a), Known::Changed);
        assert_eq!(judge("h ssh-ed25519 AAAA", "h", &a), Known::Changed);
        assert_eq!(judge(&format!("@revoked h {good}\nh {good}"), "h", &a), Known::Changed);
        // A list that can't be read is an error, not an empty list.
        let dir = super::super::tests::temp_dir();
        assert!(check(&dir, "h", &a).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn forgetting_keeps_the_other_names() {
        let dir = super::super::tests::temp_dir();
        let path = dir.join("k");
        std::fs::write(&path, "# note\na,b ssh-ed25519 X\nb ssh-ed25519 Y\n@revoked b ssh-ed25519 Z").unwrap();
        assert!(forget(&path, "b", 22).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# note\na ssh-ed25519 X\n@revoked b ssh-ed25519 Z\n");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
