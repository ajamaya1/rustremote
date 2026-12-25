//! Encrypted vault: sessions, credentials, passwords and settings in ONE file
//! (`vault.rrv`), protected by a master password.
//!
//! File layout (all integers little endian):
//!   "RRV1" | m_kib u32 | t u32 | p u32 | salt[16] | nonce[12] | AES-256-GCM ciphertext
//! The first 44 bytes (the header) are authenticated as AAD. The key is
//! Argon2id(password, salt, params). Optionally the key is also wrapped with
//! DPAPI (current Windows user) in `vault.rrv.dpapi` for "unlock with Windows".
//!
//! With passkeys the layout is:
//!   "RRV2" | header length u32 | header (JSON) | nonce[12] | ciphertext
//! The vault then has a random key. The header holds it encrypted once for each
//! way in: by each passkey's secret, by the master password's key (left out
//! when the passkey is required), and by password and recovery code together.
//! The vault only remembers the public (X25519) half of each of those secrets,
//! so it can take a new random key at every change of passkeys or password, and
//! nothing found in an old copy of the file opens a newer one.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aes_gcm::aead::{Aead, KeyInit, Payload as AeadPayload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, bail, Context, Result};
use argon2::{Algorithm, Argon2, Block, Params, Version};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::store::{Credential, Extra, Folder, Session, Store};
use crate::winsec::{make_private, write_private};

const MAGIC: &[u8; 4] = b"RRV1";
/// An export file: the same layout as the vault, sealed with its own password.
const EXPORT_MAGIC: &[u8; 4] = b"RRX1";
const HEADER_LEN: usize = 4 + 12 + 16 + 12;
pub const VAULT_FILE: &str = "vault.rrv";
const MAGIC2: &[u8; 4] = b"RRV2";
const DPAPI_SUFFIX: &str = "dpapi";
/// Among the passwords: this device's secrets for sync (see sync_vault.rs).
pub const SYNC_KEY: &str = "sync:desk";
/// Counts the writes, so that sync notices them.
pub static WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// For new master passwords (NIST SP 800-63B: 15 when it is the only factor).
/// Vaults made with a shorter one still open.
pub const MIN_PASSWORD_LEN: usize = 15;
pub const DEFAULT_AUTO_LOCK_MINUTES: u32 = 15;

pub type Key = Zeroizing<[u8; 32]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

impl KdfParams {
    pub const DEFAULT: KdfParams = KdfParams { m_kib: 64 * 1024, t: 3, p: 1 };

    fn validate(&self) -> Result<(), OpenError> {
        // Guard against a hostile/corrupt header asking for absurd work.
        if self.p == 0 || self.p > 16 || self.t == 0 || self.t > 20 || self.m_kib < 8 * self.p || self.m_kib > 1024 * 1024 {
            return Err(OpenError::Corrupt("unsupported key-derivation parameters"));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum OpenError {
    /// Wrong password (or the file was tampered with: indistinguishable by design).
    BadPassword,
    Corrupt(&'static str),
    Io(String),
    /// The password alone isn't enough.
    NeedsPasskey,
    /// Written by a later version: not damaged, and not to be touched.
    Newer,
}

impl fmt::Display for OpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpenError::BadPassword => write!(f, "Wrong password. Check Caps Lock and the keyboard language, or type your recovery code. If it is right, the vault file was changed or damaged: use a backup."),
            OpenError::Corrupt(m) => write!(f, "The vault file is damaged: {m}."),
            OpenError::Io(m) => write!(f, "Could not read the vault: {m}"),
            OpenError::NeedsPasskey => write!(f, "This vault needs its passkey, or your password and the recovery code."),
            OpenError::Newer => write!(f, "This vault was made by a newer version of {}. Update the app to open it. The vault has not been changed.", rustremote::NAME),
        }
    }
}
impl std::error::Error for OpenError {}

// ---------------------------------------------------------------- paths

pub fn vault_path(dir: &Path) -> PathBuf {
    dir.join(VAULT_FILE)
}
fn dpapi_path(dir: &Path) -> PathBuf {
    dir.join(format!("{VAULT_FILE}.{DPAPI_SUFFIX}"))
}
fn bak_path(dir: &Path) -> PathBuf {
    dir.join(format!("{VAULT_FILE}.bak"))
}
pub fn legacy_path(dir: &Path) -> PathBuf {
    dir.join("sessions.json")
}
/// The plain-text session list an earlier version left behind.
pub fn migrated_path(dir: &Path) -> PathBuf {
    dir.join("sessions.json.migrated")
}
/// Tightens permissions on everything an earlier version may have created.
pub fn tighten(dir: &Path) {
    for p in [vault_path(dir), bak_path(dir), dpapi_path(dir), migrated_path(dir)] {
        if p.exists() {
            make_private(&p);
        }
    }
}
pub fn vault_exists(dir: &Path) -> bool {
    vault_path(dir).exists()
}
pub fn legacy_exists(dir: &Path) -> bool {
    legacy_path(dir).exists()
}
/// A policy against Windows unlock deletes the unlock file: ignoring it would
/// still let any program running as the user decrypt the vault's key from it.
pub fn drop_unlock_file(dir: &Path, forbidden: bool) {
    let path = dpapi_path(dir);
    if forbidden && path.exists() {
        dpapi_forget(&path);
        let done = fs::remove_file(&path).is_ok();
        crate::audit::log_in(dir, "vault.windows_unlock", if done { "enabled=no reason=policy" } else { "enabled=failed reason=policy" });
    }
}
pub fn windows_unlock_available(dir: &Path) -> bool {
    dpapi_path(dir).exists() && !rustremote::policy::get().no_windows_unlock
}

/// May the user turn the vault's lock off?
pub fn lock_off_allowed() -> bool {
    let p = rustremote::policy::get();
    !p.no_windows_unlock && !p.lock_with_windows && p.max_auto_lock.is_none()
}

/// Policy for a new master password, after NIST SP 800-63B: length and a
/// check against guessable choices, no rules about which characters to use.
pub fn check_new_password(pw: &str) -> Result<()> {
    if pw.chars().count() < MIN_PASSWORD_LEN {
        bail!("The master password must be at least {MIN_PASSWORD_LEN} characters. A few unrelated words work well.");
    }
    let low = pw.to_lowercase();
    let distinct = low.chars().collect::<std::collections::BTreeSet<_>>().len();
    // Letters that remain once digits and punctuation are dropped.
    let letters: String = low.chars().filter(|c| c.is_alphabetic()).collect();
    const COMMON: &[&str] = &[
        "password", "passwort", "passw", "letmein", "welcome", "qwerty", "qwertz", "azerty", "asdf", "zxcv", "admin",
        "administrator", "iloveyou", "monkey", "dragon", "football", "baseball", "sunshine", "princess", "superman", "batman",
        "master", "shadow", "trustno", "changeme", "secret", "login", "abc", "rustremote", "labcommander", "vault", "remote", "desktop",
        "windows", "microsoft", "apple", "spring", "summer", "autumn", "winter", "my", "the", "is", "this",
    ];
    // What is left after removing common words, the Windows account name and runs like "1234".
    let mut rest = letters;
    if let Ok(u) = std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }) {
        if u.chars().count() >= 3 {
            rest = rest.replace(&u.to_lowercase(), "");
        }
    }
    let mut words: Vec<&str> = COMMON.to_vec();
    words.sort_by_key(|w| std::cmp::Reverse(w.len()));
    for w in words {
        rest = rest.replace(w, "");
    }
    let run = |s: &str| {
        let c: Vec<u32> = s.chars().map(|c| c as u32).collect();
        let steps = c.windows(2).filter(|w| w[0].abs_diff(w[1]) <= 1).count();
        c.len() > 1 && steps * 10 >= (c.len() - 1) * 7
    };
    const ROWS: &str = "qwertyuiopasdfghjklzxcvbnm";
    // By characters: a letter outside English is more than one byte.
    let chars: Vec<char> = low.chars().collect();
    let repeated = (1..=chars.len() / 2).any(|n| n <= 6 && chars.chunks(n).all(|c| chars[..n].starts_with(c)));
    let digits_and_symbols = low.chars().filter(|c| !c.is_alphabetic()).count();
    if distinct < 6 || repeated || run(&low) || ROWS.contains(&low) || (rest.chars().count() < 4 && digits_and_symbols < 12) {
        bail!("That master password is too easy to guess. Try four or more unrelated words.");
    }
    Ok(())
}

// ---------------------------------------------------------------- crypto

fn derive_key(password: &str, salt: &[u8; 16], p: KdfParams) -> Result<Key> {
    let params = Params::new(p.m_kib, p.t, p.p, Some(32)).map_err(|e| anyhow!("kdf params: {e}"))?;
    let mut key = Zeroizing::new([0u8; 32]);
    // Our own working memory: a file may ask for more than there is, which
    // must be an error and not the end of the program; and it is wiped after.
    let mut memory = Vec::new();
    memory.try_reserve_exact(params.block_count()).map_err(|_| anyhow!("not enough memory to derive the key"))?;
    memory.resize(params.block_count(), Block::default());
    let r = Argon2::new(Algorithm::Argon2id, Version::V0x13, params).hash_password_into_with_memory(password.as_bytes(), salt, &mut key[..], &mut memory[..]);
    memory.iter_mut().for_each(|b| AsMut::<[u64]>::as_mut(b).zeroize());
    r.map_err(|e| anyhow!("key derivation failed: {e}"))?;
    Ok(key)
}

/// JSON with passwords in it, in a buffer that is sized first: one that grows
/// would leave copies behind in freed memory.
fn secret_json<T: Serialize>(value: &T) -> Result<Zeroizing<Vec<u8>>> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut size = Count(0);
    serde_json::to_writer(&mut size, value)?;
    let mut out = Zeroizing::new(Vec::with_capacity(size.0));
    serde_json::to_writer(&mut *out, value)?;
    Ok(out)
}

/// Makes a rename in this folder survive a power cut.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

fn header_bytes(magic: &[u8; 4], kdf: KdfParams, salt: &[u8; 16], nonce: &[u8; 12]) -> Vec<u8> {
    let mut h = Vec::with_capacity(HEADER_LEN);
    h.extend_from_slice(magic);
    h.extend_from_slice(&kdf.m_kib.to_le_bytes());
    h.extend_from_slice(&kdf.t.to_le_bytes());
    h.extend_from_slice(&kdf.p.to_le_bytes());
    h.extend_from_slice(salt);
    h.extend_from_slice(nonce);
    h
}

fn encrypt(magic: &[u8; 4], key: &Key, kdf: KdfParams, salt: &[u8; 16], plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let mut out = header_bytes(magic, kdf, salt, &nonce);
    let cipher = Aes256Gcm::new_from_slice(&key[..]).map_err(|e| anyhow!("{e}"))?;
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce), AeadPayload { msg: plaintext, aad: &out })
        .map_err(|_| anyhow!("encryption failed"))?;
    out.extend_from_slice(&ct);
    Ok(out)
}

struct Parsed<'a> {
    kdf: KdfParams,
    salt: [u8; 16],
    nonce: [u8; 12],
    header: &'a [u8],
    ct: &'a [u8],
}

/// The `N` bytes at `at`.
fn field<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], OpenError> {
    bytes.get(at..).and_then(|b| b.first_chunk()).copied().ok_or(OpenError::Corrupt("it isn't a vault"))
}

/// The fourth byte of the mark at the start counts the layouts: 1 and 2 so far.
fn newer_layout(bytes: &[u8]) -> bool {
    matches!(bytes, [b'R', b'R', b'V', b'3'..=b'9', ..])
}

/// For a payload that decrypted, so it is exactly what was written: one that
/// is sound JSON but doesn't fit was written by a later version.
fn unreadable(e: serde_json::Error) -> OpenError {
    if e.is_data() { OpenError::Newer } else { OpenError::Corrupt("payload is not valid") }
}

fn parse(bytes: &[u8]) -> Result<Parsed<'_>, OpenError> {
    if newer_layout(bytes) {
        return Err(OpenError::Newer);
    }
    if bytes.len() < HEADER_LEN + 16 || &bytes[..4] != MAGIC {
        return Err(OpenError::Corrupt("it isn't a vault"));
    }
    parse_body(bytes)
}

fn parse_body(bytes: &[u8]) -> Result<Parsed<'_>, OpenError> {
    let u = |o: usize| field(bytes, o).map(u32::from_le_bytes);
    let kdf = KdfParams { m_kib: u(4)?, t: u(8)?, p: u(12)? };
    kdf.validate()?;
    Ok(Parsed {
        kdf,
        salt: field(bytes, 16)?,
        nonce: field(bytes, 32)?,
        header: &bytes[..HEADER_LEN],
        ct: &bytes[HEADER_LEN..],
    })
}

fn decrypt(key: &Key, pr: &Parsed) -> Result<Zeroizing<Vec<u8>>, OpenError> {
    let cipher = Aes256Gcm::new_from_slice(&key[..]).map_err(|_| OpenError::Corrupt("bad key"))?;
    cipher
        .decrypt(Nonce::from_slice(&pr.nonce), AeadPayload { msg: pr.ct, aad: pr.header })
        .map(Zeroizing::new)
        .map_err(|_| OpenError::BadPassword)
}

// ---------------------------------------------------------------- passkeys

