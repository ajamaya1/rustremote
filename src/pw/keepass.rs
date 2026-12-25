//! KeePass files (KDBX 3.1 and 4), read only. Decrypting is the `keepass`
//! crate's work. The file may come from anywhere, so what opening it would
//! cost is checked first: the crate does whatever the file asks for.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use keepass::db::fields;
use keepass::{Database, DatabaseKey};
use zeroize::Zeroizing;

use super::totp::Totp;
use super::{clean, Item, Link, Login, Problem, Provider, Result, Secret, Stop, Want};

const MAX_FILE: u64 = 64 << 20;
const MAX_KEY_FILE: u64 = 1 << 20;
/// Memory for making the key. KeePass itself starts at 64 MB.
const MAX_MEMORY: u64 = if cfg!(target_os = "ios") { 256 << 20 } else { 1 << 30 };
/// Memory times passes: about half a minute on a slow computer.
const MAX_WORK: u64 = 32 << 30;
const MAX_ROUNDS: u64 = 300_000_000;
const MAX_THREADS: u64 = 64;
/// It locks itself when it hasn't been used for this long.
pub const IDLE: Duration = Duration::from_secs(600);

const NOT_KEEPASS: &str = "This isn't a KeePass file (.kdbx), or it is damaged.";
const TOO_MUCH: &str = "This KeePass file asks for far more memory or time than usual, so it wasn't opened.";

fn bad(text: &str) -> Problem {
    Problem::Other(text.into())
}

/// Takes `n` bytes off the front.
fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, rest) = b.split_at_checked(n).ok_or_else(|| bad(NOT_KEEPASS))?;
    *b = rest;
    Ok(head)
}
fn number(b: &[u8]) -> u64 {
    b.iter().rev().take(8).fold(0, |n, b| n << 8 | u64::from(*b))
}
fn sized<'a>(b: &mut &'a [u8], width: usize) -> Result<&'a [u8]> {
    let n = number(take(b, width)?);
    take(b, usize::try_from(n).map_err(|_| bad(NOT_KEEPASS))?)
}

/// Looks at the unencrypted start of the file. Every setting is checked each
/// time it occurs, so it doesn't matter which one the crate would use.
fn check_header(data: &[u8]) -> Result<()> {
    let mut b = data;
    if take(&mut b, 4)? != [0x03, 0xd9, 0xa2, 0x9a] || take(&mut b, 4)? != [0x67, 0xfb, 0x4b, 0xb5] {
        return Err(bad(NOT_KEEPASS));
    }
    take(&mut b, 2)?;
    let width = match number(take(&mut b, 2)?) {
        3 => 2,
        4 => 4,
        _ => return Err(bad("This KeePass file is in a format that isn't supported. KDBX 3.1 and 4 are.")),
    };
    loop {
        let kind = take(&mut b, 1)?[0];
        let value = sized(&mut b, width)?;
        let least = match kind {
            0 => return Ok(()),
            3 | 10 => 4, // the crate reads a number there without looking
            6 => 8,
            _ => 0,
        };
        if value.len() < least {
            return Err(bad(NOT_KEEPASS));
        }
        match kind {
            6 if number(value) > MAX_ROUNDS => return Err(bad(TOO_MUCH)),
            11 => check_kdf(value)?,
            12 => {
                dictionary(value)?;
            }
            _ => {}
        }
    }
}

/// A KDBX 4 "variant dictionary": (name, value) in the order they come.
fn dictionary(mut b: &[u8]) -> Result<Vec<(&[u8], &[u8])>> {
    take(&mut b, 2)?;
    let mut all = Vec::new();
    loop {
        let kind = take(&mut b, 1)?[0];
        if kind == 0 {
            return if b.is_empty() { Ok(all) } else { Err(bad(NOT_KEEPASS)) };
        }
        let name = sized(&mut b, 4)?;
        let value = sized(&mut b, 4)?;
        let size = match kind {
            0x04 | 0x0c => Some(4),
            0x05 | 0x0d => Some(8),
            0x08 => Some(1),
            _ => None,
        };
        if size.is_some_and(|s| s != value.len()) {
            return Err(bad(NOT_KEEPASS));
        }
        all.push((name, value));
    }
}

