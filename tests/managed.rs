//! The organisation's rules as the iPad app gives them, through its C calls.
//! One test in a program of its own: the rules hold for the whole program.

use std::ffi::c_void;

use rustremote::ffi::*;
use serde_json::{json, Value};

fn s(t: &str) -> RrStr {
    RrStr { data: t.as_ptr(), len: t.len() }
}

const NONE: RrStr = RrStr { data: std::ptr::null(), len: 0 };

fn take(r: RrReply) -> (i32, String) {
    let text = if r.body.data.is_null() { String::new() } else { String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(r.body.data, r.body.len) }).into_owned() };
    unsafe { rr_bytes_free(r.body) };
    (r.status, text)
}

fn ok(r: RrReply) -> Value {
    let (status, text) = take(r);
    assert_eq!(status, RR_OK, "{text}");
    serde_json::from_str(&text).unwrap_or_default()
}

fn set(rules: Value) -> Value {
    ok(unsafe { rr_policy_set(s(&rules.to_string())) })
}

fn save(session: Value, password: &str) -> (i32, String) {
    take(unsafe { rr_session_save(s(&session.to_string()), s(password)) })
}

extern "C" fn wake(_: *mut c_void, _: i32) {}

fn connect(id: &str, login: Option<(&str, &str)>, remember: bool) -> (i32, String) {
    let json = json!({ "id": id, "view": {} }).to_string();
    let (user, password) = login.map_or((NONE, NONE), |(u, p)| (s(u), s(p)));
    take(unsafe { rr_screen_open(s(&json), user, password, remember, wake, std::ptr::null_mut()) })
}

fn screen_of(body: &str) -> u64 {
    serde_json::from_str::<Value>(body).unwrap()["screen"].as_u64().unwrap()
}

#[test]
fn rules_from_device_management_are_kept() {
    let dir = std::env::temp_dir().join(format!("rustremote-managed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("RUSTREMOTE_DATA_DIR", &dir);
    ok(unsafe { rr_vault_create(s("four unrelated made up words")) });
    ok(rr_vault_set_auto_lock(60));

    // Set up before any rule: a session with a saved password, on this computer
    // and at a port nothing answers.
    let session = json!({ "name": "Mac", "protocol": "Vnc", "host": "127.0.0.1", "port": 1, "username": "someone", "vnc": { "live": false } });
    let (status, body) = save(session, "made-up");
    assert_eq!(status, RR_OK, "{body}");
    let id = serde_json::from_str::<Value>(&body).unwrap()["id"].as_str().unwrap().to_string();
    let (status, body) = connect(&id, None, false);
    assert_eq!(status, RR_OK, "the saved password is used: {body}");
    let open = screen_of(&body);
    assert!(!unsafe { rr_screen_send_clipboard(open, s("here")) }, "not connected: the app would type it");

    let now = set(Value::Null);
    assert_eq!((now["any"].as_bool(), now["changed"].as_bool()), (Some(false), Some(false)));

    let now = set(json!({ "MaxAutoLockMinutes": 5, "DisableClipboard": true, "DisablePasswordSaving": "yes" }));
    assert_eq!((now["changed"].as_bool(), now["no_saved_passwords"].as_bool(), now["max_auto_lock"].as_u64()), (Some(true), Some(true), Some(5)));
    assert_eq!(now["rules"].as_array().unwrap().len(), 3);

    // Auto-lock: capped, whatever was chosen, also "never".
    let lock = || ok(rr_vault_state())["open"]["auto_lock_minutes"].as_u64();
    assert_eq!(lock(), Some(5));
    ok(rr_vault_set_auto_lock(0));
    assert_eq!(lock(), Some(5));

    // Clipboard: nothing goes either way, also on a connection opened before.
    assert!(unsafe { rr_screen_send_clipboard(open, s("here")) }, "swallowed, not typed");
    rr_screen_close(open);

    // Passwords: the one saved earlier isn't used, and none is saved now.
    let (status, body) = connect(&id, None, false);
    assert_eq!(status, RR_NEEDS_LOGIN, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["can_remember"], false);
    let (status, body) = connect(&id, Some(("someone", "typed")), true);
    assert_eq!(status, RR_OK, "a typed password still connects: {body}");
    rr_screen_close(screen_of(&body));
    let (status, text) = save(json!({ "id": id }), "another");
    assert!(status == RR_ERROR && text.contains("Your organization's policy"), "{text}");
    let (status, text) = take(unsafe { rr_session_set_key(s(&id), s("-----BEGIN OPENSSH PRIVATE KEY-----\nmade up")) });
    assert!(status == RR_ERROR && text.contains("Your organization's policy"), "{text}");
    let (status, text) = take(unsafe { rr_tailnet_set_key(s("tskey-api-made-up0000CNTRL-made0000000000000000000000000")) });
    assert_eq!(status, RR_ERROR, "{text}");

    // Lifted: the choice and the password from before are back.
    let now = set(json!({}));
    assert_eq!((now["changed"].as_bool(), now["any"].as_bool()), (Some(true), Some(false)));
    assert_eq!(lock(), Some(0));
    let (status, body) = connect(&id, None, false);
    assert_eq!(status, RR_OK, "{body}");
    rr_screen_close(screen_of(&body));

    // Nonsense restricts everything.
    let now = ok(unsafe { rr_policy_set(s("not json")) });
    assert_eq!(now["rules"].as_array().unwrap().len(), 8);
    let (status, text) = take(unsafe { rr_export(true, s("four unrelated made up words"), s("another four made up words")) });
    assert!(status == RR_ERROR && text.contains("Your organization's policy"), "{text}");

    rr_vault_lock();
    let _ = std::fs::remove_dir_all(&dir);
}