/// One way of getting at the vault's key.
#[derive(Clone, Serialize, Deserialize)]
pub struct PasskeySlot {
    pub kind: String,
    pub name: String,
    id: String,
    /// Public half of the passkey's secret.
    public: String,
    wrapped: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct PasswordSlot {
    m_kib: u32,
    t: u32,
    p: u32,
    salt: String,
    wrapped: String,
}

#[derive(Serialize, Deserialize)]
struct Header2 {
    /// What every passkey computes its secret from.
    challenge: String,
    passkeys: Vec<PasskeySlot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<PasswordSlot>,
    /// Opened by the password's key and then by the recovery code's.
    #[serde(skip_serializing_if = "Option::is_none")]
    recovery: Option<PasswordSlot>,
}

/// Passkey settings of an open vault. All of it is in the encrypted part too.
#[derive(Clone, Serialize, Deserialize)]
struct Passkeys {
    challenge: String,
    slots: Vec<PasskeySlot>,
    required: bool,
    /// `wrapped` is the public half of the master password's key here.
    password: PasswordSlot,
    /// Public half of the recovery code's key.
    recovery: String,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    (b.len().is_multiple_of(2) && b.is_ascii()).then_some(())?;
    b.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

fn unhex32(s: &str) -> Option<Key> {
    let v = Zeroizing::new(unhex(s)?);
    Some(Zeroizing::new(v[..].try_into().ok()?))
}

/// Encrypts a key with another. `what` keeps the slots from being swapped.
fn seal(with: &Key, what: &str, data: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let ct = Aes256Gcm::new_from_slice(&with[..])
        .map_err(|e| anyhow!("{e}"))?
        .encrypt(Nonce::from_slice(&nonce), AeadPayload { msg: data, aad: what.as_bytes() })
        .map_err(|_| anyhow!("encryption failed"))?;
    Ok([&nonce[..], &ct[..]].concat())
}

fn unseal(with: &Key, what: &str, data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (nonce, ct) = data.split_at_checked(12)?;
    let c = Aes256Gcm::new_from_slice(&with[..]).ok()?;
    c.decrypt(Nonce::from_slice(nonce), AeadPayload { msg: ct, aad: what.as_bytes() }).ok().map(Zeroizing::new)
}

fn unseal_key(with: &Key, what: &str, data: &[u8]) -> Option<Key> {
    Some(Zeroizing::new(unseal_from(with, what, data)?[..].try_into().ok()?))
}

fn public_half(secret: &Key) -> Key {
    Zeroizing::new(x25519_dalek::x25519(**secret, x25519_dalek::X25519_BASEPOINT_BYTES))
}

fn shared_key(secret: &Key, theirs: &[u8; 32], one_time: &[u8; 32], receiver: &[u8; 32]) -> Key {
    use blake2::{Blake2s256, Digest};
    let shared = Zeroizing::new(x25519_dalek::x25519(**secret, *theirs));
    Zeroizing::new(Blake2s256::new().chain_update(b"RustRemote slot v1").chain_update(&shared[..]).chain_update(one_time).chain_update(receiver).finalize().into())
}

/// Encrypts for whoever has the secret belonging to `public`.
fn seal_to(public: &Key, what: &str, data: &[u8]) -> Result<Vec<u8>> {
    let mut once: Key = Zeroizing::new([0; 32]);
    rand::thread_rng().fill_bytes(&mut once[..]);
    let one_time = public_half(&once);
    let sealed = seal(&shared_key(&once, public, &one_time, public), what, data)?;
    Ok([&one_time[..], &sealed[..]].concat())
}

fn unseal_from(secret: &Key, what: &str, data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (one_time, sealed) = data.split_at_checked(32)?;
    let one_time = one_time.try_into().ok()?;
    unseal(&shared_key(secret, one_time, one_time, &public_half(secret)), what, sealed)
}

/// No letters or digits that look alike. 32 of them: 5 bits each.
const CODE_LETTERS: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// 125 random bits, in groups that are easy to copy by hand.
pub fn new_recovery_code() -> Zeroizing<String> {
    let mut b = Zeroizing::new([0u8; 25]);
    rand::thread_rng().fill_bytes(&mut b[..]);
    let mut s = Zeroizing::new(String::with_capacity(32));
    for (i, x) in b.iter().enumerate() {
        if i > 0 && i % 5 == 0 {
            s.push('-');
        }
        s.push(CODE_LETTERS[(x & 31) as usize] as char);
    }
    s
}

/// The code is random and long, so it needs no slow derivation.
fn recovery_key(code: &str) -> Key {
    use blake2::{Blake2s256, Digest};
    let clean: Zeroizing<String> = Zeroizing::new(code.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect());
    Zeroizing::new(Blake2s256::new().chain_update(b"RustRemote recovery code v1").chain_update(clean.as_bytes()).finalize().into())
}

/// Which ways in a vault file offers, for the lock screen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Methods {
    pub password: bool,
    /// It has a passkey that could work on this kind of computer.
    pub passkey: bool,
}

pub fn methods(dir: &Path) -> Methods {
    match fs::read(vault_path(dir)).ok().and_then(|b| parse2(&b).ok().map(|p| p.header)) {
        Some(h) => Methods { password: h.password.is_some(), passkey: h.passkeys.iter().any(|s| s.kind == crate::passkey::KIND) && crate::passkey::unavailable().is_none() },
        None => Methods { password: true, passkey: false },
    }
}

struct Parsed2<'a> {
    header: Header2,
    /// Everything before the ciphertext, which authenticates it.
    front: &'a [u8],
    nonce: [u8; 12],
    ct: &'a [u8],
}

fn parse2(bytes: &[u8]) -> Result<Parsed2<'_>, OpenError> {
    let bad = OpenError::Corrupt("it isn't a vault");
    if bytes.len() < 8 || &bytes[..4] != MAGIC2 {
        return Err(bad);
    }
    let n = u32::from_le_bytes(field(bytes, 4)?) as usize;
    if n > 1 << 20 || bytes.len() < 8 + n + 12 + 16 {
        return Err(bad);
    }
    let header = serde_json::from_slice(&bytes[8..8 + n]).map_err(|_| bad)?;
    let (front, ct) = bytes.split_at(8 + n + 12);
    Ok(Parsed2 { header, front, nonce: field(front, 8 + n)?, ct })
}

impl Parsed2<'_> {
    fn decrypt(&self, key: &Key) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        Aes256Gcm::new_from_slice(&key[..])
            .map_err(|_| OpenError::Corrupt("bad key"))?
            .decrypt(Nonce::from_slice(&self.nonce), AeadPayload { msg: self.ct, aad: self.front })
            .map(Zeroizing::new)
            .map_err(|_| OpenError::BadPassword)
    }
}

impl PasswordSlot {
    fn new(pw: &PwKey, wrapped: &[u8]) -> Self {
        Self { m_kib: pw.kdf.m_kib, t: pw.kdf.t, p: pw.kdf.p, salt: hex(&pw.salt), wrapped: hex(wrapped) }
    }
    fn kdf(&self) -> KdfParams {
        KdfParams { m_kib: self.m_kib, t: self.t, p: self.p }
    }
    fn salt(&self) -> Result<[u8; 16], OpenError> {
        unhex(&self.salt).and_then(|s| s.try_into().ok()).ok_or(OpenError::Corrupt("bad header"))
    }
    fn derive(&self, password: &str) -> Result<Key, OpenError> {
        self.kdf().validate()?;
        derive_key(password, &self.salt()?, self.kdf()).map_err(|e| OpenError::Io(e.to_string()))
    }
    fn data(&self) -> Result<Vec<u8>, OpenError> {
        unhex(&self.wrapped).ok_or(OpenError::Corrupt("bad header"))
    }
}

fn open2(p: &Parsed2, password: &str, code: Option<&str>) -> Result<Key, OpenError> {
    match (code, &p.header.password, &p.header.recovery) {
        (None, Some(s), _) => unseal_key(&s.derive(password)?, "password", &s.data()?).ok_or(OpenError::BadPassword),
        (Some(c), _, Some(s)) => unseal_from(&s.derive(password)?, "recovery", &s.data()?)
            .and_then(|inner| unseal_key(&recovery_key(c), "recovery-code", &inner))
            .ok_or(OpenError::BadPassword),
        _ => Err(OpenError::NeedsPasskey),
    }
}

/// Shows that a passkey of this vault was just used on this computer. Stops
/// being good as soon as the vault gets a new key.
pub struct Proof(Key);

impl Vault {
    /// Asks for a passkey and opens the file with it, to prove that it works.
    pub fn prove_passkey(dir: &Path, ask: impl FnOnce(&[u8; 32], &[&[u8]]) -> Result<(usize, Key)>) -> Result<Proof> {
        Ok(Proof(Self::open_passkey(dir, ask)?.key.clone()))
    }

    fn check_proof(&self, proof: &Proof) -> Result<()> {
        anyhow::ensure!(proof.0 == self.key, "The vault changed in the meantime. Try again.");
        Ok(())
    }

    /// Is there a passkey made on this kind of computer?
    pub fn has_local_passkey(&self) -> bool {
        self.passkeys().iter().any(|s| s.kind == crate::passkey::KIND)
    }

    /// Would removing passkey `n` leave none for this kind of computer?
    pub fn is_last_local_passkey(&self, n: usize) -> bool {
        !self.passkeys().iter().enumerate().any(|(i, s)| i != n && s.kind == crate::passkey::KIND)
    }

    /// A new master password without the old one, which may be lost: for
    /// whoever has just used a passkey.
    pub fn reset_password(&mut self, nk: NewKey, proof: &Proof) -> Result<()> {
        self.check_proof(proof)?;
        self.apply_new_key(nk)
    }

    pub fn open_recovery(dir: &Path, password: &str, code: &str) -> Result<Vault, OpenError> {
        let bytes = fs::read(vault_path(dir)).map_err(|e| OpenError::Io(e.to_string()))?;
        let p = parse2(&bytes)?;
        let key = open2(&p, password, Some(code))?;
        Self::finish2(dir, key, &p)
    }

    /// `ask` shows the system's passkey dialog (`passkey::open`).
    pub fn open_passkey(dir: &Path, ask: impl FnOnce(&[u8; 32], &[&[u8]]) -> Result<(usize, Key)>) -> Result<Vault> {
        let bytes = fs::read(vault_path(dir)).map_err(|e| OpenError::Io(e.to_string()))?;
        let p = parse2(&bytes)?;
        let bad = || OpenError::Corrupt("bad header");
        let challenge = unhex32(&p.header.challenge).ok_or_else(bad)?;
        let mine: Vec<_> = p.header.passkeys.iter().filter(|s| s.kind == crate::passkey::KIND).collect();
        let ids = mine.iter().map(|s| unhex(&s.id).ok_or_else(bad)).collect::<Result<Vec<_>, _>>()?;
        let (n, secret) = ask(&challenge, &ids.iter().map(|i| &i[..]).collect::<Vec<_>>())?;
        let wrapped = mine.get(n).and_then(|s| unhex(&s.wrapped)).ok_or_else(bad)?;
        let key = unseal_key(&secret, "passkey", &wrapped).ok_or_else(|| anyhow!("That passkey doesn't open this vault."))?;
        Ok(Self::finish2(dir, key, &p)?)
    }

    fn finish2(dir: &Path, key: Key, p: &Parsed2) -> Result<Vault, OpenError> {
        let plain = p.decrypt(&key)?;
        let p: PayloadOwned = serde_json::from_slice(&plain).map_err(unreadable)?;
        let k = p.passkeys.ok_or(OpenError::Corrupt("payload is not valid"))?;
        k.password.kdf().validate()?;
        let pw = PwKey { salt: k.password.salt()?, kdf: k.password.kdf(), public: unhex32(&k.password.wrapped).ok_or(OpenError::Corrupt("payload is not valid"))? };
        drop_unlock_file(dir, rustremote::policy::get().no_windows_unlock);
        Ok(Vault { pending: Pending::default(), dir: dir.to_path_buf(), key, pw, passkeys: Some(k), store: p.store, secrets: p.secrets, auto_lock_minutes: p.auto_lock_minutes, lock_with_windows: p.lock_with_windows, other: p.other })
    }