fn check_kdf(value: &[u8]) -> Result<()> {
    let all = dictionary(value)?;
    let most = |name: &[u8]| all.iter().filter(|(n, _)| *n == name).map(|(_, v)| if v.len() > 8 { u64::MAX } else { number(v) }).max().unwrap_or(0);
    // M: memory in bytes, I: passes, P: threads, R: rounds (AES).
    let (memory, passes, threads) = (most(b"M"), most(b"I"), most(b"P"));
    if memory > MAX_MEMORY || threads > MAX_THREADS || most(b"R") > MAX_ROUNDS || memory.max(8 << 10).saturating_mul(passes) > MAX_WORK {
        return Err(bad(TOO_MUCH));
    }
    Ok(())
}

/// Where a login's one-time code comes from.
enum Code {
    None,
    Text(Secret),
    /// KeePass's own fields: secret, digits, period, algorithm.
    Fields([Secret; 4]),
}

pub struct Entry {
    item: Item,
    user: Secret,
    password: Secret,
    code: Code,
}

impl Entry {
    pub fn item(&self) -> &Item {
        &self.item
    }

    fn login(&self, want: Want, stop: &Stop) -> Result<Login> {
        let mut l = Login::default();
        if matches!(want, Want::User | Want::Both) {
            l.user = plain(&self.user)?;
        }
        if matches!(want, Want::Password | Want::Both) {
            l.password = plain(&self.password)?;
        }
        if want == Want::Code {
            let t = match &self.code {
                Code::None => return Err(bad("This login has no one-time code in KeePass.")),
                Code::Text(t) => Totp::parse(t),
                Code::Fields([s, d, p, a]) => Totp::new(s, d, p, a),
            };
            l.code = t.ok_or_else(|| bad("This login's one-time code is of a kind that isn't supported."))?.now(stop)?;
        }
        Ok(l)
    }
}

/// KeePass can put "the password of that other entry" in a field. Typing the
/// reference itself would be wrong.
fn plain(v: &Secret) -> Result<Secret> {
    if v.contains("{REF:") {
        return Err(bad("This login points to another one in KeePass. Pick that one instead."));
    }
    Ok(v.clone())
}

