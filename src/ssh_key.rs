//! SSH private keys kept in the vault: reading what people have, making a new
//! one, and logging in with it without the key ever being in a file.
//!
//! A key is a secret of its session (`session:<id>:key`) or shared login
//! (`credential:<id>:key`), so it is encrypted, exported, synced and deleted
//! with it. It is kept without its own passphrase: the vault protects it.

use std::fmt;

use russh::keys::signature::Signer;
use russh::keys::ssh_key::{private::KeypairData, LineEnding};
use russh::keys::{decode_secret_key, key::safe_rng, Algorithm, HashAlg, PrivateKey};
use zeroize::Zeroizing;

/// More than any key needs.
pub const MAX: usize = 64 << 10;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Refused {
    NotAKey,
    /// Ask for its passphrase.
    Locked,
    WrongPassphrase,
    /// A kind that can't log in from memory (a security key, or old DSA).
    Kind,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::NotAKey => "That isn't a private key. Pick the file without \".pub\" at the end.",
            Self::Locked => "This key has a passphrase. Type it to add the key.",
            Self::WrongPassphrase => "That passphrase is wrong.",
            Self::Kind => "This kind of key can't be kept in the vault. Use a key file instead.",
        })
    }
}
impl std::error::Error for Refused {}

fn read(text: &str, passphrase: Option<&str>) -> Result<PrivateKey, Refused> {
    if text.len() > MAX {
        return Err(Refused::NotAKey);
    }
    let text = text.trim();
    let key = match decode_secret_key(text, passphrase.filter(|p| !p.is_empty())) {
        Ok(k) => k,
        Err(e) => {
            let locked = matches!(e, russh::keys::Error::KeyIsEncrypted)
                || if text.starts_with("PuTTY-") { !text.contains("Encryption: none") } else { text.contains("ENCRYPTED") };
            // An OpenSSH key doesn't say "encrypted" in plain sight.
            let locked = locked || decode_secret_key(text, None).is_err_and(|e| matches!(e, russh::keys::Error::KeyIsEncrypted));
            return Err(match (locked, passphrase) {
                (true, Some(p)) if !p.is_empty() => Refused::WrongPassphrase,
                (true, _) => Refused::Locked,
                _ => Refused::NotAKey,
            });
        }
    };
    match key.key_data() {
        KeypairData::Ed25519(_) | KeypairData::Ecdsa(_) | KeypairData::Rsa(_) => Ok(key),
        _ => Err(Refused::Kind),
    }
}

/// What to keep in the vault for the key in `text` (OpenSSH, PEM or PuTTY).
pub fn keep(text: &str, passphrase: Option<&str>) -> Result<Zeroizing<String>, Refused> {
    read(text, passphrase)?.to_openssh(LineEnding::LF).map_err(|_| Refused::NotAKey)
}

/// A new Ed25519 key, as `keep` gives it.
pub fn generate(comment: &str) -> Result<Zeroizing<String>, Refused> {
    let mut k = PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).map_err(|_| Refused::Kind)?;
    k.set_comment(comment);
    k.to_openssh(LineEnding::LF).map_err(|_| Refused::Kind)
}

/// What may be shown of a key.
#[derive(Debug, PartialEq, Clone)]
pub struct Shown {
    /// "Ed25519", "RSA", "ECDSA".
    pub kind: &'static str,
    /// "SHA256:...", as ssh writes it.
    pub fingerprint: String,
    /// The line that goes in `authorized_keys` on the server.
    pub public: String,
}

/// Fails with `Locked` for a key that came from the iPad with its passphrase.
pub fn show(kept: &str) -> Result<Shown, Refused> {
    let k = read(kept, None)?;
    let kind = match k.key_data() {
        KeypairData::Ed25519(_) => "Ed25519",
        KeypairData::Rsa(_) => "RSA",
        _ => "ECDSA",
    };
    let public = k.public_key().to_openssh().map_err(|_| Refused::NotAKey)?;
    Ok(Shown { kind, fingerprint: k.fingerprint(HashAlg::Sha256).to_string(), public: public.trim().to_string() })
}

// --------------------------------------------------------------- the agent

/// The answers of an ssh agent that has one key and only uses it to log in
/// (PROTOCOL.agent of OpenSSH). ssh gets signatures, never the key.
pub struct Offer {
    key: PrivateKey,
    blob: Vec<u8>,
    /// The only login it signs for. Empty: any.
    user: String,
    /// Sign for servers that only know SHA-1.
    old: bool,
}

