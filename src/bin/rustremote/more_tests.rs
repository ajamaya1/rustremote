//! Rules that span more than one part of the app: company rules for every kind
//! of session, what may reach another program, and files made by earlier or
//! later versions.

use rustremote::policy::Policies;

use crate::launch::{enforce, validate, ResolvedCreds};
use crate::secrets::{credential_key, session_key};
use crate::store::{new_id, Protocol, RdpNetwork, Session};
use crate::vault::{self, KdfParams, Vault};

const PROTOCOLS: [Protocol; 4] = [Protocol::Vnc, Protocol::Rdp, Protocol::Ssh, Protocol::CloudPc];

/// A session of this kind with everything a company rule may want off.
fn loose(protocol: Protocol) -> Session {
    let mut s = Session { protocol, host: "h.example".into(), ..Session::default() };
    s.vnc.allow_public = true;
    s.vnc.clipboard = true;
    s.rdp.clipboard = true;
    s.rdp.ignore_cert = true;
    s.rdp.allow_no_nla = true;
    s.ssh.legacy_algorithms = true;
    s
}

fn json(s: &Session) -> String {
    serde_json::to_string(s).unwrap()
}

fn only(name: &str) -> Policies {
    Policies::from(|n| (n == name).then_some(1))
}

/// Each switch that changes a session, the kinds it is about, and what it does.
#[test]
fn each_company_rule_turns_off_its_own_feature_and_nothing_else() {
    type Change = fn(&mut Session);
    let rules: [(&str, Protocol, Change); 5] = [
        ("DisableClipboard", Protocol::Vnc, |s| s.vnc.clipboard = false),
        ("DisableClipboard", Protocol::Rdp, |s| s.rdp.clipboard = false),
        ("BlockPublicVnc", Protocol::Vnc, |s| s.vnc.allow_public = false),
        ("RequireValidRdpCertificate", Protocol::Rdp, |s| (s.rdp.strict_cert, s.rdp.ignore_cert, s.rdp.allow_no_nla) = (true, false, false)),
        ("BlockLegacySsh", Protocol::Ssh, |s| s.ssh.legacy_algorithms = false),
    ];
    let names = [
        "DisableWindowsUnlock", "RequireLockWithWindows", "RequireValidRdpCertificate", "DisableClipboard", "BlockPublicVnc",
        "DisablePasswordSaving", "BlockLegacySsh", "DisableExport", "DisableUpdateCheck",
    ];
    for name in names {
        for protocol in PROTOCOLS {
            let before = loose(protocol);
            let mut want = before.clone();
            rules.iter().filter(|r| r.0 == name && r.1 == protocol).for_each(|r| (r.2)(&mut want));
            let mut got = before;
            enforce(&only(name), &mut got).unwrap_or_else(|e| panic!("{name} {protocol:?}: {e}"));
            // A new id each time is the only difference between two `loose`.
            assert_eq!(json(&got), json(&want), "{name} on {protocol:?}");
        }
    }
}

#[test]
fn extra_arguments_cannot_get_around_a_company_rule() {
    for (rule, protocol) in [("DisableClipboard", Protocol::Rdp), ("RequireValidRdpCertificate", Protocol::Rdp), ("BlockLegacySsh", Protocol::Ssh)] {
        for blank in ["", "   ", "\t "] {
            let mut s = loose(protocol);
            (s.rdp.extra_args, s.ssh.extra_args) = (blank.into(), blank.into());
            assert!(enforce(&only(rule), &mut s).is_ok(), "{rule}: blank is nothing");
        }
        let mut s = loose(protocol);
        (s.rdp.extra_args, s.ssh.extra_args) = (" +x ".into(), " -v ".into());
        let why = enforce(&only(rule), &mut s).unwrap_err().to_string();
        assert!(why.contains("organization's policy"), "{rule}: {why}");
    }
}

fn creds() -> ResolvedCreds {
    ResolvedCreds { username: "user".into(), domain: String::new(), password: "made-up".into() }
}

#[test]
fn a_session_under_company_rules_stays_that_way_when_handed_to_freerdp() {
    let all = Policies::from(|_| Some(1));
    for network in RdpNetwork::ALL {
        let mut s = loose(Protocol::Rdp);
        s.rdp.network = network;
        enforce(&all, &mut s).unwrap();
        let args = crate::launch::rdp_args(&s, &creds());
        assert!(args.iter().any(|a| a == "-clipboard") && !args.iter().any(|a| a == "+clipboard"), "{args:?}");
        assert!(args.iter().any(|a| a == "/cert:deny"), "{args:?}");
    }
}

#[cfg(windows)]
#[test]
fn a_session_under_company_rules_stays_that_way_when_handed_to_remote_desktop() {
    let mut s = loose(Protocol::Rdp);
    s.id = format!("test-{}", new_id());
    enforce(&Policies::from(|_| Some(1)), &mut s).unwrap();
    let path = crate::winrdp::write_rdp_file(&s, &creds()).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let _ = std::fs::remove_file(path);
    assert!(text.contains("redirectclipboard:i:0\r\n"), "{text}");
    assert!(text.contains("authentication level:i:1\r\n"), "{text}");
}

#[test]
fn a_host_that_could_be_read_as_an_option_or_two_words_is_refused_for_every_kind() {
    for protocol in PROTOCOLS {
        for host in ["-oProxyCommand=x", "/v:evil", "a b", "a\tb", "a\u{a0}b", "a\u{3000}b", "a\r\nb", "a\0", "a\u{85}b", "a;b", "a|b", "a&b", "a`b", "a$b", "a(b)", "a\"b", "a'b", "a<b", "a{b}"] {
            let s = Session { host: host.into(), protocol, ..Session::default() };
            assert!(validate(&s, &creds()).is_err(), "{protocol:?} {host:?}");
        }
    }
}

#[test]
fn names_in_other_scripts_are_accepted_as_they_are() {
    let long = "a".repeat(10_000);
    for protocol in PROTOCOLS {
        for word in ["münchen.example", "сервер", "خادم", "服务器", "🦀.example", "fd7a::1", long.as_str()] {
            let s = Session { host: word.into(), name: format!("{word} \u{202b}x"), protocol, ..Session::default() };
            let c = ResolvedCreds { username: "Jürgen.Пётр".into(), domain: "ДОМЕН".into(), password: "pässwörd 🔑 \"quoted\" $x".into() };
            assert!(validate(&s, &c).is_ok(), "{protocol:?} {word:.20}");
        }
    }
}

#[test]
fn a_line_break_in_any_login_field_is_refused() {
    let s = Session { host: "h".into(), ..Session::default() };
    for bad in ["a\nb", "a\rb", "a\0b", "a\u{85}b"] {
        for field in 0..3 {
            let mut c = creds();
            *[&mut c.username, &mut c.domain, &mut c.password][field] = bad.into();
            assert!(validate(&s, &c).is_err(), "{field} {bad:?}");
        }
        assert!(validate(&Session { name: bad.into(), ..s.clone() }, &creds()).is_err(), "{bad:?}");
    }
}

// ------------------------------------------------------ files of other versions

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
    ("0.6.8", include_bytes!("../../../tests/data/export-0.6.8.rrexport")),
    ("0.6.9", include_bytes!("../../../tests/data/export-0.6.9.rrexport")),
];
const VAULTS: [(&str, &[u8]); 2] = [
    ("0.6.8", include_bytes!("../../../tests/data/vault-0.6.8.rrv")),
    ("0.6.9", include_bytes!("../../../tests/data/vault-0.6.9.rrv")),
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