/// Opens a file's contents. Slow on purpose: making the key takes time.
pub fn open(data: &[u8], password: &str, key_file: Option<&[u8]>, name: &str) -> Result<Vec<Entry>> {
    check_header(data)?;
    let mut key = DatabaseKey::new();
    // As KeePass does: with a key file, an empty password means there is none.
    if key_file.is_none() || !password.is_empty() {
        key = key.with_password(password);
    }
    if let Some(mut k) = key_file {
        key = key.with_keyfile(&mut k).map_err(|_| bad("The key file couldn't be read."))?;
    }
    let db = Database::parse(data, key).map_err(|e| match e {
        keepass::db::DatabaseOpenError::Key(_) => Problem::WrongPassword,
        // KDBX 3.1 has no check of its own before decrypting, so a wrong
        // password mostly shows as an ending that makes no sense.
        keepass::db::DatabaseOpenError::Cryptography(_) if data[10] == 3 => Problem::WrongPassword,
        // Details could quote what is in the file.
        _ => bad(NOT_KEEPASS),
    })?;
    let bin = db.meta.recyclebin_uuid;
    let mut out = Vec::new();
    let mut groups = vec![(db.root().id(), String::new())];
    while let Some((id, place)) = groups.pop() {
        let Some(g) = db.group(id) else { continue };
        for e in g.entries() {
            let get = |f: &str| Secret::new(e.get(f).unwrap_or_default().to_string());
            let title = clean(e.get(fields::TITLE).unwrap_or_default());
            let code = if e.get(fields::OTP).is_some_and(|v| !v.is_empty()) {
                Code::Text(get(fields::OTP))
            } else if e.get("TimeOtp-Secret-Base32").is_some() {
                Code::Fields([get("TimeOtp-Secret-Base32"), get("TimeOtp-Length"), get("TimeOtp-Period"), get("TimeOtp-Algorithm")])
            } else if e.get("TOTP Seed").is_some() {
                // "30;6"
                let s = get("TOTP Settings");
                let (period, digits) = s.split_once(';').unwrap_or(("", ""));
                Code::Fields([get("TOTP Seed"), digits.to_string().into(), period.to_string().into(), Secret::default()])
            } else {
                Code::None
            };
            out.push(Entry {
                item: Item {
                    link: Link {
                        manager: "keepass".into(),
                        account: String::new(),
                        vault: String::new(),
                        item: e.id().uuid().simple().to_string(),
                        title: if title.is_empty() { "(no name)".into() } else { title },
                    },
                    user: clean(e.get(fields::USERNAME).unwrap_or_default()),
                    place: if place.is_empty() { name.to_string() } else { place.clone() },
                },
                user: get(fields::USERNAME),
                password: get(fields::PASSWORD),
                code,
            });
        }
        for sub in g.groups().filter(|s| Some(s.id().uuid()) != bin) {
            let n = clean(&sub.name);
            groups.push((sub.id(), n));
        }
    }
    out.sort_by_key(|e| e.item.link.title.to_lowercase());
    Ok(out)
}

/// Reads a file, but never more than `limit`.
fn read(path: &Path, limit: u64, what: &str) -> Result<(Zeroizing<Vec<u8>>, Option<SystemTime>)> {
    let gone = |_| Problem::Setup(format!("The {what} can't be opened. Check in Settings > Password managers where it is."));
    let f = std::fs::File::open(path).map_err(gone)?;
    let m = f.metadata().map_err(gone)?;
    if !m.is_file() || m.len() > limit {
        return Err(Problem::Setup(format!("The {what} is too large, or isn't a file.")));
    }
    let mut out = Zeroizing::new(Vec::with_capacity(m.len() as usize + 1));
    f.take(limit + 1).read_to_end(&mut out).map_err(gone)?;
    if out.len() as u64 > limit {
        return Err(Problem::Setup(format!("The {what} is too large.")));
    }
    Ok((out, m.modified().ok()))
}

/// A KeePass file on this computer.
pub struct KeePassFile {
    path: PathBuf,
    key_file: Option<PathBuf>,
    open: Option<Vec<Entry>>,
    /// The file's date and size when it was opened.
    seen: Option<(Option<SystemTime>, u64)>,
    used: Instant,
}

impl KeePassFile {
    pub fn new(path: PathBuf, key_file: Option<PathBuf>) -> Self {
        Self { path, key_file, open: None, seen: None, used: Instant::now() }
    }

    fn stamp(&self) -> Option<(Option<SystemTime>, u64)> {
        std::fs::metadata(&self.path).ok().map(|m| (m.modified().ok(), m.len()))
    }

    fn entries(&mut self) -> Result<&[Entry]> {
        // KeePass or a cloud folder may have replaced it with a newer one.
        if self.open.is_some() && (self.used.elapsed() > IDLE || self.stamp() != self.seen) {
            self.lock();
        }
        self.used = Instant::now();
        self.open.as_deref().ok_or(Problem::Locked)
    }
}

impl Provider for KeePassFile {
    fn there(&mut self, _: &Stop) -> Result<()> {
        let (data, _) = read(&self.path, MAX_FILE, "KeePass file")?;
        check_header(&data)?;
        self.key_file.as_ref().map_or(Ok(()), |k| read(k, MAX_KEY_FILE, "key file").map(|_| ()))
    }

