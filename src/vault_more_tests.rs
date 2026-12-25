//! Vault files of earlier and later versions, damaged ones, and passwords in
//! other scripts.

use super::*;
use sample::check_sample;

#[path = "vault_sample.rs"]
mod sample;

const FAST: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };
const MASTER: &str = "purple ladder seventeen";
const SAMPLES: [(&str, &[u8]); 2] = [
    ("0.6.8", include_bytes!("../tests/data/vault-0.6.8.rrv")),
    ("0.6.9", include_bytes!("../tests/data/vault-0.6.9.rrv")),
];

struct Dir(PathBuf);
impl Dir {
    fn with(vault: &[u8]) -> Self {
        let d = Dir(std::env::temp_dir().join(format!("rrv-more-{}", crate::store::new_id())));
        fs::create_dir_all(&d.0).unwrap();
        fs::write(vault_path(&d.0), vault).unwrap();
        d
    }
    fn file(&self) -> Vec<u8> {
        fs::read(vault_path(&self.0)).unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_vault_made_by_0_6_8_or_0_6_9_opens_and_survives_saving() {
    for (version, bytes) in SAMPLES {
        let d = Dir::with(bytes);
        let v = Vault::open(&d.0, MASTER).unwrap_or_else(|e| panic!("{version}: {e}"));
        check_sample(&v);
        assert!(!v.store().settings.open_in_tabs, "{version}: settings kept");
        v.save().unwrap();
        drop(v);
        check_sample(&Vault::open(&d.0, MASTER).unwrap());
        assert_eq!(fs::read(bak_path(&d.0)).unwrap(), bytes, "{version}: the old file is kept beside it");
    }
}

#[test]
fn a_damaged_vault_is_said_to_be_so_and_is_left_exactly_as_it_was() {
    let good = SAMPLES[1].1;
    let mut header = good.to_vec();
    header[4..16].fill(0xff); // key-derivation settings no computer could run
    let mut body = good.to_vec();
    *body.last_mut().unwrap() ^= 1;
    for (what, bytes) in [
        ("empty", Vec::new()),
        ("a few bytes", b"RRV1".to_vec()),
        ("cut off", good[..good.len() - 20].to_vec()),
        ("zeros", vec![0; good.len()]),
        ("absurd settings", header),
        ("one bit changed", body),
        ("passkey vault cut off", b"RRV2\xff\xff\x00\x00{".to_vec()),
    ] {
        let d = Dir::with(&bytes);
        let why = Vault::open(&d.0, MASTER).err().unwrap_or_else(|| panic!("{what} opened")).to_string();
        assert!(why.contains("damaged") || why.contains("modified"), "{what}: {why}");
        // A new vault is never put on top of it.
        assert!(Vault::create(&d.0, MASTER, FAST, false).is_err(), "{what}");
        assert_eq!(d.file(), bytes, "{what}");
        assert_eq!(fs::read_dir(&d.0).unwrap().flatten().filter(|e| e.file_name() != "security.log").count(), 1, "{what}");
    }
}

#[test]
fn the_copy_beside_a_damaged_vault_still_opens_when_put_in_its_place() {
    let d = Dir::with(SAMPLES[1].1);
    Vault::open(&d.0, MASTER).unwrap().save().unwrap();
    fs::write(vault_path(&d.0), b"half a file").unwrap();
    assert!(Vault::open(&d.0, MASTER).is_err());
    fs::copy(bak_path(&d.0), vault_path(&d.0)).unwrap();
    check_sample(&Vault::open(&d.0, MASTER).unwrap());
}

/// A vault file as a later version might write it.
fn from_later(payload: &str) -> Dir {
    let salt = [7u8; 16];
    let key = derive_key(MASTER, &salt, FAST).unwrap();
    Dir::with(&encrypt(MAGIC, &key, FAST, &salt, payload.as_bytes()).unwrap())
}

const NEW_KIND: &str = r#"{"store":{"sessions":[{"id":"00000000000000a1","protocol":"Teleport"}]}}"#;

#[test]
fn a_vault_with_something_this_version_cannot_read_is_left_alone() {
    let d = from_later(NEW_KIND);
    let before = d.file();
    assert!(Vault::open(&d.0, MASTER).is_err());
    assert_eq!(d.file(), before);
}

#[test]
fn a_vault_from_a_newer_version_asks_for_an_update() {
    let d = from_later(NEW_KIND);
    let before = d.file();
    let why = Vault::open(&d.0, MASTER).err().unwrap().to_string();
    assert!(why.contains("newer version") && !why.contains("damaged"), "{why}");
    // Nothing is put on top of it, and no copy or other file appears.
    assert!(Vault::create(&d.0, MASTER, FAST, false).is_err());
    assert_eq!(d.file(), before);
    assert_eq!(fs::read_dir(&d.0).unwrap().flatten().filter(|e| e.file_name() != "security.log").count(), 1);
    // A wrong password learns nothing about it.
    assert!(matches!(Vault::open(&d.0, "purple ladder eighteen"), Err(OpenError::BadPassword)));
}

#[test]
fn a_newer_layout_or_shape_is_told_apart_from_damage() {
    let next = Dir::with(b"RRV3 whatever comes after");
    assert!(matches!(Vault::open(&next.0, MASTER), Err(OpenError::Newer)));
    assert!(open_export(&next.file(), MASTER, None).err().unwrap().to_string().contains("newer version"));
    assert_eq!(next.file(), b"RRV3 whatever comes after");
    // A field that changed its type is newer too; text that isn't JSON is damage.
    let changed = from_later(r#"{"store":{"sessions":{"by_id":{}}}}"#);
    assert!(matches!(Vault::open(&changed.0, MASTER), Err(OpenError::Newer)));
    for broken in ["", "{\"store\":", "not json"] {
        let d = from_later(broken);
        assert!(matches!(Vault::open(&d.0, MASTER), Err(OpenError::Corrupt(_))), "{broken:?}");
    }
    // A copy of it brought in by import says the same.
    let why = open_export(&from_later(NEW_KIND).file(), MASTER, None).err().unwrap().to_string();
    assert!(why.contains("newer version"), "{why}");
}

#[test]
fn saving_keeps_what_a_newer_version_put_in_the_vault() {
    let d = from_later(r#"{"store":{"sessions":[{"id":"00000000000000a1","colour":"red"}],"snippets":["ls"]}}"#);
    let v = Vault::open(&d.0, MASTER).unwrap();
    v.save().unwrap();
    let bytes = d.file();
    let pr = parse(&bytes).unwrap();
    let plain = decrypt(&v.key, &pr).unwrap();
    let text = String::from_utf8_lossy(&plain);
    assert!(text.contains("colour") && text.contains("snippets"));
}

const NEW_EVERYWHERE: &str = r#"{"a1":[1,{"b":null}],"store":{"a2":"x","settings":{"a3":true,"open_in_tabs":false},
    "sessions":[{"id":"00000000000000a1","name":"S","a4":{"deep":[1.5]},"vnc":{"a5":1},"rdp":{"a6":2},"ssh":{"a7":3},"cloud":{"a8":4}}],
    "credentials":[{"id":"00000000000000b1","name":"C","a9":"y"}]},"secrets":{"session:00000000000000a1:a10":"z"}}"#;

/// At every level, through several rounds of editing and saving.
#[test]
fn nothing_a_newer_version_added_is_lost_by_editing() {
    fn has(all: &serde_json::Value, part: &serde_json::Value) -> bool {
        use serde_json::Value::{Array, Object};
        match (all, part) {
            (Object(a), Object(p)) => p.iter().all(|(k, v)| a.get(k).is_some_and(|x| has(x, v))),
            (Array(a), Array(p)) => a.len() == p.len() && a.iter().zip(p).all(|(a, p)| has(a, p)),
            (a, p) => a == p,
        }
    }
    let inside = |v: &Vault, d: &Dir| -> serde_json::Value { serde_json::from_slice(&decrypt(&v.key, &parse(&d.file()).unwrap()).unwrap()).unwrap() };
    let d = from_later(NEW_EVERYWHERE);
    let mut want: serde_json::Value = serde_json::from_str(NEW_EVERYWHERE).unwrap();
    for name in ["first", "second"] {
        let mut v = Vault::open(&d.0, MASTER).unwrap();
        let mut s = v.store().clone();
        s.sessions[0].name = name.into();
        s.credentials[0].username = name.into();
        v.save_store(s).unwrap();
        v.set_auto_lock_minutes(5).unwrap();
        want["store"]["sessions"][0]["name"] = name.into();
        assert!(has(&inside(&v, &d), &want), "{name}");
    }
}

/// An import may be from anyone: what can't be checked isn't taken, and the
/// person is told.
#[test]
fn an_import_leaves_out_what_this_version_does_not_know_and_says_so() {
    let i = import_from(NEW_EVERYWHERE.as_bytes()).unwrap();
    let text = serde_json::to_string(&i.store).unwrap();
    assert!((1..=9).all(|n| !text.contains(&format!("\"a{n}\""))), "{text}");
    assert_eq!((i.store.sessions.len(), i.store.credentials.len()), (1, 1));
    let d = from_later("{}");
    let v = Vault::open(&d.0, MASTER).unwrap();
    assert!(v.compare(&i).newer);
    let known = import_from(br#"{"store":{"sessions":[{"name":"S"}]}}"#).unwrap();
    assert!(!v.compare(&known).newer);
}

#[test]
fn an_old_session_list_that_cannot_be_read_is_not_moved_or_replaced_by_an_empty_vault() {
    for text in ["", "{", "not json", r#"{"sessions":[{"protocol":"Teleport"}]}"#, r#"{"sessions":{}}"#] {
        let d = Dir(std::env::temp_dir().join(format!("rrv-more-{}", crate::store::new_id())));
        fs::create_dir_all(&d.0).unwrap();
        fs::write(legacy_path(&d.0), text).unwrap();
        let why = Vault::create(&d.0, MASTER, FAST, true).err().unwrap_or_else(|| panic!("{text:?}")).to_string();
        assert!(why.contains("sessions.json"), "{why}");
        assert!(!vault_exists(&d.0) && !migrated_path(&d.0).exists());
        assert_eq!(fs::read_to_string(legacy_path(&d.0)).unwrap(), text);
    }
}

#[test]
fn a_master_password_in_any_script_is_judged_by_its_characters() {
    for good in [
        "зелёный чайник прыгает высоко",
        "حصان أزرق يقرأ الجريدة صباحا",
        "紫色的梯子在厨房里唱歌跳舞很开心",
        "🦀🌵🎻🚲🧊🪁🦉🍋🧭🪐🛶🧲🎈🥨🪤",
        "Vier Füchse öffnen Türschlösser",
    ] {
        assert!(check_new_password(good).is_ok(), "{good}");
    }
    let repeated = "🔑".repeat(40);
    let short = "漢".repeat(MIN_PASSWORD_LEN - 1);
    for bad in ["", "чайник", short.as_str(), repeated.as_str(), "абабабабабабабаб", "               ", "абвгдежзийклмнопрст", "\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}\u{202e}"] {
        assert!(check_new_password(bad).is_err(), "{bad:?}");
    }
    let long = "amber kettle forty two ".repeat(500);
    assert!(check_new_password(&long).is_ok(), "no upper limit");
}

#[test]
fn one_short_word_repeated_is_refused_in_every_script() {
    assert!(check_new_password("zeldaqzeldaqzeldaq").is_err());
    assert!(check_new_password("чайникчайникчайник").is_err());
    assert!(check_new_password("λέξημαλέξημαλέξημα").is_err());
    assert!(check_new_password("чайникЧайникЧАЙНИКчай").is_err(), "capitals, and cut off part way");
    assert!(check_new_password("чайникворотаболото").is_ok(), "different words of the same length");
}

#[test]
fn a_loosely_typed_code_still_learns_that_the_vault_is_newer() {
    let code = new_recovery_code();
    let salt = [7u8; 16];
    let key = derive_key(&code, &salt, FAST).unwrap();
    let d = Dir::with(&encrypt(MAGIC, &key, FAST, &salt, NEW_KIND.as_bytes()).unwrap());
    let loose = code.to_lowercase().replace('-', " ");
    assert!(matches!(crate::unlock::open_typed(&d.0, &loose, None), Err(OpenError::Newer)));
    let why = crate::unlock::open_export(&d.file(), &loose, None).err().unwrap().to_string();
    assert!(why.contains("newer version"), "{why}");
}