    fn encrypt2(&self, k: &Passkeys, plain: &[u8]) -> Result<Vec<u8>> {
        let recovery = unhex32(&k.recovery).context("bad recovery key")?;
        let inner = seal_to(&recovery, "recovery-code", &self.key[..])?;
        let header = Header2 {
            challenge: k.challenge.clone(),
            // Public halves stay in the encrypted part: whoever has one can
            // make a vault of their own that the passkey opens.
            passkeys: k.slots.iter().map(|s| PasskeySlot { public: String::new(), ..s.clone() }).collect(),
            password: if k.required { None } else { Some(PasswordSlot::new(&self.pw, &seal_to(&self.pw.public, "password", &self.key[..])?)) },
            recovery: if k.required { Some(PasswordSlot::new(&self.pw, &seal_to(&self.pw.public, "recovery", &inner)?)) } else { None },
        };
        let json = serde_json::to_vec(&header)?;
        let mut out = MAGIC2.to_vec();
        out.extend((json.len() as u32).to_le_bytes());
        out.extend(json);
        let mut nonce = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut nonce);
        out.extend(nonce);
        let ct = Aes256Gcm::new_from_slice(&self.key[..])
            .map_err(|e| anyhow!("{e}"))?
            .encrypt(Nonce::from_slice(&nonce), AeadPayload { msg: plain, aad: &out })
            .map_err(|_| anyhow!("encryption failed"))?;
        out.extend(ct);
        Ok(out)
    }

    pub fn passkeys(&self) -> &[PasskeySlot] {
        self.passkeys.as_ref().map_or(&[], |k| &k.slots)
    }
    pub fn passkey_required(&self) -> bool {
        self.passkeys.as_ref().is_some_and(|k| k.required)
    }

    /// The value a new passkey must compute its secret from.
    pub fn passkey_challenge(&self) -> [u8; 32] {
        let old = self.passkeys.as_ref().and_then(|k| unhex32(&k.challenge));
        old.map(|k| *k).unwrap_or_else(|| {
            let mut c = [0u8; 32];
            rand::thread_rng().fill_bytes(&mut c);
            c
        })
    }

    pub fn add_passkey(&mut self, name: &str, challenge: &[u8; 32], made: &crate::passkey::Created) -> Result<()> {
        let before = self.keys();
        if self.passkeys.is_none() {
            self.passkeys = Some(Passkeys { challenge: hex(challenge), slots: Vec::new(), required: false, password: PasswordSlot::new(&self.pw, &[]), recovery: hex(&public_half(&recovery_key(&new_recovery_code()))[..]) });
        }
        let k = self.passkeys.as_mut().unwrap();
        if k.challenge != hex(challenge) {
            bail!("The vault changed in the meantime. Try again.");
        }
        k.slots.push(PasskeySlot { kind: crate::passkey::KIND.into(), name: name.into(), id: hex(&made.id), public: hex(&public_half(&made.secret)[..]), wrapped: String::new() });
        self.commit(before)
    }

    /// Removing the last one brings back unlocking with the password only.
    pub fn remove_passkey(&mut self, n: usize) -> Result<()> {
        let before = self.keys();
        let Some(k) = self.passkeys.as_mut().filter(|k| n < k.slots.len()) else { bail!("no such passkey") };
        let gone = k.slots.remove(n);
        // Required with no passkey that works here would leave only the two
        // codes, without anyone having been asked for them.
        k.required &= k.slots.iter().any(|s| s.kind == crate::passkey::KIND);
        self.commit(before)?;
        if let (true, Some(id)) = (gone.kind == crate::passkey::KIND, unhex(&gone.id)) {
            crate::passkey::forget(&id);
        }
        Ok(())
    }

    /// With `Some(code)`, the password alone no longer opens the vault; the
    /// code is the way back in when every passkey is lost.
    /// Turning it on takes a passkey that has just worked here.
    pub fn require_passkey(&mut self, code: Option<(&str, &Proof)>) -> Result<()> {
        if let Some((_, proof)) = code {
            anyhow::ensure!(self.has_local_passkey(), "Add a passkey on this computer first.");
            self.check_proof(proof)?;
        }
        let before = self.keys();
        let k = self.passkeys.as_mut().filter(|k| !k.slots.is_empty()).context("Add a passkey first.")?;
        k.required = code.is_some();
        if let Some((c, _)) = code {
            k.recovery = hex(&public_half(&recovery_key(c))[..]);
            // Files or keys kept from before must not open it without the passkey.
            if let Err(e) = self.set_windows_unlock(false) {
                (self.key, self.pw, self.passkeys) = before;
                return Err(e);
            }
        }
        self.commit(before)
    }

    fn keys(&self) -> Keys {
        (self.key.clone(), self.pw.clone(), self.passkeys.clone())
    }

    /// With passkeys: a new random key for the vault, encrypted for each of them.
    fn new_vault_key(&mut self) -> Result<()> {
        if let Some(k) = &mut self.passkeys {
            rand::thread_rng().fill_bytes(&mut self.key[..]);
            for s in &mut k.slots {
                s.wrapped = hex(&seal_to(&unhex32(&s.public).context("bad passkey")?, "passkey", &self.key[..])?);
            }
        }
        Ok(())
    }

    /// Saves under a new key, and makes sure the backup can't be opened the
    /// old way either.
    fn commit(&mut self, before: Keys) -> Result<()> {
        if let Err(e) = self.new_vault_key().and_then(|()| self.save()) {
            (self.key, self.pw, self.passkeys) = before;
            return Err(e);
        }
        self.renew_backup();
        self.refresh_windows_unlock(rustremote::policy::get().no_windows_unlock);
        Ok(())
    }

    /// Brings the unlock file up to date after a saved change. The change is on
    /// disk by now, so a failure here must not report it as failed: the file
    /// is removed (the user is asked to unlock again) and it goes in the log.
    fn refresh_windows_unlock(&mut self, forbidden: bool) {
        if !self.windows_unlock_enabled() {
            return;
        }
        if forbidden || self.passkey_required() {
            drop_unlock_file(&self.dir, true);
        } else if self.set_windows_unlock(true).is_err() {
            let _ = self.set_windows_unlock(false);
            crate::audit::log_in(&self.dir, "vault.windows_unlock", "enabled=failed");
        }
    }

    fn renew_backup(&self) {
        let bak = bak_path(&self.dir);
        if fs::copy(vault_path(&self.dir), &bak).is_err() {
            let _ = fs::remove_file(&bak);
        }
        make_private(&bak);
    }
}

// ---------------------------------------------------------------- payload

#[derive(Serialize)]
struct PayloadRef<'a> {
    store: &'a Store,
    secrets: BTreeMap<&'a str, &'a str>,
    auto_lock_minutes: u32,
    lock_with_windows: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    passkeys: Option<Passkeys>,
    #[serde(flatten)]
    other: &'a Extra,
}

#[derive(Deserialize)]
struct PayloadOwned {
    #[serde(default)]
    store: Store,
    #[serde(default)]
    secrets: BTreeMap<String, String>,
    #[serde(default = "default_auto_lock")]
    auto_lock_minutes: u32,
    #[serde(default = "default_true")]
    lock_with_windows: bool,
    #[serde(default)]
    passkeys: Option<Passkeys>,
    #[serde(flatten)]
    other: Extra,
}

fn default_true() -> bool {
    true
}

fn default_auto_lock() -> u32 {
    DEFAULT_AUTO_LOCK_MINUTES
}

// ---------------------------------------------------------------- export

/// The contents of an opened export file (or of a copied vault).
pub struct Import {
    store: Store,
    secrets: BTreeMap<String, String>,
    /// It had fields that this version doesn't know.
    newer: bool,
}

impl Drop for Import {
    fn drop(&mut self) {
        self.secrets.values_mut().for_each(Zeroize::zeroize);
    }
}

/// What an import contains, or what it changed.
#[derive(Default, Debug)]
pub struct Contents {
    pub sessions: usize,
    pub credentials: usize,
    pub passwords: usize,
    /// Private SSH keys, from an iPad.
    pub keys: usize,
    /// Sessions and credentials that this vault has too.
    pub existing: usize,
    /// Sessions with extra command-line arguments.
    pub extra_args: usize,
    /// Made by a newer version, with options this one leaves out.
    pub newer: bool,
}

/// What an import would do with one session or credential.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fate {
    /// It isn't here yet.
    New,
    /// It is here, and exactly like this.
    Same,
    /// It is here, but not like this. It stays unless the user says "replace".
    Changed,
}

/// A session or credential in a file to import.
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Item {
    pub name: String,
    pub session: bool,
    pub fate: Fate,
}

/// What may be saved for a session: its password, and its private key.
fn session_secrets(id: &str) -> [String; 2] {
    [crate::secrets::session_key(id), crate::secrets::session_ssh_key(id)]
}

pub fn seal_export(plain: &[u8], password: &str, kdf: KdfParams) -> Result<Vec<u8>> {
    check_new_password(password)?;
    let k = derive_new(password, kdf)?;
    encrypt(EXPORT_MAGIC, &k.key, k.kdf, &k.salt, plain)
}

/// What `open_export` says when a copied vault also needs its recovery code.
pub const NEEDS_CODE: &str = "That copy of a vault needs its passkey. Enter the \"Require the passkey\" recovery code as well.";

/// `code` is for a copied vault that requires a passkey.
pub fn open_export(bytes: &[u8], password: &str, code: Option<&str>) -> Result<Import> {
    if bytes.starts_with(MAGIC2) {
        let opened = parse2(bytes).and_then(|p| p.decrypt(&open2(&p, password, code)?));
        return import_from(&opened.map_err(|e| match e {
            OpenError::BadPassword => anyhow!("Wrong password (or the file has been modified)."),
            OpenError::NeedsPasskey => anyhow!(NEEDS_CODE),
            _ => anyhow!("The file is damaged."),
        })?);
    }
    if newer_layout(bytes) {
        bail!(OpenError::Newer);
    }
    if bytes.len() < HEADER_LEN + 16 || (&bytes[..4] != EXPORT_MAGIC && &bytes[..4] != MAGIC) {
        bail!("That isn't an export of {}, or it is damaged.", rustremote::NAME);
    }
    let damaged = |e: OpenError| match e {
        OpenError::BadPassword => anyhow!("Wrong password (or the file has been modified)."),
        _ => anyhow!("The file is damaged."),
    };
    let pr = parse_body(bytes).map_err(damaged)?;
    let key = derive_key(password, &pr.salt, pr.kdf)?;
    import_from(&decrypt(&key, &pr).map_err(damaged)?)
}

fn import_from(plain: &[u8]) -> Result<Import> {
    let p: PayloadOwned = serde_json::from_slice(plain).map_err(|_| anyhow!("This file comes from a newer version of {}. Update this one first.", rustremote::NAME))?;
    let mut i = Import { store: p.store, secrets: p.secrets, newer: false };
    i.clean();
    Ok(i)
}

impl Import {
    /// Ids become folder names and log entries. RustRemote's own are 16 hex
    /// digits and unique; anything else in a file gets a new one.
    fn clean(&mut self) {
        use crate::secrets::{credential_key, session_key};
        let mut seen = std::collections::BTreeSet::new();
        let mut old = std::mem::take(&mut self.secrets);
        let mut check = |id: &mut String, key: fn(&str) -> String, secrets: &mut BTreeMap<String, String>| {
            let was = id.clone();
            let ok = id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit());
            if !ok || !seen.insert(key(id)) {
                *id = crate::store::new_id();
                seen.insert(key(id));
            }
            // Its password, and its SSH key.
            for part in ["", ":key"] {
                if let Some(p) = old.get(&key(&format!("{was}{part}"))) {
                    secrets.insert(key(&format!("{id}{part}")), p.clone());
                }
            }
        };
        let mut moved = BTreeMap::new();
        for c in &mut self.store.credentials {
            let was = c.id.clone();
            check(&mut c.id, credential_key, &mut self.secrets);
            moved.entry(was).or_insert_with(|| c.id.clone());
        }
        for s in &mut self.store.sessions {
            check(&mut s.id, session_key, &mut self.secrets);
            s.credential_id = s.credential_id.take().and_then(|c| moved.get(&c).cloned());
        }
        for f in &mut self.store.folders {
            f.credential_id = f.credential_id.take().and_then(|c| moved.get(&c).cloned());
        }
        self.store.recent.clear();
        old.values_mut().for_each(Zeroize::zeroize);
        self.store.settings = Default::default(); // it names programs to run
        // What this version doesn't know it can't warn about either, and a
        // file may be from anyone. The file still has it.
        let mut drop = |o: &mut Extra| self.newer |= !std::mem::take(o).is_empty();
        drop(&mut self.store.other);
        self.store.credentials.iter_mut().for_each(|c| drop(&mut c.other));
        self.store.folders.iter_mut().for_each(|f| drop(&mut f.other));
        for s in &mut self.store.sessions {
            [&mut s.other, &mut s.vnc.other, &mut s.rdp.other, &mut s.ssh.other, &mut s.cloud.other].into_iter().for_each(&mut drop);
        }
    }
}

impl Vault {
    /// What goes into an export file, not yet encrypted.
    pub fn export_plain(&self, with_passwords: bool) -> Result<Zeroizing<Vec<u8>>> {
        self.export_under(with_passwords && !rustremote::policy::get().no_saved_passwords)
    }

    fn export_under(&self, with_passwords: bool) -> Result<Zeroizing<Vec<u8>>> {
        let store = Store { settings: Default::default(), ..self.store.clone() };
        // Some are for this device alone: a KeePass file's password, the iPad's
        // place in Tailscale, the keys for sync.
        let travels = |k: &str| (k.starts_with("session:") || k.starts_with("credential:")) && k != crate::tailnet::VAULT_KEY;
        let secrets = self.secrets().filter(|(k, _)| with_passwords && travels(k)).collect();
        let p = PayloadRef { store: &store, secrets, auto_lock_minutes: self.auto_lock_minutes, lock_with_windows: self.lock_with_windows, passkeys: None, other: &Extra::new() };
        secret_json(&p)
    }

    pub fn compare(&self, i: &Import) -> Contents {
        let (s, c) = (&i.store.sessions, &i.store.credentials);
        Contents {
            sessions: s.len(),
            credentials: c.len(),
            passwords: i.secrets.keys().filter(|k| !k.ends_with(":key")).count(),
            keys: i.secrets.keys().filter(|k| k.ends_with(":key")).count(),
            existing: s.iter().filter(|s| self.store.sessions.iter().any(|x| x.id == s.id)).count()
                + c.iter().filter(|c| self.store.credential(&c.id).is_some()).count(),
            extra_args: s.iter().filter(|s| !s.ssh.extra_args.trim().is_empty() || !s.rdp.extra_args.trim().is_empty()).count(),
            newer: i.newer,
        }
    }