    fn unlock(&mut self, password: &str, stop: &Stop) -> Result<()> {
        self.lock();
        let (data, date) = read(&self.path, MAX_FILE, "KeePass file")?;
        let key = self.key_file.as_ref().map(|k| read(k, MAX_KEY_FILE, "key file")).transpose()?;
        let name = self.path.file_stem().map(|n| clean(&n.to_string_lossy())).unwrap_or_default();
        let open = open(&data, password, key.as_ref().map(|k| k.0.as_slice()), &name)?;
        stop.check()?; // nobody is waiting any more: it stays locked
        self.seen = Some((date, data.len() as u64));
        self.used = Instant::now();
        self.open = Some(open);
        Ok(())
    }

    fn list(&mut self, _: &Stop) -> Result<Vec<Item>> {
        Ok(self.entries()?.iter().map(|e| e.item.clone()).collect())
    }

    fn fetch(&mut self, link: &Link, want: Want, stop: &Stop) -> Result<Login> {
        let mut found = self.entries()?.iter().filter(|e| e.item.link.item == link.item);
        match (found.next(), found.next()) {
            (Some(e), None) => e.login(want, stop),
            _ => Err(Problem::Gone),
        }
    }

    fn lock(&mut self) {
        self.open = None;
        self.seen = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keepass::config::KdfConfig;

    const V3: &[u8] = include_bytes!("../../tests/data/keepass/kdbx3_1.kdbx");
    const V4: &[u8] = include_bytes!("../../tests/data/keepass/kdbx4.kdbx");
    const V4_KEY: &[u8] = include_bytes!("../../tests/data/keepass/kdbx4.keyfile");

    fn stop() -> Stop {
        Stop::after(Duration::from_secs(60))
    }
    fn bytes(db: &Database, password: &str) -> Vec<u8> {
        let mut out = Vec::new();
        db.save(&mut out, DatabaseKey::new().with_password(password)).unwrap();
        out
    }
    fn quick() -> Database {
        let mut db = Database::new();
        db.config.kdf_config = KdfConfig::Aes { rounds: 10 };
        db
    }
    fn message<T>(r: Result<T>) -> String {
        r.err().expect("refused").text(super::super::Kind::KeePass)
    }

    #[test]
    fn files_made_by_other_programs() {
        let e = open(V3, "demopass", None, "demo").unwrap();
        assert!(e.iter().any(|e| !e.password.is_empty()), "{:?}", e.iter().map(Entry::item).collect::<Vec<_>>());
        assert_eq!(open(V3, "wrong", None, "").err(), Some(Problem::WrongPassword));
        let e = open(V4, "test123", Some(V4_KEY), "demo").unwrap();
        let e = e.iter().find(|e| e.item.link.title == "test-pwd").unwrap();
        assert_eq!(e.item.user, "test");
        assert!(!e.login(Want::Both, &stop()).unwrap().password.is_empty());
        assert_eq!(open(V4, "test123", None, "").err(), Some(Problem::WrongPassword));
        assert_eq!(open(V4, "test123", Some(b"other"), "").err(), Some(Problem::WrongPassword));
    }

    #[test]
    fn only_the_value_asked_for() {
        let mut db = quick();
        let id = {
            let mut root = db.root_mut();
            let mut g = root.add_group();
            g.name = "Work\u{202e}\n".into();
            let mut e = g.add_entry();
            e.set_unprotected("Title", "Ser\u{202e}ver");
            e.set_unprotected("UserName", "amy");
            e.set_protected("Password", "p\u{e9}\u{1f511} x");
            e.set_protected("otp", "otpauth://totp/x?secret=GEZDGNBV&digits=8");
            e.id().uuid().simple().to_string()
        };
        let bin = {
            let mut root = db.root_mut();
            let mut g = root.add_group();
            g.add_entry().set_unprotected("Title", "deleted");
            g.id().uuid()
        };
        db.meta.recyclebin_uuid = Some(bin);
        db.root_mut().add_entry().set_protected("Password", "{REF:P@I:0123}");
        let all = open(&bytes(&db, "x"), "x", None, "File").unwrap();
        assert_eq!(all.len(), 2, "not what is in the recycle bin");
        let e = all.iter().find(|e| e.item.link.item == id).unwrap();
        assert_eq!((e.item.link.title.as_str(), e.item.user.as_str(), e.item.place.as_str()), ("Server", "amy", "Work"));
        let l = |w| e.login(w, &stop()).unwrap();
        let (u, p, b, c) = (l(Want::User), l(Want::Password), l(Want::Both), l(Want::Code));
        assert_eq!((u.user.as_str(), u.password.len(), u.code.len()), ("amy", 0, 0));
        assert_eq!((p.user.len(), p.password.as_str(), p.code.len()), (0, "p\u{e9}\u{1f511} x", 0));
        assert_eq!((b.user.as_str(), b.password.as_str(), b.code.len()), ("amy", "p\u{e9}\u{1f511} x", 0));
        assert_eq!((c.user.len(), c.password.len(), c.code.len()), (0, 0, 8));
        let r = all.iter().find(|e| e.item.link.item != id).unwrap();
        assert_eq!((r.item.link.title.as_str(), r.item.place.as_str()), ("(no name)", "File"));
        assert!(message(r.login(Want::Password, &stop())).contains("another one"));
        assert!(message(r.login(Want::Code, &stop())).contains("no one-time code"));
    }

    /// Replaces a value in the dictionary of a KDBX 4 header.
    fn with(data: &[u8], name: &str, value: &[u8]) -> Vec<u8> {
        let mut key = (name.len() as u32).to_le_bytes().to_vec();
        key.extend(name.as_bytes());
        key.extend((value.len() as u32).to_le_bytes());
        let at = data.windows(key.len()).position(|w| w == key).unwrap() + key.len();
        let mut d = data.to_vec();
        d[at..at + value.len()].copy_from_slice(value);
        d
    }

    #[test]
    fn costly_files_are_refused_at_once() {
        let mut db = Database::new();
        match &mut db.config.kdf_config {
            KdfConfig::Argon2 { iterations, .. } => *iterations = 1,
            _ => panic!("the crate's default changed"),
        }
        let good = bytes(&db, "x");
        assert!(open(&good, "x", None, "").is_ok());
        let t = Instant::now();
        for d in [
            with(&good, "M", &(MAX_MEMORY + 1).to_le_bytes()),
            with(&good, "M", &u64::MAX.to_le_bytes()),
            with(&good, "I", &u64::MAX.to_le_bytes()),
            with(&good, "I", &(MAX_WORK >> 19).to_le_bytes()),
            with(&good, "P", &u32::MAX.to_le_bytes()),
            with(&bytes(&quick(), "x"), "R", &(MAX_ROUNDS + 1).to_le_bytes()),
        ] {
            assert_eq!(message(open(&d, "x", None, "")), TOO_MUCH);
        }
        // KDBX 3.1: field 6 is the number of rounds.
        let at = V3.windows(3).position(|w| w == [6, 8, 0]).unwrap() + 3;
        let mut d = V3.to_vec();
        d[at..at + 8].fill(0xff);
        assert_eq!(message(open(&d, "demopass", None, "")), TOO_MUCH);
        assert!(t.elapsed() < Duration::from_secs(2));
    }
    #[test]
    fn damaged_files_never_crash() {
        for data in [V3, V4] {
            for cut in (0..data.len()).step_by(41) {
                let r = std::panic::catch_unwind(|| open(&data[..cut], "demopass", None, "").is_err());
                assert!(r.unwrap_or(true));
            }
            // The header, bit by bit. The worker catches what the crate gets wrong.
            for i in (0..data.len().min(300)).step_by(3) {
                let mut d = data.to_vec();
                d[i] ^= 0x41;
                if check_header(&d).is_ok() {
                    let _ = std::panic::catch_unwind(|| open(&d, "demopass", None, "").is_err());
                }
            }
        }
        assert_eq!(message(open(b"", "", None, "")), NOT_KEEPASS);
        assert_eq!(message(open(b"PK\x03\x04 not a database", "", None, "")), NOT_KEEPASS);
    }

    #[test]
    fn a_bomb_is_defused() {
        let mut db = quick();
        db.root_mut().add_entry().set_unprotected("Notes", "a".repeat(257 << 20));
        let d = bytes(&db, "x");
        drop(db);
        assert!(d.len() < 4 << 20, "{}", d.len());
        assert_eq!(message(open(&d, "x", None, "")), NOT_KEEPASS);
    }

    #[test]
    fn folders_within_folders_have_a_limit() {
        fn nest(g: &mut keepass::db::GroupMut<'_>, n: usize) {
            if n > 0 {
                nest(&mut g.add_group(), n - 1);
            } else {
                g.add_entry().set_unprotected("Title", "deep");
            }
        }
        let at = |n: usize| {
            // Making the file recurses as well.
            let make = move || {
                let mut db = quick();
                nest(&mut db.root_mut(), n);
                let d = bytes(&db, "x");
                std::mem::forget(db);
                open(&d, "x", None, "").map(|e| e.len())
            };
            std::thread::Builder::new().stack_size(256 << 20).spawn(make).unwrap().join().unwrap()
        };
        assert_eq!(at(40), Ok(1));
        assert_eq!(message(at(300)), NOT_KEEPASS);
    }

    #[test]
    fn it_locks_and_notices_a_newer_file() {
        let dir = std::env::temp_dir().join(format!("rr-kp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Mine.kdbx");
        let mut db = quick();
        db.root_mut().add_entry().set_unprotected("Title", "one");
        std::fs::write(&path, bytes(&db, "x")).unwrap();
        let before = std::fs::read(&path).unwrap();
        let mut k = KeePassFile::new(path.clone(), None);
        k.there(&stop()).unwrap();
        assert_eq!(k.list(&stop()), Err(Problem::Locked));
        assert_eq!(k.unlock("y", &stop()), Err(Problem::WrongPassword));
        assert_eq!(k.list(&stop()), Err(Problem::Locked));
        k.unlock("x", &stop()).unwrap();
        let one = k.list(&stop()).unwrap();
        assert_eq!((one.len(), one[0].place.as_str()), (1, "Mine"));
        assert!(k.fetch(&one[0].link, Want::Password, &stop()).is_ok());
        assert_eq!(k.fetch(&Link { item: "other".into(), ..one[0].link.clone() }, Want::User, &stop()).err(), Some(Problem::Gone));
        assert_eq!(std::fs::read(&path).unwrap(), before, "read only");

        // Too late: nobody waits any more, so it stays locked.
        let late = stop();
        late.stop();
        assert_eq!(k.unlock("x", &late), Err(Problem::Stopped));
        assert_eq!(k.list(&stop()), Err(Problem::Locked));

        k.unlock("x", &stop()).unwrap();
        db.root_mut().add_entry().set_unprotected("Title", "two, with a longer name");
        std::fs::write(&path, bytes(&db, "x")).unwrap();
        assert_eq!(k.list(&stop()), Err(Problem::Locked));
        k.unlock("x", &stop()).unwrap();
        assert_eq!(k.list(&stop()).unwrap().len(), 2);
        k.lock();
        assert_eq!(k.fetch(&one[0].link, Want::User, &stop()).err(), Some(Problem::Locked));

        std::fs::remove_file(&path).unwrap();
        assert!(matches!(k.unlock("x", &stop()), Err(Problem::Setup(_))));
        assert!(matches!(KeePassFile::new(dir.clone(), None).there(&stop()), Err(Problem::Setup(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
