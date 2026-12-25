//! Files made by earlier or later versions.

use crate::secrets::{credential_key, session_key};
use crate::store::{new_id, Protocol, RdpNetwork};
use crate::vault::{self, KdfParams, Vault};

/// The password of the sample export files (made-up data, made by 0.6.8 and 0.6.9).
const SAMPLE_PASSWORD: &str = "amber kettle forty two";
/// The master password of the sample vault files.
const SAMPLE_MASTER: &str = "purple ladder seventeen";
const FAST: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };

struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Self {
        let d = std::env::temp_dir().join(format!("rr-more-{}", new_id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn vault(&self) -> Vault {
        Vault::create(&self.0, "correct horse battery", FAST, false).unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Everything in the sample files is here.
pub(crate) fn check_sample(v: &Vault) {
    let store = v.store();
    let by = |n: u8| store.sessions.iter().find(|s| s.id == format!("00000000000000a{n}")).unwrap();
    assert_eq!(store.sessions.len(), 4);
    let mac = by(1);
    assert_eq!((mac.name.as_str(), mac.group.as_str(), mac.protocol, mac.port), ("Studio 東京", "مكتب", Protocol::Vnc, 5900));
    assert_eq!((mac.host.as_str(), mac.username.as_str(), mac.vnc.live, mac.vnc.view_only), ("studio.example", "sam", false, true));
    assert_eq!(v.get_secret(&session_key(&mac.id)).as_deref(), Some("made-up-mac-password"));
    let pc = by(2);
    assert_eq!((pc.protocol, pc.port, pc.credential_id.as_deref()), (Protocol::Rdp, 3390, Some("00000000000000c1")));
    assert!(pc.rdp.network == RdpNetwork::Cellular && pc.rdp.strict_cert && pc.rdp.gateway == "gateway.example");
    let sh = by(3);
    assert_eq!((sh.protocol, sh.notes.as_str(), sh.ssh.forwards.as_str()), (Protocol::Ssh, "line one\nline two", "L 8080:localhost:80"));
    assert_eq!(sh.ssh.tmux_session, "main");
    assert_eq!(v.get_secret(&session_key(&sh.id)).as_deref(), Some("made-up-box-password"));
    let cloud = by(4);
    assert!(cloud.protocol == Protocol::CloudPc && cloud.cloud.stay_signed_in);
    let c = store.credential("00000000000000c1").unwrap();
    assert_eq!((c.name.as_str(), c.username.as_str(), c.domain.as_str()), ("Lab admin", "admin", "EXAMPLE"));
    assert_eq!(v.get_secret(&credential_key(&c.id)).as_deref(), Some("made-up-admin-password"));
}

const EXPORTS: [(&str, &[u8]); 2] = [
    ("0.6.8", include_bytes!("../tests/data/export-0.6.8.rrexport")),
    ("0.6.9", include_bytes!("../tests/data/export-0.6.9.rrexport")),
];
const VAULTS: [(&str, &[u8]); 2] = [
    ("0.6.8", include_bytes!("../tests/data/vault-0.6.8.rrv")),
    ("0.6.9", include_bytes!("../tests/data/vault-0.6.9.rrv")),
];

#[test]
fn exports_made_by_0_6_8_and_0_6_9_import_completely() {
    for (version, bytes) in EXPORTS {
        let d = Dir::new();
        let mut v = d.vault();
        let import = vault::open_export(bytes, SAMPLE_PASSWORD, None).unwrap_or_else(|e| panic!("{version}: {e:#}"));
        let done = v.merge(&import, false).unwrap();
        assert_eq!((done.sessions, done.credentials, done.passwords), (4, 1, 3), "{version}");
        check_sample(&v);
    }
}

#[test]
fn a_copied_vault_made_by_0_6_8_and_0_6_9_imports_completely() {
    for (version, bytes) in VAULTS {
        let d = Dir::new();
        let mut v = d.vault();
        let import = vault::open_export(bytes, SAMPLE_MASTER, None).unwrap_or_else(|e| panic!("{version}: {e:#}"));
        v.merge(&import, false).unwrap();
        check_sample(&v);
    }
}

#[test]
fn an_export_from_a_newer_version_says_to_update_and_one_with_new_settings_still_imports() {
    let kind = br#"{"store":{"sessions":[{"id":"00000000000000a1","protocol":"Teleport"}]}}"#;
    let file = vault::seal_export(kind, SAMPLE_PASSWORD, FAST).unwrap();
    let why = vault::open_export(&file, SAMPLE_PASSWORD, None).err().unwrap().to_string();
    assert!(why.contains("newer version") && why.contains("Update"), "{why}");

    let more = br#"{"store":{"sessions":[{"id":"00000000000000a1","name":"n","colour":"red"}],"snippets":[1]},"later":true}"#;
    let file = vault::seal_export(more, SAMPLE_PASSWORD, FAST).unwrap();
    let d = Dir::new();
    let mut v = d.vault();
    v.merge(&vault::open_export(&file, SAMPLE_PASSWORD, None).unwrap(), false).unwrap();
    assert_eq!(v.store().sessions[0].name, "n");
}

#[test]
fn a_file_that_is_no_export_is_refused_in_plain_words() {
    let whole = EXPORTS[1].1;
    for bytes in [&b""[..], b"RRX1", b"PK\x03\x04 not one of ours at all, but long enough to hold a header and more", &whole[..whole.len() - 1], &[0u8; 200]] {
        let why = vault::open_export(bytes, SAMPLE_PASSWORD, None).err().unwrap().to_string();
        assert!(why.ends_with('.') && (why.contains("damaged") || why.contains("Wrong password") || why.contains("modified")), "{why}");
    }
}
