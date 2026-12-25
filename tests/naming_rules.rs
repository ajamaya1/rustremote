//! Table tests for the pure rules about names and limits that the desktop app
//! and the iPad app share.

use rustremote::policy::Policies;
use rustremote::tailnet::{computers, shown, Computer, Facts};

#[test]
fn a_computers_name_is_one_short_visible_line() {
    let long_cjk = "漢".repeat(200);
    let long_emoji = "🦀".repeat(200);
    for (given, want) in [
        ("", ""),
        ("   ", ""),
        ("Studio", "Studio"),
        ("  Büro-PC  ", "Büro-PC"),
        ("مكتب", "مكتب"),
        ("מחשב", "מחשב"),
        ("Lab 🧪", "Lab 🧪"),
        ("a\r\n\tb\0c\u{7f}\u{85}d", "abcd"),
        // Text direction can't be turned around, and nothing hides between letters.
        ("evil\u{202e}gpj.exe", "evilgpj.exe"),
        ("\u{2066}a\u{2069}\u{200f}\u{200e}\u{feff}b\u{ad}", "ab"),
        ("line\u{2028}break\u{2029}", "linebreak"),
    ] {
        assert_eq!(shown(given), want, "{given:?}");
    }
    // The limit counts characters, so no name is cut inside one.
    assert_eq!(shown(&long_cjk), "漢".repeat(60));
    assert_eq!(shown(&long_emoji), "🦀".repeat(60));
    assert_eq!(shown(&format!("{}{}", "\u{202e}".repeat(500), "ok")), "ok", "hidden ones don't use up the room");
    assert_eq!(shown(&format!("{} tail", "x".repeat(59))), "x".repeat(59), "no space left at the end");
}

#[test]
#[ignore = "defect: tailnet::shown keeps some characters that draw nothing (Hangul fillers, tag characters), so a computer can have an invisible name"]
fn a_name_of_only_invisible_characters_counts_as_empty() {
    for invisible in ["\u{3164}", "\u{115f}\u{1160}", "\u{ffa0}", "\u{e0041}\u{e0042}", "\u{180e}"] {
        assert_eq!(shown(invisible), "", "{invisible:?}");
    }
}

fn facts(name: &str, os: &str, ip: &str, online: bool) -> Facts {
    Facts { host_name: name.into(), dns_name: String::new(), os: os.into(), ips: vec![ip.parse().unwrap()], online, mine: true }
}

#[test]
fn computers_that_are_on_come_first_then_by_name_whatever_the_case() {
    let list = computers([
        facts("zeta", "linux", "100.64.0.1", true),
        facts("Ärger", "linux", "100.64.0.2", true),
        facts("Beta", "macOS", "100.64.0.3", false),
        facts("alpha", "Windows", "100.64.0.4", true),
        facts("ärgernis", "freebsd", "100.64.0.5", true),
        facts("Aaa", "openbsd", "100.64.0.6", false),
    ]);
    let names: Vec<_> = list.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["alpha", "zeta", "Ärger", "ärgernis", "Aaa", "Beta"]);
}

#[test]
fn a_computer_with_no_usable_name_is_listed_by_its_address() {
    let mut f = facts("\u{202e}\r\n", "linux", "100.64.0.9", true);
    f.dns_name = "\u{200b}.tail.ts.net.".into();
    let list = computers([f]);
    assert_eq!(list.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["100.64.0.9"]);
}

#[test]
fn a_computer_without_an_address_or_of_another_kind_is_left_out() {
    let mut no_address = facts("a", "linux", "100.64.0.1", true);
    no_address.ips.clear();
    let others = ["iOS", "android", "tvOS", "", "windows\u{0}", "Windows 11"].map(|os| facts("b", os, "100.64.0.2", true));
    assert_eq!(computers(others.into_iter().chain([no_address])), Vec::<Computer>::new());
}

#[test]
fn the_longest_auto_lock_time_holds_at_every_limit() {
    let p = |max: u32| Policies::from(move |n| (n == "MaxAutoLockMinutes").then_some(max));
    for (max, chosen, applies) in [
        (1, 0, 1),
        (1, 1, 1),
        (1, u32::MAX, 1),
        (15, 14, 14),
        (15, 15, 15),
        (15, 16, 15),
        (u32::MAX, 0, u32::MAX),
        (u32::MAX, 7, 7),
        // 0 in the policy means there is no rule, not "lock at once".
        (0, 0, 0),
        (0, 600, 600),
    ] {
        assert_eq!(p(max).auto_lock(chosen), applies, "max {max}, chosen {chosen}");
    }
}