const FAILURE: u8 = 5;
/// The longest message ssh sends.
pub const MAX_MESSAGE: usize = 256 << 10;

struct Cut<'a>(&'a [u8]);
impl<'a> Cut<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }
    fn text(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
}

fn put(o: &mut Vec<u8>, b: &[u8]) {
    o.extend((b.len() as u32).to_be_bytes());
    o.extend(b);
}

impl Offer {
    pub fn new(kept: &str, user: &str, old: bool) -> Result<Self, Refused> {
        let key = read(kept, None)?;
        let blob = key.public_key().to_bytes().map_err(|_| Refused::NotAKey)?;
        Ok(Self { key, blob, user: user.to_string(), old })
    }

    /// The answer to one message, both without their length in front.
    pub fn answer(&self, message: &[u8]) -> Vec<u8> {
        match message.split_first() {
            Some((11, _)) => {
                let mut o = vec![12, 0, 0, 0, 1];
                put(&mut o, &self.blob);
                put(&mut o, b"");
                o
            }
            Some((13, rest)) => self.sign(rest).unwrap_or(vec![FAILURE]),
            _ => vec![FAILURE],
        }
    }

    fn sign(&self, rest: &[u8]) -> Option<Vec<u8>> {
        let mut c = Cut(rest);
        let (blob, data, flags) = (c.text()?, c.text()?, c.u32()?);
        if blob != self.blob || !self.is_login(data).unwrap_or(false) {
            return None;
        }
        let signature = match self.key.key_data() {
            KeypairData::Rsa(k) => {
                let hash = match flags {
                    f if f & 4 != 0 => Some(HashAlg::Sha512),
                    f if f & 2 != 0 => Some(HashAlg::Sha256),
                    _ if self.old => None,
                    _ => return None,
                };
                (k, hash).try_sign(data).ok()?
            }
            _ => self.key.try_sign(data).ok()?,
        };
        let mut o = vec![14];
        put(&mut o, &Vec::<u8>::try_from(signature).ok()?);
        Some(o)
    }

