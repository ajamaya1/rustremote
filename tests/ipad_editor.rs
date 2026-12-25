//! The iPad's session editor and commands: what a desktop made comes back
//! unchanged, and the commands are the desktop's.

use rustremote::ffi::*;
use rustremote::store::{Protocol, RdpNetwork, Session};
use rustremote::tuning::Quality;
use serde_json::{json, Value};

fn text(t: &str) -> RrStr {
    RrStr { data: t.as_ptr(), len: t.len() }
}

/// The answer to a call, which must have worked.
fn ok(r: RrReply) -> Value {
    let body = if r.body.data.is_null() { Vec::new() } else { unsafe { std::slice::from_raw_parts(r.body.data, r.body.len) }.to_vec() };
    unsafe { rr_bytes_free(r.body) };
    assert_eq!(r.status, RR_OK, "{}", String::from_utf8_lossy(&body));
    if body.is_empty() { Value::Null } else { serde_json::from_slice(&body).unwrap() }
}

fn ask(question: Value) -> Value {
    ok(unsafe { rr_editor(text(&question.to_string())) })
}

fn save(session: &Value, password: &str) -> String {
    ok(unsafe { rr_session_save(text(&session.to_string()), text(password)) })["id"].as_str().unwrap().to_string()
}

fn saved(id: &str) -> Value {
    let all = ok(rr_sessions());
    all["sessions"].as_array().unwrap().iter().find(|s| s["id"] == id).unwrap().clone()
}

/// One of each type, with nothing left as it starts.
fn desktop_made() -> Vec<Session> {
    let mut all = Vec::new();
    for (n, protocol) in [Protocol::Vnc, Protocol::Rdp, Protocol::Ssh, Protocol::CloudPc].into_iter().enumerate() {
        let mut s = Session {
            id: format!("00000000000000{n:02}"),
            name: format!("Made on a computer {n}"),
            group: "Office".into(),
            protocol,
            host: "pc.example.com".into(),
            port: 1234,
            username: "someone".into(),
            domain: "COMPANY".into(),
            notes: "two\nlines".into(),
            ..Session::default()
        };
        let v = &mut s.vnc;
        (v.no_swap, v.view_only, v.clipboard, v.allow_public, v.allow_old_login, v.live, v.quality) = (true, true, false, true, true, false, Quality::Cellular);
        let r = &mut s.rdp;
        (r.fullscreen, r.width, r.height, r.dynamic_resolution, r.multimon, r.clipboard, r.sound) = (true, 1600, 900, false, true, false, false);
        (r.admin, r.ignore_cert, r.allow_no_nla, r.auto_reconnect, r.h264, r.network) = (true, true, true, false, true, RdpNetwork::VerySlow);
        r.gateway = "gw.example.com".into();
        r.extra_args = "/drive:share,C:\\Share".into();
        let h = &mut s.ssh;
        h.identity_file = "C:\\Users\\someone\\.ssh\\id".into();
        h.jump_host = "me@jump.example.com".into();
        h.forwards = "L 8080:localhost:80\nD 1080".into();
        (h.compression, h.keepalive, h.auto_reconnect, h.forward_agent, h.legacy_algorithms) = (true, false, false, true, true);
        h.tmux_session = "main".into();
        h.remote_command = "htop".into();
        h.extra_args = "-o A=b".into();
        (s.cloud.stay_signed_in, s.cloud.windows_account) = (true, true);
        all.push(s);
    }
    all
}

#[test]
fn the_editor_keeps_everything_and_the_commands_are_the_desktops() {
    let dir = std::env::temp_dir().join(format!("rr-editor-{}", std::process::id()));
    std::env::set_var("RUSTREMOTE_DATA_DIR", &dir);
    ok(unsafe { rr_vault_create(text("correct horse battery")) });
    let made: Vec<String> = desktop_made().iter().map(|s| save(&serde_json::to_value(s).unwrap(), "test-login")).collect();
    for (id, s) in made.iter().zip(desktop_made()) {
        let mut now = saved(id);
        let fields = now.as_object_mut().unwrap();
        fields.remove("has_password");
        fields.remove("has_key");
        assert_eq!(now, serde_json::to_value(s).unwrap(), "stored as the desktop wrote it");
    }

    commands();
    copies(&made[2]);
    round_trip(&made);

    rr_vault_lock();
    let _ = std::fs::remove_dir_all(dir);
}

