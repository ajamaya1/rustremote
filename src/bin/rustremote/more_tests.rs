//! Rules that span more than one part of the app: company rules for every kind
//! of session, and what may reach another program.

use rustremote::policy::Policies;

use crate::launch::{enforce, validate, ResolvedCreds};
use crate::store::{new_id, Protocol, RdpNetwork, Session};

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