    /// Every item in a file, and what importing it would do.
    pub fn preview(&self, i: &Import) -> Vec<Item> {
        // Saved passwords are left out where a policy forbids them.
        let secrets = !rustremote::policy::get().no_saved_passwords;
        let fate = |mine: Option<serde_json::Value>, theirs: serde_json::Result<serde_json::Value>, keys: &[String]| match (mine, theirs) {
            (None, _) => Fate::New,
            // A file without a password leaves the one here alone.
            (Some(m), Ok(t)) if m == t && keys.iter().all(|k| !secrets || i.secrets.get(k).is_none_or(|p| self.secrets.get(k) == Some(p))) => Fate::Same,
            _ => Fate::Changed,
        };
        let sessions = i.store.sessions.iter().map(|s| {
            let mine = self.store.sessions.iter().find(|x| x.id == s.id).and_then(|x| serde_json::to_value(x).ok());
            Item { name: s.name.clone(), session: true, fate: fate(mine, serde_json::to_value(s), &session_secrets(&s.id)) }
        });
        let credentials = i.store.credentials.iter().map(|c| {
            let mine = self.store.credential(&c.id).and_then(|x| serde_json::to_value(x).ok());
            Item { name: c.name.clone(), session: false, fate: fate(mine, serde_json::to_value(c), &[crate::secrets::credential_key(&c.id), crate::secrets::credential_ssh_key(&c.id)]) }
        });
        sessions.chain(credentials).collect()
    }

    /// Adds what's in the file and saves. Items that exist already are only
    /// changed with `replace`. If saving fails, nothing changes.
    pub fn merge(&mut self, i: &Import, replace: bool) -> Result<Contents> {
        use crate::secrets::{credential_key, credential_ssh_key, session_key, session_ssh_key};
        let before = (self.store.clone(), secret_json(&self.secrets)?);
        let mut done = Contents::default();
        let mut keys = Vec::new();
        for c in &i.store.credentials {
            match self.store.credentials.iter_mut().find(|x| x.id == c.id) {
                Some(_) if !replace => continue,
                Some(x) => *x = c.clone(),
                None => self.store.credentials.push(c.clone()),
            }
            done.credentials += 1;
            keys.extend([credential_key(&c.id), credential_ssh_key(&c.id)]);
        }
        for s in &i.store.sessions {
            match self.store.sessions.iter_mut().find(|x| x.id == s.id) {
                Some(_) if !replace => continue,
                Some(x) => *x = s.clone(),
                None => self.store.sessions.push(s.clone()),
            }
            done.sessions += 1;
            keys.extend([session_key(&s.id), session_ssh_key(&s.id)]);
        }
        for f in &i.store.folders {
            match self.store.folders.iter_mut().find(|x| x.name == f.name) {
                // Its login is sent to the computers in it: never changed unasked.
                Some(_) if !replace => {}
                Some(x) => x.credential_id = f.credential_id.clone(),
                None => self.store.folders.push(f.clone()),
            }
        }
        // A session from the file never gets a login that is only here, just
        // because the names of the folders are the same.
        for s in i.store.sessions.iter().filter(|s| s.folder_login && keys.contains(&crate::secrets::session_key(&s.id))) {
            let theirs = i.store.login_of(s).map(|c| c.id.clone());
            if self.store.folder_credential(&s.group).map(|c| c.id.clone()) != theirs {
                if let Some(mine) = self.store.sessions.iter_mut().find(|x| x.id == s.id) {
                    (mine.folder_login, mine.credential_id) = (false, theirs);
                }
            }
        }
        if !rustremote::policy::get().no_saved_passwords {
            for k in keys {
                if let Some(p) = i.secrets.get(&k) {
                    self.set_secret(&k, p);
                    *if k.ends_with(":key") { &mut done.keys } else { &mut done.passwords } += 1;
                }
            }
        }
        if let Err(e) = self.save() {
            self.store = before.0;
            self.secrets.values_mut().for_each(Zeroize::zeroize);
            self.secrets = serde_json::from_slice(&before.1)?;
            return Err(e.context("Nothing was imported"));
        }
        Ok(done)
    }
}

// ---------------------------------------------------------------- DPAPI

#[cfg(windows)]
pub fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let entropy = b"RustRemote vault key v1";
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let ent = CRYPT_INTEGER_BLOB { cbData: entropy.len() as u32, pbData: entropy.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptProtectData(&input, std::ptr::null(), &ent, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            bail!("Windows could not protect the key (DPAPI)");
        }
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

#[cfg(windows)]
pub fn dpapi_unprotect(data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
    let entropy = b"RustRemote vault key v1";
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let ent = CRYPT_INTEGER_BLOB { cbData: entropy.len() as u32, pbData: entropy.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        if CryptUnprotectData(&input, std::ptr::null_mut(), &ent, std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out) == 0 {
            bail!("Windows could not unprotect the key (different user or computer?)");
        }
        let v = Zeroizing::new(std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec());
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        LocalFree(out.pbData as _);
        Ok(v)
    }
}

// On a Mac the file holds an id and the vault key encrypted with a random key;
// that random key is in the user's login keychain under the id. Neither half
// opens the vault alone.
#[cfg(not(any(windows, target_os = "ios")))]
const WRAP_ID: usize = 16;

/// What went wrong with the login keychain, and what to do about it.
#[cfg(target_os = "macos")]
fn keychain_error(e: keyring::Error) -> anyhow::Error {
    use keyring::Error::{NoEntry, NoStorageAccess, PlatformFailure};
    let code = match &e {
        PlatformFailure(e) | NoStorageAccess(e) => e.downcast_ref::<security_framework::base::Error>().map(|e| e.code()),
        _ => None,
    };
    let text = match code {
        // errSecInteractionNotAllowed: locked, and there is nobody to ask.
        Some(-25308) => "Your login keychain is locked, and macOS can't ask you to unlock it here. That happens when the app is started over SSH. Open it from the Dock or Finder on this Mac.",
        Some(-128) => "Using your login keychain wasn't allowed. Try again, and click Allow or type your Mac's login password when macOS asks.",
        // errSecAuthFailed
        Some(-25293) => "Your login keychain wasn't unlocked. It needs the password it was made with, which can be an older login password.",
        // errSecNotAvailable, errSecReadOnly, errSecNoSuchKeychain, errSecInvalidKeychain, errSecNoDefaultKeychain
        Some(-25291 | -25292 | -25294 | -25295 | -25307) => "This Mac account has no login keychain that can be used. The app Keychain Access can make a new one.",
        _ if matches!(e, NoEntry) => "The key isn't in your login keychain any more.",
        _ => return anyhow::anyhow!("The login keychain gave an error: {e}"),
    };
    anyhow::anyhow!(text)
}
#[cfg(not(any(windows, target_os = "macos", target_os = "ios")))]
fn keychain_error(e: keyring::Error) -> anyhow::Error {
    anyhow::anyhow!("The keychain gave an error: {e}")
}

#[cfg(not(any(windows, target_os = "ios")))]
fn wrap_entry(blob: &[u8]) -> Result<keyring::Entry> {
    let id: String = blob.get(..WRAP_ID).context("damaged unlock file")?.iter().map(|b| format!("{b:02x}")).collect();
    keyring::Entry::new("RustRemote", &format!("vault-unlock:{id}")).map_err(keychain_error)
}

#[cfg(not(any(windows, target_os = "ios")))]
fn wrap_with(kek: &[u8], id: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::Payload;
    let cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| anyhow::anyhow!("bad keychain entry"))?;
    let mut nonce = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut nonce);
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: data, aad: id })
        .map_err(|_| anyhow::anyhow!("encryption failed"))?;
    Ok([id, &nonce[..], &ct[..]].concat())
}

#[cfg(not(any(windows, target_os = "ios")))]
fn unwrap_with(kek: &[u8], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    use aes_gcm::aead::Payload;
    let (id, rest) = blob.split_at_checked(WRAP_ID).context("damaged unlock file")?;
    let (nonce, ct) = rest.split_at_checked(12).context("damaged unlock file")?;
    let cipher = Aes256Gcm::new_from_slice(kek).map_err(|_| anyhow::anyhow!("bad keychain entry"))?;
    cipher
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: id })
        .map(Zeroizing::new)
        .map_err(|_| anyhow::anyhow!("the unlock file doesn't match the keychain"))
}

#[cfg(not(any(windows, target_os = "ios")))]
pub fn dpapi_protect(data: &[u8]) -> Result<Vec<u8>> {
    let mut id = [0u8; WRAP_ID];
    let mut kek = Zeroizing::new([0u8; 32]);
    rand::thread_rng().fill_bytes(&mut id);
    rand::thread_rng().fill_bytes(&mut kek[..]);
    let blob = wrap_with(&kek[..], &id, data)?;
    wrap_entry(&blob)?.set_secret(&kek[..]).map_err(keychain_error)?;
    Ok(blob)
}
#[cfg(not(any(windows, target_os = "ios")))]
pub fn dpapi_unprotect(blob: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let kek = wrap_entry(blob)?.get_secret().map_err(keychain_error)?;
    unwrap_with(&Zeroizing::new(kek), blob)
}

// An iPad has Face ID or Touch ID instead, which ask every time (passkey.rs).
#[cfg(target_os = "ios")]
fn dpapi_protect(_: &[u8]) -> Result<Vec<u8>> {
    bail!("Use Face ID or Touch ID instead.")
}
#[cfg(target_os = "ios")]
fn dpapi_unprotect(_: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    bail!("Use Face ID or Touch ID instead.")
}

/// Removes what the operating system stored for an unlock file that is going away.
fn dpapi_forget(path: &Path) {
    if let Ok(blob) = fs::read(path) {
        dpapi_forget_blob(&blob);
    }
}

/// The Mac keeps a key in the keychain for each unlock file; Windows nothing.
pub fn dpapi_forget_blob(_blob: &[u8]) {
    #[cfg(not(any(windows, target_os = "ios")))]
    if let Ok(e) = wrap_entry(_blob) {
        let _ = e.delete_credential();
    }
}

// ---------------------------------------------------------------- Vault

/// Result of the expensive part of a password change (done off the UI thread).
pub struct NewKey {
    salt: [u8; 16],
    kdf: KdfParams,
    key: Key,
}

/// Everything needed to verify the old password and derive the new key on a
/// worker thread.
pub struct ChangeJob {
    old: PwKey,
}

/// What the open vault remembers about the master password.
#[derive(Clone)]
struct PwKey {
    salt: [u8; 16],
    kdf: KdfParams,
    public: Key,
}

impl PwKey {
    fn of(nk: &NewKey) -> Self {
        Self { salt: nk.salt, kdf: nk.kdf, public: public_half(&nk.key) }
    }
}

/// For undoing a change that could not be saved.
type Keys = (Key, PwKey, Option<Passkeys>);

impl ChangeJob {
    pub fn run(&self, old: &str, new: &str) -> Result<NewKey> {
        check_new_password(new)?;
        self.run_with(old, new, self.old.kdf)
    }

    /// Is this the master password?
    pub fn check(&self, password: &str) -> bool {
        derive_key(password, &self.old.salt, self.old.kdf)
            .is_ok_and(|k| public_half(&k).iter().zip(self.old.public.iter()).fold(0u8, |a, (x, y)| a | (x ^ y)) == 0)
    }

    fn run_with(&self, old: &str, new: &str, kdf: KdfParams) -> Result<NewKey> {
        if !self.check(old) {
            bail!("The current password is wrong.");
        }
        derive_new(new, kdf)
    }
}

pub fn derive_new(password: &str, kdf: KdfParams) -> Result<NewKey> {
    let mut salt = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut salt);
    Ok(NewKey { salt, kdf, key: derive_key(password, &salt, kdf)? })
}

/// What the editor holds that isn't saved yet. It is kept with the decrypted
/// data and goes when that goes.
#[derive(Default)]
pub struct Draft {
    pub session: Option<Session>,
    pub credential: Option<Credential>,
    pub settings: Option<crate::store::Settings>,
    /// A typed password, and the key it belongs under.
    pub password: Option<(String, Zeroizing<String>)>,
}

/// What still has to be written when the vault locks.
#[derive(Default)]
struct Pending {
    draft: Option<Draft>,
    /// The last attempt to save failed.
    unsaved: bool,
    /// A new auto-lock time was saved, but isn't in the log yet.
    log_minutes: bool,
}

pub struct Vault {
    pending: Pending,
    dir: PathBuf,
    /// Encrypts the file. Without passkeys it is the password's key.
    key: Key,
    pw: PwKey,
    passkeys: Option<Passkeys>,
    store: Store,
    secrets: BTreeMap<String, String>,
    auto_lock_minutes: u32,
    lock_with_windows: bool,
    other: Extra,
}

impl Drop for Vault {
    fn drop(&mut self) {
        for v in self.secrets.values_mut() {
            v.zeroize();
        }
        self.secrets.clear();
        self.store = Store::default();
    }
}

impl Vault {
    /// Create a new vault (fails if one exists). With `migrate`, imports the
    /// legacy sessions.json and moves passwords out of Credential Manager.
    pub fn create(dir: &Path, password: &str, kdf: KdfParams, migrate: bool) -> Result<Vault> {
        Self::create_under(dir, password, kdf, migrate, rustremote::policy::get().no_saved_passwords)
    }