fn commands() {
    let words = ask(json!({ "do": "words" }));
    let groups = words["commands"].as_array().unwrap();
    let names: Vec<&str> = groups.iter().map(|g| g["group"].as_str().unwrap()).collect();
    assert_eq!(names, ["Apps & windows", "System", "Screenshots (saved on the Mac)", "Control key (Terminal and editors)"]);
    let all: Vec<&Value> = groups.iter().flat_map(|g| g["items"].as_array().unwrap()).collect();
    assert_eq!(all.len(), 26);
    let table: Vec<_> = rustremote::mac_keys::MAC_MENU.iter().flat_map(|(_, c)| c.iter()).collect();
    for (shown, c) in all.iter().zip(table) {
        assert_eq!((shown["label"].as_str(), shown["key"].as_u64(), shown["mods"].as_array().map(Vec::len)), (Some(c.label), Some(c.key.into()), Some(c.mods.len())));
    }
    assert_eq!(words["qualities"][0], json!({ "value": "Auto", "label": Quality::Auto.label() }));
    assert_eq!(words["networks"].as_array().unwrap().len(), RdpNetwork::ALL.len());

    assert_eq!(ask(json!({ "do": "key", "name": "F5" })), 0xffc2);
    assert_eq!(ask(json!({ "do": "key", "name": "nonsense" })), 0);
    let typed = |t: &str| ask(json!({ "do": "address", "text": t, "port": 3389 }));
    assert_eq!(typed(" pc:3390 "), json!({ "host": "pc", "port": 3390 }));
    assert_eq!(typed("pc"), json!({ "host": "pc", "port": 3389 }));
    assert_eq!(typed("fe80::1"), json!({ "host": "fe80::1", "port": 3389 }));
    assert_eq!(typed("[::1]:22"), json!({ "host": "::1", "port": 22 }));
    assert_eq!(typed("two words"), Value::Null);
    assert_eq!(typed(" "), Value::Null);
}

/// Duplicate and Move to folder keep every setting.
fn copies(id: &str) {
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nmade up\n-----END OPENSSH PRIVATE KEY-----";
    ok(unsafe { rr_session_set_key(text(id), text(key)) });
    let first = ask(json!({ "do": "duplicate", "id": id }))["id"].as_str().unwrap().to_string();
    let second = ask(json!({ "do": "duplicate", "id": id }))["id"].as_str().unwrap().to_string();
    let (from, mut copy) = (saved(id), saved(&first));
    assert_eq!(copy["name"], format!("{} (copy)", from["name"].as_str().unwrap()));
    assert_eq!(saved(&second)["name"], format!("{} (copy) 2", from["name"].as_str().unwrap()));
    assert!(copy["has_password"] == true && copy["has_key"] == true);
    (copy["id"], copy["name"]) = (from["id"].clone(), from["name"].clone());
    assert_eq!(copy, from);

    save(&json!({ "id": first, "group": "Home" }), "");
    let mut moved = saved(&first);
    assert_eq!(moved["group"], "Home");
    (moved["id"], moved["name"], moved["group"]) = (from["id"].clone(), from["name"].clone(), from["group"].clone());
    assert_eq!(moved, from);
    for id in [first, second] {
        ok(unsafe { rr_session_delete(text(&id)) });
    }
}

#[cfg(not(target_os = "macos"))]
fn round_trip(_: &[String]) {
    println!("The round trip through the iPad's own code needs swiftc: run on the Mac.");
}

/// Through the app's own `Session`, compiled for this Mac: decoded as the app
/// loads it, encoded as the app saves it.
#[cfg(target_os = "macos")]
fn round_trip(made: &[String]) {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let model = include_str!("../ios/RustRemote/Model.swift");
    let part = |from: &str, to: &str| {
        let start = model.find(from).unwrap_or_else(|| panic!("{from} has moved"));
        &model[start..start + model[start..].find(to).unwrap_or_else(|| panic!("{to} has moved"))]
    };
    let code = format!(
        "import Foundation\n{}\n{}\n{}",
        part("enum Kind:", "struct Login:"),
        part("extension String {", "@MainActor"),
        r#"
enum Core {
    static func json(_ f: [String: Any]) -> String { String(decoding: try! JSONSerialization.data(withJSONObject: f), as: UTF8.self) }
}
let decoder = JSONDecoder()
decoder.keyDecodingStrategy = .convertFromSnakeCase
print(try decoder.decode(Session.self, from: FileHandle.standardInput.readDataToEndOfFile()).json)
"#
    );
    let dir = std::env::temp_dir().join(format!("rr-swift-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.swift"), code).unwrap();
    let built = match Command::new("xcrun").args(["swiftc", "-o"]).arg(dir.join("ipad")).arg(dir.join("main.swift")).output() {
        Ok(o) => o,
        Err(e) => return println!("No Swift here, so no round trip: {e}"),
    };
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));

    for id in made {
        let before = saved(id);
        let mut run = Command::new(dir.join("ipad")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        run.stdin.take().unwrap().write_all(before.to_string().as_bytes()).unwrap();
        let out = run.wait_with_output().unwrap();
        assert!(out.status.success());
        let sent: Value = serde_json::from_slice(&out.stdout).unwrap();
        // What the editor shows went through the app, not past it.
        for shown in [
            "/domain", "/vnc/quality", "/rdp/network", "/rdp/width", "/rdp/height", "/rdp/dynamic_resolution", "/rdp/auto_reconnect", "/rdp/ignore_cert",
            "/ssh/forwards", "/ssh/remote_command", "/ssh/keepalive", "/ssh/compression",
        ] {
            assert_eq!(sent.pointer(shown), before.pointer(shown), "{shown}");
        }
        save(&sent, "");
        assert_eq!(saved(id), before, "saved again on the iPad");
    }
    let _ = std::fs::remove_dir_all(dir);
}