    /// Is this a login with this key, as this user (RFC 4252, 7)? Not a
    /// signed file, and not somebody else's login.
    fn is_login(&self, data: &[u8]) -> Option<bool> {
        let mut c = Cut(data);
        c.text()?; // the connection's id
        let request = c.take(1)? == [50];
        let user = c.text()?;
        let right = c.text()? == b"ssh-connection" && matches!(c.text()?, b"publickey" | b"publickey-hostbound-v00@openssh.com");
        let signed = c.take(1)? == [1];
        c.text()?; // the algorithm
        Some(request && right && signed && c.text()? == self.blob && (self.user.is_empty() || user == self.user.as_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::keys::ssh_key::Signature;
    use russh::keys::signature::Verifier;

    /// Throwaway keys, made by ssh's own program.
    struct Made {
        plain: String,
        public: String,
        locked: String,
        rsa_pem: String,
        ec: String,
    }

    fn made() -> &'static Made {
        static MADE: std::sync::OnceLock<Made> = std::sync::OnceLock::new();
        MADE.get_or_init(|| {
            let keygen = if cfg!(windows) { "C:/Windows/System32/OpenSSH/ssh-keygen.exe" } else { "/usr/bin/ssh-keygen" };
            let dir = std::env::temp_dir().join(format!("rr-keys-{:016x}", rand::random::<u64>()));
            std::fs::create_dir(&dir).unwrap();
            let make = |name: &str, args: &[&str]| {
                let file = dir.join(name);
                let mut run = std::process::Command::new(keygen);
                #[cfg(windows)]
                std::os::windows::process::CommandExt::creation_flags(&mut run, 0x0800_0000); // no console window
                assert!(run.args(["-q", "-C", "test-only", "-f"]).arg(&file).args(args).status().unwrap().success());
                std::fs::read_to_string(file).unwrap()
            };
            let m = Made {
                plain: make("a", &["-t", "ed25519", "-N", ""]),
                public: std::fs::read_to_string(dir.join("a.pub")).unwrap(),
                locked: make("b", &["-t", "ed25519", "-N", "test only"]),
                rsa_pem: make("c", &["-t", "rsa", "-b", "2048", "-m", "PEM", "-N", ""]),
                ec: make("d", &["-t", "ecdsa", "-N", ""]),
            };
            std::fs::remove_dir_all(dir).unwrap();
            m
        })
    }

    #[test]
    fn reads_what_ssh_keygen_makes() {
        for (text, kind) in [(&made().plain, "Ed25519"), (&made().rsa_pem, "RSA"), (&made().ec, "ECDSA")] {
            let kept = keep(&format!("\r\n{}", text.replace('\n', "\r\n")), None).unwrap();
            assert!(kept.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----"));
            assert_eq!(show(&kept).unwrap().kind, kind);
            assert_eq!(*keep(&kept, None).unwrap(), *kept, "stays the same");
        }
        let s = show(&keep(&made().plain, None).unwrap()).unwrap();
        assert_eq!(s.public, made().public.trim());
        assert!(s.fingerprint.starts_with("SHA256:"));
    }

    #[test]
    fn a_passphrase_is_asked_for_once_and_not_kept() {
        assert_eq!(keep(&made().locked, None).unwrap_err(), Refused::Locked);
        assert_eq!(keep(&made().locked, Some("")).unwrap_err(), Refused::Locked);
        assert_eq!(keep(&made().locked, Some("wrong")).unwrap_err(), Refused::WrongPassphrase);
        let kept = keep(&made().locked, Some("test only")).unwrap();
        assert!(show(&kept).is_ok());
        assert_eq!(show(&made().locked).unwrap_err(), Refused::Locked);
    }

    #[test]
    fn other_files_are_refused() {
        for t in ["", "hello", &made().public, "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----", &"x".repeat(MAX + 1)] {
            assert_eq!(keep(t, None).unwrap_err(), Refused::NotAKey);
        }
    }

    fn login(user: &str, blob: &[u8], kind: &[u8]) -> Vec<u8> {
        let mut d = Vec::new();
        put(&mut d, &[7; 32]);
        d.push(50);
        put(&mut d, user.as_bytes());
        put(&mut d, b"ssh-connection");
        put(&mut d, kind);
        d.push(1);
        put(&mut d, b"alg");
        put(&mut d, blob);
        d
    }

    fn ask(o: &Offer, blob: &[u8], data: &[u8], flags: u32) -> Vec<u8> {
        let mut m = vec![13];
        put(&mut m, blob);
        put(&mut m, data);
        m.extend(flags.to_be_bytes());
        o.answer(&m)
    }

    #[test]
    fn signs_logins_and_nothing_else() {
        for (text, flags) in [(&made().plain, 0), (&made().ec, 0), (&made().rsa_pem, 2), (&made().rsa_pem, 4)] {
            let o = Offer::new(&keep(text, None).unwrap(), "me", false).unwrap();
            let blob = o.blob.clone();
            let list = o.answer(&[11]);
            assert_eq!((&list[..5], &list[9..9 + blob.len()]), (&[12, 0, 0, 0, 1][..], &blob[..]));
            let good = login("me", &blob, b"publickey");
            let a = ask(&o, &blob, &good, flags);
            assert_eq!(a[0], 14);
            let mut c = Cut(&a[1..]);
            let s = Signature::try_from(c.text().unwrap()).unwrap();
            Verifier::verify(o.key.public_key().key_data(), &good, &s).unwrap();
            assert_eq!(ask(&o, &blob, &login("me", &blob, b"publickey-hostbound-v00@openssh.com"), flags)[0], 14);

            let no = |blob: &[u8], data: &[u8]| assert_eq!(ask(&o, blob, data, flags), [FAILURE]);
            no(&blob, &login("root", &blob, b"publickey"));
            no(&blob, &login("me", b"another key", b"publickey"));
            no(&blob, &login("me", &blob, b"password"));
            no(b"another key", &good);
            no(&blob, b"SSHSIG a file to sign");
            no(&blob, b"");
            // Cut off anywhere: refused, and never a crash.
            for n in 0..good.len() {
                no(&blob, &good[..n]);
            }
        }
        let o = Offer::new(&keep(&made().rsa_pem, None).unwrap(), "", false).unwrap();
        let d = login("anyone", &o.blob, b"publickey");
        assert_eq!(ask(&o, &o.blob, &d, 0), [FAILURE], "SHA-1 only where the session allows it");
        let o = Offer { old: true, ..o };
        assert_eq!(ask(&o, &o.blob, &d, 0)[0], 14);
        for m in [&[][..], &[13], &[13, 255, 255, 255, 255], &[17, 0], &[19], &[27], &[200]] {
            assert_eq!(o.answer(m), [FAILURE]);
        }
    }

    #[test]
    fn a_new_key_works() {
        let (a, b) = (generate("a note").unwrap(), generate("").unwrap());
        assert_ne!(*a, *b);
        assert!(show(&a).unwrap().public.starts_with("ssh-ed25519 "));
        assert!(Offer::new(&a, "", false).is_ok());
    }
}