    /// With `no_saved`, passwords stay where the earlier version put them.
    fn create_under(dir: &Path, password: &str, kdf: KdfParams, migrate: bool, no_saved: bool) -> Result<Vault> {
        check_new_password(password)?;
        kdf.validate().map_err(|e| anyhow!("{e}"))?;
        if vault_exists(dir) {
            bail!("A vault already exists in {}", dir.display());
        }
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let mut salt = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut salt);
        let key = derive_key(password, &salt, kdf)?;
        let mut v = Vault { pending: Pending::default(), dir: dir.to_path_buf(), pw: PwKey { salt, kdf, public: public_half(&key) }, key, passkeys: None, store: Store::default(), secrets: BTreeMap::new(), auto_lock_minutes: DEFAULT_AUTO_LOCK_MINUTES, lock_with_windows: true, other: Extra::new() };

        let legacy = legacy_path(dir);
        let migrating = migrate && legacy.exists();
        if migrating {
            let text = fs::read_to_string(&legacy).with_context(|| format!("reading {}", legacy.display()))?;
            v.store = serde_json::from_str(&text).with_context(|| format!("parsing {}", legacy.display()))?;
            let sessions = v.store.sessions.iter().map(|s| crate::secrets::session_key(&s.id));
            let credentials = v.store.credentials.iter().map(|c| crate::secrets::credential_key(&c.id));
            for k in sessions.chain(credentials).filter(|_| !no_saved) {
                if let Some(p) = crate::secrets::cm_get(&k) {
                    v.secrets.insert(k, p);
                }
            }
        }
        v.save()?;
        if migrating {
            // Only after the vault is safely on disk and decryptable.
            let bytes = fs::read(vault_path(dir))?;
            let pr = parse(&bytes).map_err(|e| anyhow!("{e}"))?;
            decrypt(&v.key, &pr).map_err(|e| anyhow!("verifying new vault: {e}"))?;
            for k in v.secrets.keys() {
                if crate::secrets::cm_delete(k).is_err() {
                    crate::audit::log_in(dir, "password.left_behind", &crate::secrets::audit_key(k));
                }
            }
            let mut migrated = legacy.clone().into_os_string();
            migrated.push(".migrated");
            fs::rename(&legacy, PathBuf::from(migrated)).context("renaming sessions.json")?;
        }
        Ok(v)
    }

    pub fn open(dir: &Path, password: &str) -> Result<Vault, OpenError> {
        let bytes = fs::read(vault_path(dir)).map_err(|e| OpenError::Io(e.to_string()))?;
        if bytes.starts_with(MAGIC2) {
            let p = parse2(&bytes)?;
            let key = open2(&p, password, None)?;
            return Self::finish2(dir, key, &p);
        }
        let pr = parse(&bytes)?;
        let key = derive_key(password, &pr.salt, pr.kdf).map_err(|e| OpenError::Io(e.to_string()))?;
        Self::finish(dir, key, &pr)
    }

    /// Silent unlock using the DPAPI-wrapped key.
    pub fn open_windows(dir: &Path) -> Result<Vault, OpenError> {
        drop_unlock_file(dir, rustremote::policy::get().no_windows_unlock);
        if !windows_unlock_available(dir) {
            return Err(OpenError::Io("not turned on".into()));
        }
        let wrapped = fs::read(dpapi_path(dir)).map_err(|e| OpenError::Io(e.to_string()))?;
        let raw = dpapi_unprotect(&wrapped).map_err(|e| OpenError::Io(e.to_string()))?;
        let mut key: Key = Zeroizing::new([0u8; 32]);
        if raw.len() != 32 {
            return Err(OpenError::Corrupt("bad Windows-unlock file"));
        }
        key.copy_from_slice(&raw);
        let bytes = fs::read(vault_path(dir)).map_err(|e| OpenError::Io(e.to_string()))?;
        if bytes.starts_with(MAGIC2) {
            return Self::finish2(dir, key, &parse2(&bytes)?);
        }
        let pr = parse(&bytes)?;
        Self::finish(dir, key, &pr)
    }

    fn finish(dir: &Path, key: Key, pr: &Parsed) -> Result<Vault, OpenError> {
        let plain = decrypt(&key, pr)?;
        let p: PayloadOwned = serde_json::from_slice(&plain).map_err(unreadable)?;
        drop_unlock_file(dir, rustremote::policy::get().no_windows_unlock);
        Ok(Vault { pending: Pending::default(), dir: dir.to_path_buf(), pw: PwKey { salt: pr.salt, kdf: pr.kdf, public: public_half(&key) }, key, passkeys: None, store: p.store, secrets: p.secrets, auto_lock_minutes: p.auto_lock_minutes, lock_with_windows: p.lock_with_windows, other: p.other })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }
    /// Only for tests; those of the app are a crate of their own. Use `save_store`.
    #[doc(hidden)]
    pub fn store_mut(&mut self) -> &mut Store {
        &mut self.store
    }
    pub fn get_secret(&self, key: &str) -> Option<String> {
        self.secrets.get(key).cloned()
    }
    pub fn has_secret(&self, key: &str) -> bool {
        self.secrets.contains_key(key)
    }
    /// Updates memory only; call `save()` to persist.
    pub fn set_secret(&mut self, key: &str, value: &str) {
        if let Some(old) = self.secrets.insert(key.to_string(), value.to_string()) {
            let mut old = old;
            old.zeroize();
        }
    }
    pub fn delete_secret(&mut self, key: &str) {
        if let Some(mut old) = self.secrets.remove(key) {
            old.zeroize();
        }
    }
    /// Stores (or with None removes) a password and saves. If saving fails,
    /// everything is as it was.
    pub fn save_secret(&mut self, key: &str, value: Option<&str>) -> Result<()> {
        if value.is_none() && !self.has_secret(key) {
            return Ok(());
        }
        let old = self.get_secret(key).map(Zeroizing::new);
        let put = |v: &mut Self, value: Option<&str>| match value {
            Some(p) => v.set_secret(key, p),
            None => v.delete_secret(key),
        };
        put(self, value);
        let r = self.save();
        if r.is_err() {
            put(self, old.as_ref().map(|o| o.as_str()));
        }
        r
    }
    pub fn auto_lock_minutes(&self) -> u32 {
        rustremote::policy::get().auto_lock(self.auto_lock_minutes)
    }
    pub fn set_auto_lock_minutes(&mut self, m: u32) -> Result<()> {
        let old = std::mem::replace(&mut self.auto_lock_minutes, m);
        let r = self.save();
        match r {
            Ok(()) => self.pending.log_minutes = true,
            Err(_) => self.auto_lock_minutes = old,
        }
        r
    }
    /// Logs the auto-lock time once somebody is done dragging, if a new one was
    /// saved.
    pub fn log_auto_lock(&mut self) {
        if std::mem::take(&mut self.pending.log_minutes) {
            crate::audit::log_in(&self.dir, "vault.auto_lock", &format!("minutes={}", self.auto_lock_minutes));
        }
    }
    /// Lock the vault whenever Windows is locked.
    pub fn lock_with_windows(&self) -> bool {
        self.lock_with_windows || rustremote::policy::get().lock_with_windows
    }
    pub fn set_lock_with_windows(&mut self, on: bool) -> Result<()> {
        let old = std::mem::replace(&mut self.lock_with_windows, on);
        let r = self.save();
        match r {
            Ok(()) => crate::audit::log_in(&self.dir, "vault.lock_with_windows", if on { "enabled=yes" } else { "enabled=no" }),
            Err(_) => self.lock_with_windows = old,
        }
        r
    }
    /// The lock is off: the vault opens by itself for this user and stays open.
    pub fn lock_off(&self) -> bool {
        self.windows_unlock_enabled() && self.auto_lock_minutes() == 0 && !self.lock_with_windows()
    }
    /// Turns the lock off or on. The file stays encrypted either way.
    pub fn set_lock_off(&mut self, off: bool) -> Result<()> {
        anyhow::ensure!(!off || lock_off_allowed(), rustremote::policy::MANAGED);
        let before = (self.auto_lock_minutes, self.lock_with_windows);
        let had_key = self.windows_unlock_enabled();
        if off {
            self.set_windows_unlock(true).context("The vault lock is still on")?;
        }
        (self.auto_lock_minutes, self.lock_with_windows) = if off { (0, false) } else { (15, true) };
        if let Err(e) = self.save() {
            (self.auto_lock_minutes, self.lock_with_windows) = before;
            if off && !had_key {
                let _ = self.set_windows_unlock(false);
            }
            return Err(e.context(if off { "The vault lock is still on" } else { "The vault lock is still off" }));
        }
        if !off {
            if let Err(e) = self.turn_off_windows_unlock() {
                if self.windows_unlock_enabled() {
                    (self.auto_lock_minutes, self.lock_with_windows) = before;
                    let _ = self.save();
                    return Err(e.context("The vault lock is still off"));
                }
                return Err(e);
            }
        }
        Ok(())
    }
    /// Is this the master password? (Runs the slow key derivation.)
    pub fn verify(&self, password: &str) -> bool {
        self.change_job().check(password)
    }
    /// Re-encrypts a vault whose key derivation is weaker than today's default.
    pub fn upgrade_kdf(&mut self, password: &str) -> Result<bool> {
        let d = KdfParams::DEFAULT;
        if self.pw.kdf.m_kib >= d.m_kib && self.pw.kdf.t >= d.t {
            return Ok(false);
        }
        let nk = self.change_job().run_with(password, password, d)?;
        self.apply_new_key(nk)?;
        Ok(true)
    }
    pub fn windows_unlock_enabled(&self) -> bool {
        dpapi_path(&self.dir).exists()
    }

    /// Turns unlock with Windows (or the keychain) off at the user's request.
    /// With passkeys the vault also gets a new key, so a copy of the old
    /// unlock file opens nothing saved from now on. (A vault without them
    /// takes its key from the password, which isn't at hand here.)
    pub fn turn_off_windows_unlock(&mut self) -> Result<()> {
        let was_on = self.windows_unlock_enabled();
        self.set_windows_unlock(false)?;
        if was_on && self.passkeys.is_some() {
            let before = self.keys();
            self.commit(before)?;
        }
        Ok(())
    }

    pub fn secrets(&self) -> impl Iterator<Item = (&str, &str)> {
        self.secrets.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// Replaces the contents (not the settings) in one write. If that fails,
    /// everything is as it was.
    pub fn replace(&mut self, sessions: Vec<Session>, credentials: Vec<Credential>, folders: Vec<Folder>, secrets: BTreeMap<String, String>) -> Result<()> {
        let mut old = (std::mem::replace(&mut self.store.sessions, sessions), std::mem::replace(&mut self.store.credentials, credentials), std::mem::replace(&mut self.secrets, secrets), std::mem::replace(&mut self.store.folders, folders));
        let r = self.save();
        if r.is_err() {
            (self.store.sessions, self.store.credentials, self.store.folders) = (old.0, old.1, old.3);
            std::mem::swap(&mut self.secrets, &mut old.2);
        }
        old.2.values_mut().for_each(Zeroize::zeroize);
        r
    }

    /// Replaces the sessions, credentials and settings, and saves.
    pub fn save_store(&mut self, store: Store) -> Result<()> {
        self.store = store;
        self.pending.draft = None; // it may be about something just deleted
        let r = self.save();
        self.pending.unsaved = r.is_err();
        r
    }

    /// What to save if the vault locks now.
    pub fn set_draft(&mut self, draft: Option<Draft>) {
        self.pending.draft = draft;
    }

    /// Puts the draft in place. Returns the key of a password that was in it.
    fn apply_draft(&mut self, d: Draft, no_saved: bool) -> Option<String> {
        if let Some(s) = d.session {
            match self.store.sessions.iter_mut().find(|x| x.id == s.id) {
                Some(old) => *old = s,
                None => self.store.sessions.push(s),
            }
        }
        if let Some(c) = d.credential {
            match self.store.credentials.iter_mut().find(|x| x.id == c.id) {
                Some(old) => *old = c,
                None => self.store.credentials.push(c),
            }
        }
        if let Some(s) = d.settings {
            self.store.settings = s;
        }
        let (key, password) = d.password.filter(|_| !no_saved)?;
        self.set_secret(&key, &password);
        Some(key)
    }

    /// Atomically persist (fresh nonce each time); keeps one `.bak`.
    pub fn save(&self) -> Result<()> {
        write_sealed(&self.dir, &self.seal()?)
    }

    /// The whole vault, encrypted.
    fn seal(&self) -> Result<Vec<u8>> {
        let payload = PayloadRef { store: &self.store, secrets: self.secrets().collect(), other: &self.other, auto_lock_minutes: self.auto_lock_minutes, lock_with_windows: self.lock_with_windows, passkeys: self.passkeys.clone().map(|mut k| {
            k.password = PasswordSlot::new(&self.pw, &self.pw.public[..]);
            k
        }) };
        let plain = secret_json(&payload)?;
        match &self.passkeys {
            Some(k) => self.encrypt2(k, &plain),
            None => encrypt(MAGIC, &self.key, self.pw.kdf, &self.pw.salt, &plain),
        }
    }

    /// Consume the vault, wiping key and data from memory.
    #[allow(dead_code)]
    pub fn lock(self) {
        drop(self);
    }

    pub fn change_job(&self) -> ChangeJob {
        ChangeJob { old: self.pw.clone() }
    }

    pub fn apply_new_key(&mut self, nk: NewKey) -> Result<()> {
        let before = self.keys();
        self.pw = PwKey::of(&nk);
        if self.passkeys.is_none() {
            self.key = nk.key;
        }
        self.commit(before)
    }

    /// Synchronous password change (runs Argon2 twice; prefer ChangeJob in UI).
    #[allow(dead_code)]
    pub fn change_password(&mut self, old: &str, new: &str) -> Result<()> {
        let nk = self.change_job().run(old, new)?;
        self.apply_new_key(nk)
    }

    pub fn set_windows_unlock(&mut self, on: bool) -> Result<()> {
        let path = dpapi_path(&self.dir);
        if on {
            anyhow::ensure!(!rustremote::policy::get().no_windows_unlock, rustremote::policy::MANAGED);
            anyhow::ensure!(!self.passkey_required(), "Turn off \"Require the passkey\" first.");
            let wrapped = dpapi_protect(&self.key[..])?;
            // Written aside and renamed: a crash must leave the old file or
            // the new one, and never half of either.
            let tmp = self.dir.join(format!("{VAULT_FILE}.{DPAPI_SUFFIX}.tmp"));
            let old = fs::read(&path).ok();
            let written = write_private(&tmp, &wrapped).and_then(|()| fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display())));
            if let Err(e) = written {
                let _ = fs::remove_file(&tmp);
                dpapi_forget_blob(&wrapped);
                return Err(e);
            }
            sync_dir(&self.dir);
            if let Some(old) = old {
                dpapi_forget_blob(&old);
            }
        } else if path.exists() {
            let old = fs::read(&path);
            fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
            if let Ok(old) = old {
                dpapi_forget_blob(&old);
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- global handle

fn write_sealed(dir: &Path, bytes: &[u8]) -> Result<()> {
    WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    fs::create_dir_all(dir)?;
    let path = vault_path(dir);
    let tmp = dir.join(format!("{VAULT_FILE}.tmp"));
    write_private(&tmp, bytes)?;
    if path.exists() {
        let bak = bak_path(dir);
        let _ = fs::copy(&path, &bak);
        make_private(&bak);
    }
    fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    sync_dir(dir);
    Ok(())
}

static GLOBAL: Mutex<Option<Vault>> = Mutex::new(None);

pub fn guard() -> std::sync::MutexGuard<'static, Option<Vault>> {
    GLOBAL.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn install(v: Vault) {
    *guard() = Some(v);
}

/// `lock_in`, for tests.
#[doc(hidden)]
pub fn lock() -> Result<()> {
    lock_in(&mut guard())
}

/// Drops the unlocked vault (key + decrypted data wiped). An edit that was not
/// saved yet is saved; an error means it was lost. Everything decrypted is gone before
/// the disk is touched, so a slow disk doesn't keep the vault open.
pub fn lock_in(g: &mut Option<Vault>) -> Result<()> {
    let Some(mut v) = g.take() else { return Ok(()) };
    v.log_auto_lock();
    let draft = v.pending.draft.take();
    if draft.is_none() && !v.pending.unsaved {
        return Ok(());
    }
    let settings = draft.as_ref().is_some_and(|d| d.settings.is_some());
    let password = draft.and_then(|d| v.apply_draft(d, rustremote::policy::get().no_saved_passwords));
    let (sealed, dir) = (v.seal(), v.dir.clone());
    drop(v);
    write_sealed(&dir, &sealed?)?;
    if settings {
        crate::audit::log_in(&dir, "settings.saved", "");
    }
    if let Some(key) = password {
        crate::audit::log_in(&dir, "password.saved", &crate::secrets::audit_key(&key));
    }
    Ok(())
}

pub fn is_unlocked() -> bool {
    guard().is_some()
}

/// Run `f` against the unlocked vault; None when locked.
pub fn with<R>(f: impl FnOnce(&mut Vault) -> R) -> Option<R> {
    guard().as_mut().map(f)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };

    fn tmpdir(tag: &str) -> PathBuf {
        let mut b = [0u8; 6];
        rand::thread_rng().fill_bytes(&mut b);
        let d = std::env::temp_dir().join(format!("rrv-test-{tag}-{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(not(any(windows, target_os = "ios")))]
    #[test]
    fn keychain_wrapping_needs_both_halves() {
        let (kek, id) = ([7u8; 32], [1u8; WRAP_ID]);
        let blob = wrap_with(&kek, &id, b"vault key").unwrap();
        assert_eq!(&unwrap_with(&kek, &blob).unwrap()[..], b"vault key");
        assert!(unwrap_with(&[8u8; 32], &blob).is_err());
        let mut other_id = blob.clone();
        other_id[0] ^= 1;
        assert!(unwrap_with(&kek, &other_id).is_err());
        assert!(unwrap_with(&kek, &blob[..20]).is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_errors_say_what_to_do() {
        use security_framework::base::Error;
        let say = |code| keychain_error(keyring::macos::decode_error(Error::from_code(code))).to_string();
        assert!(say(-25308).contains("over SSH"));
        assert!(say(-128).contains("click Allow"));
        assert!(say(-25293).contains("older login password"));
        assert!(say(-25307).contains("no login keychain") && say(-25294).contains("no login keychain"));
        assert!(say(-25300).contains("isn't in your login keychain"));
        assert!(say(-50).starts_with("The login keychain gave an error: "));
    }

    /// With a keychain that can't be used, "No lock" changes nothing. Set HOME
    /// to an empty folder, or one with a locked throwaway keychain: never to a
    /// real one, or this would add a key to that person's keychain.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn no_lock_without_a_keychain() {
        assert!(std::env::var("HOME").unwrap().contains("rr-home"), "not with a real home folder");
        let d = tmpdir("nokeychain");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let before = (v.auto_lock_minutes(), v.lock_with_windows(), fs::read(vault_path(&d)).unwrap());
        println!("{:#}", v.set_lock_off(true).unwrap_err());
        assert_eq!((v.auto_lock_minutes(), v.lock_with_windows(), fs::read(vault_path(&d)).unwrap()), before);
        assert!(!v.lock_off() && !v.windows_unlock_enabled());
        assert!(Vault::open_windows(&d).is_err() && Vault::open(&d, "correct horse battery").is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    /// Turning the lock off or on either works or changes nothing.
    #[cfg(windows)]
    #[test]
    fn a_failed_lock_change_leaves_the_lock_as_it_was() {
        let d = tmpdir("offfail");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        // A folder where a temporary file goes makes writing it fail.
        for block in [format!("{VAULT_FILE}.{DPAPI_SUFFIX}.tmp"), format!("{VAULT_FILE}.tmp")].map(|f| d.join(f)) {
            fs::create_dir(&block).unwrap();
            let e = format!("{:#}", v.set_lock_off(true).unwrap_err());
            assert!(e.starts_with("The vault lock is still on: "), "{e}");
            assert!(!v.lock_off() && !v.windows_unlock_enabled() && v.auto_lock_minutes() == 15 && v.lock_with_windows());
            fs::remove_dir(&block).unwrap();
        }
        v.set_lock_off(true).unwrap();
        fs::create_dir(d.join(format!("{VAULT_FILE}.tmp"))).unwrap();
        let e = format!("{:#}", v.set_lock_off(false).unwrap_err());
        assert!(e.starts_with("The vault lock is still off: "), "{e}");
        assert!(v.lock_off() && Vault::open_windows(&d).is_ok_and(|v| v.lock_off()));
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn the_lock_can_be_turned_off_and_on() {
        let d = tmpdir("off");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.set_secret("session:a", "pw1");
        assert!(!v.lock_off());
        v.set_lock_off(true).unwrap();
        assert!(v.lock_off());
        drop(v);
        // Still encrypted, and it opens without a password.
        let bytes = fs::read(vault_path(&d)).unwrap();
        assert!(!bytes.windows(3).any(|w| w == b"pw1"));
        let mut v = Vault::open_windows(&d).unwrap();
        assert!(v.lock_off());
        v.set_lock_off(false).unwrap();
        assert!(!v.lock_off() && v.auto_lock_minutes() == 15 && v.lock_with_windows());
        drop(v);
        assert!(Vault::open_windows(&d).is_err());
        assert!(Vault::open(&d, "correct horse battery").is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn roundtrip() {
        let d = tmpdir("rt");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.set_secret("session:a", "pw1");
        v.store_mut().settings.freerdp_path = "x".into();
        v.save().unwrap();
        drop(v);
        let v = Vault::open(&d, "correct horse battery").unwrap();
        assert_eq!(v.get_secret("session:a").as_deref(), Some("pw1"));
        assert_eq!(v.store().settings.freerdp_path, "x");
        assert_eq!(v.auto_lock_minutes(), 15);
        assert!(Vault::create(&d, "another pass", FAST, false).is_err());
        assert!(Vault::create(&tmpdir("short"), "short", FAST, false).is_err());
    }

    /// Stands in for Windows Hello: the secret depends on the key and the challenge.
    fn fake(key: u8, challenge: &[u8; 32]) -> crate::passkey::Created {
        crate::passkey::Created { id: vec![key; 40], secret: recovery_key(&hex(&[&[key], &challenge[..]].concat())) }
    }
    fn ask(key: u8) -> impl FnOnce(&[u8; 32], &[&[u8]]) -> Result<(usize, Key)> {
        move |c, ids| {
            let f = fake(key, c);
            Ok((ids.iter().position(|i| *i == &f.id[..]).context("not offered")?, f.secret))
        }
    }

    fn prove(d: &Path, key: u8) -> Proof {
        Vault::prove_passkey(d, ask(key)).unwrap()
    }

    #[test]
    fn requiring_needs_a_passkey_that_works_here() {
        let pw = "correct horse battery";
        let d = tmpdir("prove");
        let mut v = Vault::create(&d, pw, FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        // A stand-in passkey that fails, or that isn't this vault's: no proof.
        assert!(Vault::prove_passkey(&d, |_, _| bail!("no")).is_err());
        assert!(Vault::prove_passkey(&d, ask(9)).is_err());
        // A proof from before the latest change is no proof.
        let stale = prove(&d, 1);
        v.add_passkey("Two", &c, &fake(2, &c)).unwrap();
        assert!(v.require_passkey(Some((&new_recovery_code(), &stale))).is_err());
        // Only a passkey of another kind of computer.
        v.passkeys.as_mut().unwrap().slots.iter_mut().for_each(|s| s.kind = "elsewhere".into());
        v.save().unwrap();
        assert!(!v.has_local_passkey());
        assert!(v.require_passkey(Some((&new_recovery_code(), &Proof(v.key.clone())))).is_err());
        assert!(!v.passkey_required() && Vault::open(&d, pw).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn removing_the_last_local_passkey_stops_requiring_one() {
        let pw = "correct horse battery";
        let d = tmpdir("lastlocal");
        let mut v = Vault::create(&d, pw, FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("Here", &c, &fake(1, &c)).unwrap();
        v.add_passkey("Other computer", &c, &fake(2, &c)).unwrap();
        v.passkeys.as_mut().unwrap().slots[1].kind = "elsewhere".into();
        v.save().unwrap();
        assert!(v.is_last_local_passkey(0) && !v.is_last_local_passkey(1));
        v.require_passkey(Some((&new_recovery_code(), &prove(&d, 1)))).unwrap();
        v.remove_passkey(0).unwrap();
        assert!(!v.passkey_required() && Vault::open(&d, pw).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_lost_password_is_replaced_after_using_a_passkey() {
        let (old, new) = ("correct horse battery", "another fine password");
        let d = tmpdir("reset");
        let mut v = Vault::create(&d, old, FAST, false).unwrap();
        v.set_secret("session:a", "pw1");
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        let second = new_recovery_code();
        v.require_passkey(Some((&second, &prove(&d, 1)))).unwrap();
        let mut v = Vault::open_passkey(&d, ask(1)).unwrap();
        v.reset_password(derive_new(new, FAST).unwrap(), &prove(&d, 1)).unwrap();
        assert!(v.verify(new) && !v.verify(old));
        assert!(Vault::open_recovery(&d, old, &second).is_err());
        assert_eq!(Vault::open_recovery(&d, new, &second).unwrap().get_secret("session:a").as_deref(), Some("pw1"));
        assert!(Vault::open_passkey(&d, ask(1)).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_copied_vault_that_requires_a_passkey_imports_with_both_secrets() {
        let pw = "correct horse battery";
        let d = tmpdir("copyreq");
        let mut v = Vault::create(&d, pw, FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        let code = new_recovery_code();
        v.require_passkey(Some((&code, &prove(&d, 1)))).unwrap();
        let bytes = fs::read(vault_path(&d)).unwrap();
        assert!(open_export(&bytes, pw, Some(&code)).is_ok());
        assert_eq!(open_export(&bytes, pw, None).err().unwrap().to_string(), NEEDS_CODE);
        assert!(open_export(&bytes, "another fine password", Some(&code)).is_err());
        assert!(open_export(&bytes, pw, Some(&new_recovery_code())).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    /// On a Mac this would write to the real keychain.
    #[cfg(windows)]
    #[test]
    fn turning_unlock_off_changes_the_key_when_there_are_passkeys() {
        let d = tmpdir("offkey");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        for lock_off in [false, true] {
            if lock_off {
                v.set_lock_off(true).unwrap();
            } else {
                v.set_windows_unlock(true).unwrap();
            }
            let kept = v.key.clone();
            if lock_off {
                v.set_lock_off(false).unwrap();
            } else {
                v.turn_off_windows_unlock().unwrap();
            }
            for file in [vault_path(&d), bak_path(&d)] {
                assert!(parse2(&fs::read(file).unwrap()).unwrap().decrypt(&kept).is_err());
            }
            assert!(Vault::open_passkey(&d, ask(1)).is_ok());
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn passkeys_from_optional_to_required_and_back() {
        let pw = "correct horse battery";
        let d = tmpdir("pk");
        let mut v = Vault::create(&d, pw, FAST, false).unwrap();
        v.set_secret("session:a", "pw1");
        v.save().unwrap();
        let old_file = fs::read(vault_path(&d)).unwrap();
        assert_eq!(methods(&d), Methods { password: true, passkey: false });

        // Optional: either one opens it.
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        assert_eq!(v.passkey_challenge(), c);
        v.add_passkey("Two", &c, &fake(2, &c)).unwrap();
        assert!(v.verify(pw) && !v.verify("wrong horse!"));
        for k in [1, 2] {
            assert_eq!(Vault::open_passkey(&d, ask(k)).unwrap().get_secret("session:a").as_deref(), Some("pw1"));
        }
        assert!(Vault::open_passkey(&d, ask(3)).is_err());
        assert!(Vault::open(&d, pw).is_ok() && matches!(Vault::open(&d, "wrong horse!"), Err(OpenError::BadPassword)));

        // Required: the password alone opens neither the file nor its backup.
        let code = new_recovery_code();
        v.require_passkey(Some((&code, &prove(&d, 2)))).unwrap();
        assert!(!methods(&d).password);
        assert!(matches!(Vault::open(&d, pw), Err(OpenError::NeedsPasskey)));
        assert_eq!(fs::read(bak_path(&d)).unwrap(), fs::read(vault_path(&d)).unwrap());
        assert_ne!(fs::read(bak_path(&d)).unwrap(), old_file);
        assert!(v.set_windows_unlock(true).is_err() && !windows_unlock_available(&d));
        assert!(open_export(&fs::read(vault_path(&d)).unwrap(), pw, None).err().unwrap().to_string().contains("passkey"));
        assert!(Vault::open_passkey(&d, ask(2)).is_ok());
        assert!(Vault::open_recovery(&d, pw, &code.to_lowercase().replace('-', " ")).is_ok());
        assert!(Vault::open_recovery(&d, pw, &new_recovery_code()).is_err(), "the password with a wrong code");
        assert!(Vault::open_recovery(&d, "wrong horse!", &code).is_err(), "the code without the password");

        // A new password keeps passkeys and code working.
        v.change_password(pw, "another fine password").unwrap();
        assert!(Vault::open_recovery(&d, pw, &code).is_err());
        assert!(Vault::open_recovery(&d, "another fine password", &code).is_ok());
        let mut v = Vault::open_passkey(&d, ask(1)).unwrap();
        assert!(v.verify("another fine password"));

        // A removed passkey is out; without any, the password is enough again.
        v.remove_passkey(0).unwrap();
        assert!(Vault::open_passkey(&d, ask(1)).is_err() && Vault::open_passkey(&d, ask(2)).is_ok());
        v.remove_passkey(0).unwrap();
        assert!(!v.passkey_required() && methods(&d).password);
        assert!(v.require_passkey(Some((&code, &Proof(v.key.clone())))).is_err(), "there is none to require");
        assert_eq!(Vault::open(&d, "another fine password").unwrap().get_secret("session:a").as_deref(), Some("pw1"));
        let _ = fs::remove_dir_all(&d);
    }

    /// Someone with an old copy of the file, and everything that opened it.
    #[test]
    fn old_copies_do_not_open_newer_vaults() {
        let (first, second) = ("correct horse battery", "another fine password");
        let d = tmpdir("pkold");
        let mut v = Vault::create(&d, first, FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        v.add_passkey("Two", &c, &fake(2, &c)).unwrap();
        let mut change = |what: &str, f: &dyn Fn(&mut Vault) -> Result<()>| {
            let old = Vault::open(&d, first).or_else(|_| Vault::open(&d, second)).unwrap();
            f(&mut v).unwrap();
            for file in [vault_path(&d), bak_path(&d)] {
                let bytes = fs::read(file).unwrap();
                let new = parse2(&bytes).unwrap();
                assert!(new.decrypt(&old.key).is_err(), "{what}: the old vault key");
                let k = old.passkeys.as_ref().unwrap();
                let known = [old.pw.public.clone(), unhex32(&k.recovery).unwrap(), unhex32(&k.slots[0].public).unwrap()];
                for secret in &known {
                    for s in &new.header.passkeys {
                        assert!(unseal_key(secret, "passkey", &unhex(&s.wrapped).unwrap()).is_none(), "{what}");
                    }
                    if let Some(s) = &new.header.password {
                        assert!(unseal_key(secret, "password", &s.data().unwrap()).is_none(), "{what}");
                    }
                }
            }
        };
        change("password", &|v| v.change_password(first, second));
        change("removed passkey", &|v| v.remove_passkey(0));
        change("required", &|v| v.require_passkey(Some((&new_recovery_code(), &prove(&d, 2)))));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_undone() {
        let d = tmpdir("pkfail");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        // A folder where the temporary file should go makes saving fail.
        let block = d.join(format!("{VAULT_FILE}.tmp"));
        fs::create_dir(&block).unwrap();
        assert!(v.change_password("correct horse battery", "another fine password").is_err());
        assert!(v.remove_passkey(0).is_err());
        assert!(v.verify("correct horse battery") && v.passkeys().len() == 1);
        fs::remove_dir(&block).unwrap();
        v.save().unwrap();
        assert!(Vault::open(&d, "correct horse battery").is_ok() && Vault::open_passkey(&d, ask(1)).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn lock_settings_are_logged_only_when_saved() {
        let d = tmpdir("locklog");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let logged = || -> Vec<String> { crate::audit::read(&d).0.iter().filter(|e| e.event.contains("lock_with") || e.event.contains("auto_lock")).map(|e| e.detail.clone()).collect() };
        let block = d.join(format!("{VAULT_FILE}.tmp"));
        fs::create_dir(&block).unwrap();
        assert!(v.set_auto_lock_minutes(60).is_err() && v.set_lock_with_windows(false).is_err());
        v.log_auto_lock();
        assert!(logged().is_empty(), "{:?}", logged());
        assert_eq!((v.auto_lock_minutes, v.lock_with_windows), (DEFAULT_AUTO_LOCK_MINUTES, true), "as in the file");
        fs::remove_dir(&block).unwrap();
        for m in 5..9 {
            v.set_auto_lock_minutes(m).unwrap(); // dragging
        }
        v.log_auto_lock();
        v.log_auto_lock();
        v.set_lock_with_windows(false).unwrap();
        assert_eq!(logged(), ["minutes=8", "enabled=no"]);
        v.set_auto_lock_minutes(3).unwrap();
        lock_in(&mut Some(v)).unwrap(); // while still dragging
        assert_eq!(logged().last().unwrap(), "minutes=3");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_password_that_cannot_be_saved_or_removed_is_as_before() {
        let d = tmpdir("secret");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.save_secret("session:a", Some("one")).unwrap();
        let block = d.join(format!("{VAULT_FILE}.tmp"));
        fs::create_dir(&block).unwrap();
        assert!(v.save_secret("session:a", None).is_err());
        assert!(v.save_secret("session:a", Some("two")).is_err());
        assert!(v.save_secret("session:b", Some("new")).is_err());
        assert_eq!((v.get_secret("session:a").as_deref(), v.has_secret("session:b")), (Some("one"), false));
        assert!(v.save_secret("session:b", None).is_ok(), "nothing to remove");
        fs::remove_dir(&block).unwrap();
        v.save_secret("session:a", None).unwrap();
        assert!(!Vault::open(&d, "correct horse battery").unwrap().has_secret("session:a"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn locking_saves_the_edit_that_was_open() {
        let d = tmpdir("draft");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let old = Session { name: "a".into(), host: "old".into(), ..Session::default() };
        v.save_store(Store { sessions: vec![old.clone()], ..Store::default() }).unwrap();
        let key = crate::secrets::session_key(&old.id);
        let draft = |host: &str| Draft { session: Some(Session { host: host.into(), ..old.clone() }), credential: Some(Credential::default()), settings: None, password: Some((key.clone(), Zeroizing::new("typed".into()))) };
        v.set_draft(Some(draft("new")));
        let mut g = Some(v);
        lock_in(&mut g).unwrap();
        assert!(g.is_none());
        let mut v = Vault::open(&d, "correct horse battery").unwrap();
        assert_eq!((v.store().sessions.len(), v.store().sessions[0].host.as_str()), (1, "new"));
        assert_eq!(v.store().credentials.len(), 1);
        assert_eq!(v.get_secret(&key).as_deref(), Some("typed"));

        // Something deleted in the meantime doesn't come back.
        v.set_draft(Some(draft("newer")));
        v.save_store(Store::default()).unwrap();
        let mut g = Some(v);
        lock_in(&mut g).unwrap();
        let mut v = Vault::open(&d, "correct horse battery").unwrap();
        assert!(v.store().sessions.is_empty());

        // The policy against saved passwords counts here too.
        v.delete_secret(&key);
        assert!(v.apply_draft(draft("x"), true).is_none() && !v.has_secret(&key) && v.store().sessions.len() == 1);

        // A disk that fails: locked all the same, and it is said.
        v.set_draft(Some(draft("lost")));
        let block = d.join(format!("{VAULT_FILE}.tmp"));
        fs::create_dir(&block).unwrap();
        let mut g = Some(v);
        assert!(lock_in(&mut g).is_err() && g.is_none());

        // A save that failed is tried once more when the vault locks.
        let mut v = Vault::open(&d, "correct horse battery").unwrap();
        assert!(v.save_store(Store { sessions: vec![old.clone()], ..Store::default() }).is_err());
        fs::remove_dir(&block).unwrap();
        lock_in(&mut Some(v)).unwrap();
        assert_eq!(Vault::open(&d, "correct horse battery").unwrap().store().sessions.len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_changed_passkey_vault_is_refused() {
        let d = tmpdir("pkbad");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        let good = fs::read(vault_path(&d)).unwrap();
        let step = good.len() / 60;
        for i in (0..good.len()).step_by(step) {
            let mut bad = good.clone();
            bad[i] ^= 1;
            fs::write(vault_path(&d), &bad).unwrap();
            assert!(Vault::open(&d, "correct horse battery").is_err() && Vault::open_passkey(&d, ask(1)).is_err(), "changed at {i}");
            fs::write(vault_path(&d), &good[..i]).unwrap();
            assert!(Vault::open(&d, "correct horse battery").is_err(), "cut at {i}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn policy_against_windows_unlock_deletes_the_file() {
        let d = tmpdir("nowin");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        fs::write(dpapi_path(&d), b"wrapped key").unwrap();
        drop_unlock_file(&d, false);
        assert!(dpapi_path(&d).exists());
        drop_unlock_file(&d, true);
        assert!(!dpapi_path(&d).exists());
        // The same while saving a change.
        fs::write(dpapi_path(&d), b"wrapped key").unwrap();
        v.refresh_windows_unlock(true);
        assert!(!dpapi_path(&d).exists());
        let _ = fs::remove_dir_all(&d);
    }

    /// On a Mac this would write to the real keychain.
    #[cfg(windows)]
    #[test]
    fn a_saved_change_is_not_reported_as_failed() {
        let d = tmpdir("saved");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        // A folder where the unlock file should be makes writing it fail.
        fs::create_dir(dpapi_path(&d)).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        v.change_password("correct horse battery", "another fine password").unwrap();
        v.remove_passkey(0).unwrap();
        assert!(Vault::open(&d, "another fine password").unwrap().passkeys().is_empty());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn policy_against_saved_passwords_covers_migration_and_export() {
        let d = tmpdir("nosave");
        let id = format!("zz-test-{}", crate::store::new_id());
        fs::write(legacy_path(&d), format!(r#"{{"sessions":[{{"id":"{id}","name":"srv","host":"h"}}]}}"#)).unwrap();
        let mut v = Vault::create_under(&d, "correct horse battery", FAST, true, true).unwrap();
        assert!(v.secrets.is_empty() && v.store().sessions.len() == 1 && !legacy_exists(&d));
        v.set_secret("session:a", "saved-before");
        let text = |b: Zeroizing<Vec<u8>>| String::from_utf8(b.to_vec()).unwrap();
        assert!(text(v.export_under(true).unwrap()).contains("saved-before"));
        assert!(!text(v.export_under(false).unwrap()).contains("saved-before"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn wrong_password_and_tamper() {
        let d = tmpdir("bad");
        Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        assert!(matches!(Vault::open(&d, "wrong horse!"), Err(OpenError::BadPassword)));
        let p = vault_path(&d);
        let orig = fs::read(&p).unwrap();
        // flip a ciphertext byte, a header byte (salt), and the magic
        for idx in [orig.len() - 1, 20, 0] {
            let mut b = orig.clone();
            b[idx] ^= 1;
            fs::write(&p, &b).unwrap();
            assert!(Vault::open(&d, "correct horse battery").is_err(), "tamper at {idx}");
        }
        // truncated
        fs::write(&p, &orig[..30]).unwrap();
        assert!(Vault::open(&d, "correct horse battery").is_err());
        fs::write(&p, &orig).unwrap();
        assert!(Vault::open(&d, "correct horse battery").is_ok());
    }

    #[test]
    fn nonce_changes_and_backup() {
        let d = tmpdir("nonce");
        let v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let a = fs::read(vault_path(&d)).unwrap();
        v.save().unwrap();
        let b = fs::read(vault_path(&d)).unwrap();
        assert_ne!(a[32..44], b[32..44]);
        assert_eq!(fs::read(bak_path(&d)).unwrap(), a);
    }

    #[test]
    fn change_password_works() {
        let d = tmpdir("chg");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.set_secret("credential:z", "s3");
        assert!(v.change_password("nope nope", "new battery staple 1").is_err());
        v.change_password("correct horse battery", "new battery staple 1").unwrap();
        assert!(Vault::open(&d, "correct horse battery").is_err());
        assert_eq!(Vault::open(&d, "new battery staple 1").unwrap().get_secret("credential:z").as_deref(), Some("s3"));
    }

    #[cfg_attr(not(windows), ignore = "needs an unlocked keychain")]
    #[test]
    fn dpapi_roundtrip_and_unlock() {
        let w = dpapi_protect(b"0123456789abcdef0123456789abcdef").unwrap();
        assert_ne!(&w[..], b"0123456789abcdef0123456789abcdef");
        assert_eq!(&dpapi_unprotect(&w).unwrap()[..], b"0123456789abcdef0123456789abcdef");

        let d = tmpdir("dp");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.set_secret("session:q", "x");
        v.save().unwrap();
        assert!(Vault::open_windows(&d).is_err());
        v.set_windows_unlock(true).unwrap();
        assert!(Vault::open_windows(&d).unwrap().get_secret("session:q").is_some());
        // survives password change
        v.change_password("correct horse battery", "second battery staple").unwrap();
        assert!(Vault::open_windows(&d).is_ok());
        v.set_windows_unlock(false).unwrap();
        assert!(Vault::open_windows(&d).is_err());
    }

    // Versions with a sessions.json only existed on Windows.
    #[cfg(windows)]
    #[test]
    fn migration_from_sessions_json() {
        let d = tmpdir("mig");
        let id = format!("zz-test-{}", crate::store::new_id());
        let cid = format!("zz-test-{}", crate::store::new_id());
        let json = format!(
            r#"{{"sessions":[{{"id":"{id}","name":"srv","host":"h"}}],"credentials":[{{"id":"{cid}","name":"c"}}],"settings":{{}}}}"#
        );
        fs::write(legacy_path(&d), json).unwrap();
        let (sk, ck) = (crate::secrets::session_key(&id), crate::secrets::credential_key(&cid));
        crate::secrets::cm_set(&sk, "sess-pass").unwrap();
        crate::secrets::cm_set(&ck, "cred-pass").unwrap();
        let res = Vault::create(&d, "correct horse battery", FAST, true);
        // cleanup first so a failure never leaves entries behind
        let after = (crate::secrets::cm_get(&sk), crate::secrets::cm_get(&ck));
        let _ = crate::secrets::cm_delete(&sk);
        let _ = crate::secrets::cm_delete(&ck);
        let v = res.unwrap();
        assert!(after.0.is_none() && after.1.is_none(), "CM entries should be deleted");
        assert_eq!(v.get_secret(&sk).as_deref(), Some("sess-pass"));
        assert!(v.has_secret(&sk) && !v.has_secret("session:none"));
        assert_eq!(v.get_secret(&ck).as_deref(), Some("cred-pass"));
        assert_eq!(v.store().sessions[0].name, "srv");
        assert!(!legacy_exists(&d));
        assert!(d.join("sessions.json.migrated").exists());
        let v2 = Vault::open(&d, "correct horse battery").unwrap();
        assert_eq!(v2.get_secret(&sk).as_deref(), Some("sess-pass"));
    }

    #[test]
    fn password_policy() {
        for bad in [
            "short", "aaaaaaaaaaaaaaaaaaa", "abcabcabcabcabcabc", "123456789012345678", "qwertyuiopasdfgh", "Password12345678",
            "MyPassword!!!2026", "RustRemote-Vault1", "Welcome123Welcome",
        ] {
            assert!(check_new_password(bad).is_err(), "{bad}");
        }
        for good in ["correct horse battery", "vK9#qLw2!zRt8&yP", "una frase larga y rara", "tangerine-otter-bicycle"] {
            assert!(check_new_password(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn old_password_opens_nothing_after_a_change() {
        let d = tmpdir("bak");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.save().unwrap();
        v.change_password("correct horse battery", "new battery staple 1").unwrap();
        drop(v);
        assert!(matches!(Vault::open(&d, "correct horse battery"), Err(OpenError::BadPassword)));
        fs::copy(bak_path(&d), vault_path(&d)).unwrap();
        assert!(matches!(Vault::open(&d, "correct horse battery"), Err(OpenError::BadPassword)), "the .bak too");
        assert!(Vault::open(&d, "new battery staple 1").is_ok());
    }

    #[test]
    fn passkey_public_halves_are_not_in_the_readable_part() {
        let d = tmpdir("pub");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        let public = hex(&public_half(&fake(1, &c).secret)[..]);
        let bytes = fs::read(vault_path(&d)).unwrap();
        assert!(!bytes.windows(public.len()).any(|w| w == public.as_bytes()));
        // Still known after opening, so a later change seals for it again.
        let mut v = Vault::open_passkey(&d, ask(1)).unwrap();
        v.change_password("correct horse battery", "another fine password").unwrap();
        assert!(Vault::open_passkey(&d, ask(1)).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn secret_json_is_sized_exactly() {
        let map = BTreeMap::from([("session:a".to_string(), "p\"w\n\u{1}".repeat(500))]);
        let out = secret_json(&map).unwrap();
        assert_eq!((out.len(), &out[..]), (out.capacity(), &serde_json::to_vec(&map).unwrap()[..]));
    }

    #[cfg(windows)]
    #[test]
    fn the_unlock_file_is_replaced_whole() {
        let d = tmpdir("dpatomic");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.set_windows_unlock(true).unwrap();
        // A folder where the temporary file goes: writing fails, the old stays.
        let old = fs::read(dpapi_path(&d)).unwrap();
        fs::create_dir(d.join(format!("{VAULT_FILE}.{DPAPI_SUFFIX}.tmp"))).unwrap();
        assert!(v.set_windows_unlock(true).is_err());
        assert_eq!(fs::read(dpapi_path(&d)).unwrap(), old);
        assert!(Vault::open_windows(&d).is_ok());
        let _ = fs::remove_dir_all(&d);
    }

    // ------------------------------------------------ random and damaged files

    use rand::{rngs::StdRng, Rng, SeedableRng};

    /// Random damage: changed, cut, inserted and repeated bytes.
    fn damage(rng: &mut StdRng, good: &[u8]) -> Vec<u8> {
        let mut b = good.to_vec();
        for _ in 0..rng.gen_range(1..5) {
            let i = rng.gen_range(0..=b.len());
            let j = rng.gen_range(i..=b.len().min(i + 40));
            match rng.gen_range(0..5) {
                0 if i < b.len() => b[i] ^= rng.gen_range(1..=255u8),
                1 => b.truncate(i),
                2 => drop(b.splice(i..i, (0..rng.gen_range(1..40)).map(|_| rng.gen::<u8>()))),
                3 => drop(b.drain(i..j)),
                _ => {
                    let again = b[i..j].to_vec();
                    b.splice(i..i, again);
                }
            }
        }
        b
    }

    /// Damage can ask for a slow key derivation; `validate` is tested by itself.
    fn slow(b: &[u8]) -> bool {
        let at = |o| b.get(o..o + 4).map_or(0, |v: &[u8]| u64::from(u32::from_le_bytes([v[0], v[1], v[2], v[3]])));
        !b.starts_with(MAGIC2) && at(4) <= 1 << 20 && at(8) <= 20 && at(4) * at(8) > 4096
    }

    /// Every way of reading a file. `Ok` from any of them means it opened.
    fn opens(d: &Path, bytes: &[u8], password: &str, passkey: u8) -> bool {
        fs::write(vault_path(d), bytes).unwrap();
        let _ = methods(d);
        let code = "ABCDE-FGHJK-LMNPQ-RSTUV-WXYZ2";
        [Vault::open(d, password).is_ok(), Vault::open_recovery(d, password, code).is_ok(), Vault::open_passkey(d, ask(passkey)).is_ok(), open_export(bytes, password, Some(code)).is_ok()].contains(&true)
    }

    #[test]
    fn damaged_and_random_files_never_panic_or_open() {
        let (pw, wrong) = ("correct horse battery", "another fine password");
        let d = tmpdir("fuzz");
        let mut v = Vault::create(&d, pw, FAST, false).unwrap();
        v.set_secret("session:a", "pw1");
        v.save().unwrap();
        let v1 = fs::read(vault_path(&d)).unwrap();
        let export = seal_export(&v.export_plain(true).unwrap(), pw, FAST).unwrap();
        let c = v.passkey_challenge();
        v.add_passkey("One", &c, &fake(1, &c)).unwrap();
        let v2 = fs::read(vault_path(&d)).unwrap();
        v.require_passkey(Some((&new_recovery_code(), &prove(&d, 1)))).unwrap();
        let required = fs::read(vault_path(&d)).unwrap();

        let mut rng = StdRng::seed_from_u64(0x5eed);
        for good in [&v1, &export, &v2, &required] {
            assert!(!opens(&d, good, wrong, 2), "the wrong password or passkey");
            for n in 0..120 {
                let bad = damage(&mut rng, good);
                if bad != **good && !slow(&bad) {
                    assert!(!opens(&d, &bad, if n % 4 == 0 { wrong } else { pw }, 1), "case {n}");
                }
            }
        }
        for n in 0..300 {
            let magic: &[u8] = [&MAGIC[..], EXPORT_MAGIC, MAGIC2, b""][n % 4];
            let bad = [magic, &(0..rng.gen_range(0..200)).map(|_| rng.gen()).collect::<Vec<u8>>()].concat();
            if !slow(&bad) {
                assert!(!opens(&d, &bad, pw, 1), "random case {n}");
            }
        }
        let _ = fs::remove_dir_all(&d);
    }

    /// A well-formed passkey header with nonsense in its fields.
    #[test]
    fn hostile_headers_never_panic_or_open() {
        let d = tmpdir("hostile");
        let mut rng = StdRng::seed_from_u64(7);
        for n in 0..600 {
            let text = |rng: &mut StdRng| match rng.gen_range(0..4) {
                0 => String::new(),
                1 => "zz\u{e9}".into(),
                2 => "a".repeat(rng.gen_range(0..70)),
                _ => hex(&(0..rng.gen_range(0..110)).map(|_| rng.gen()).collect::<Vec<u8>>()),
            };
            let number = |rng: &mut StdRng| [0, 1, 8, 64, 17, u32::MAX][rng.gen_range(0..6)];
            let slot = |rng: &mut StdRng| PasswordSlot { m_kib: number(rng), t: [0, 1, 21, u32::MAX][rng.gen_range(0..4)], p: number(rng), salt: if rng.gen() { "00".repeat(16) } else { text(rng) }, wrapped: text(rng) };
            let header = Header2 {
                challenge: if rng.gen() { "11".repeat(32) } else { text(&mut rng) },
                passkeys: (0..rng.gen_range(0..3)).map(|_| PasskeySlot { kind: crate::passkey::KIND.into(), name: text(&mut rng), id: if rng.gen() { "01".repeat(40) } else { text(&mut rng) }, public: text(&mut rng), wrapped: text(&mut rng) }).collect(),
                password: rng.gen::<bool>().then(|| slot(&mut rng)),
                recovery: rng.gen::<bool>().then(|| slot(&mut rng)),
            };
            let json = serde_json::to_vec(&header).unwrap();
            let tail: Vec<u8> = (0..rng.gen_range(0..80)).map(|_| rng.gen()).collect();
            let bytes = [&MAGIC2[..], &(json.len() as u32).to_le_bytes(), &json, &tail].concat();
            assert!(!opens(&d, &bytes, "correct horse battery", 1), "case {n}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn absurd_key_derivation_is_refused() {
        for (m_kib, t, p) in [(u32::MAX, 1, 1), (64, u32::MAX, 1), (64, 1, 0), (64, 0, 1), (7, 1, 1), (1024 * 1024 + 1, 1, 1), (1024, 1, 17)] {
            assert!(KdfParams { m_kib, t, p }.validate().is_err(), "{m_kib} {t} {p}");
        }
    }

    #[test]
    fn weak_key_derivation_is_upgraded() {
        let d = tmpdir("kdf");
        let mut v = Vault::create(&d, "correct horse battery", FAST, false).unwrap();
        v.set_secret("session:a", "pw1");
        v.save().unwrap();
        assert!(v.verify("correct horse battery") && !v.verify("wrong horse battery"));
        assert!(v.upgrade_kdf("correct horse battery").unwrap());
        assert!(!v.upgrade_kdf("correct horse battery").unwrap());
        drop(v);
        let v = Vault::open(&d, "correct horse battery").unwrap();
        assert_eq!(v.pw.kdf, KdfParams::DEFAULT);
        assert_eq!(v.get_secret("session:a").as_deref(), Some("pw1"));
    }
}

#[cfg(test)]
#[path = "vault_more_tests.rs"]
mod more_tests;
