//! The certificates the user chose to trust. Same file format as the Mac app.

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

/// Two sessions must not rewrite the file at the same time.
static WRITING: Mutex<()> = Mutex::new(());

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// How a PC is written in the list: salted and hashed (like ssh's
/// HashKnownHosts), so the file doesn't give away which PCs you use.
fn hidden_name(salt: &str, endpoint: &str) -> String {
    hex(&Sha256::digest(format!("{salt}|{}", endpoint.to_lowercase())))
}

/// Is this "salt name fingerprint" line about that PC? Then its fingerprint.
fn line_for<'a>(line: &'a str, endpoint: &str) -> Option<&'a str> {
    let mut f = line.split(' ');
    let (salt, name, fp) = (f.next()?, f.next()?, f.next()?);
    (name == hidden_name(salt, endpoint)).then_some(fp)
}

/// The certificate the user chose to trust for this PC, if any.
pub fn known_fingerprint(file: &Path, endpoint: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().find_map(|l| line_for(l, endpoint)).map(String::from)
}

pub fn remember_fingerprint(file: &Path, endpoint: &str, fp: &str) -> Result<()> {
    use rand::RngCore;
    let _one = super::lock(&WRITING);
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    let salt = hex(&salt);
    let old = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        // Rather not remember this one than lose the others.
        Err(e) => return Err(e).context("reading the list of trusted PCs"),
    };
    let mut text: String = old.lines().filter(|l| line_for(l, endpoint).is_none()).map(|l| format!("{l}\n")).collect();
    text.push_str(&format!("{salt} {} {fp}\n", hidden_name(&salt, endpoint)));
    let tmp = file.with_extension("tmp");
    write_private(&tmp, text.as_bytes()).context("writing the list of trusted PCs")?;
    std::fs::rename(&tmp, file).context("writing the list of trusted PCs")
}

/// Writes a file only this user can read, and makes sure it reached the disk.
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path); // an old one could have other permissions
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    f.write_all(data)?;
    f.sync_all()
}

/// SHA-256 of a certificate, as people compare it.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der).iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_certificates() {
        let dir = std::env::temp_dir().join(format!("rr-core-known-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let f = dir.join("known.txt");
        assert_eq!(known_fingerprint(&f, "pc1"), None);
        remember_fingerprint(&f, "pc1", "AA").unwrap();
        remember_fingerprint(&f, "pc2", "BB").unwrap();
        remember_fingerprint(&f, "PC1", "CC").unwrap();
        assert_eq!(known_fingerprint(&f, "pc1").as_deref(), Some("CC"));
        assert_eq!(known_fingerprint(&f, "pc2").as_deref(), Some("BB"));
        let text = std::fs::read_to_string(&f).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(!text.to_lowercase().contains("pc1"), "names are hidden");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        // Unreadable: refuse, and keep what is there.
        std::fs::write(&f, [0xff, 0xfe]).unwrap();
        assert!(remember_fingerprint(&f, "pc3", "DD").is_err());
        assert_eq!(std::fs::read(&f).unwrap(), [0xff, 0xfe]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
