//! The C interface, used the way the app uses it, against a made-up Mac.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver, Sender};

use super::*;

#[path = "ffi_vault_tests.rs"]
mod care;

pub(super) const MASTER: &str = "correct horse battery";
const LOGIN: &str = "test-login";

/// These tests share the open vault and the data folder: one at a time.
static ONE: Mutex<()> = Mutex::new(());

pub(super) struct Home(#[allow(dead_code)] MutexGuard<'static, ()>, pub(super) std::path::PathBuf);

/// A fresh, empty data folder.
pub(super) fn home() -> Home {
    let one = lock(&ONE);
    let dir = std::env::temp_dir().join(format!("rr-ffi-{}", store::new_id()));
    std::env::set_var("RUSTREMOTE_DATA_DIR", &dir);
    *lock(&WRONG) = (0, None);
    Home(one, dir)
}

impl Drop for Home {
    fn drop(&mut self) {
        rr_vault_lock();
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

pub(super) const FAST: KdfParams = KdfParams { m_kib: 64, t: 1, p: 1 };

pub(super) fn s(t: &str) -> RrStr {
    RrStr { data: t.as_ptr(), len: t.len() }
}
pub(super) const NONE: RrStr = RrStr { data: std::ptr::null(), len: 0 };

/// Takes a reply apart and frees it, as the app does.
pub(super) fn take(r: RrReply) -> (i32, String) {
    let body = String::from_utf8(unsafe { bytes(RrStr { data: r.body.data, len: r.body.len }) }.to_vec()).unwrap();
    unsafe { rr_bytes_free(r.body) };
    (r.status, body)
}

pub(super) fn ok(r: RrReply) -> Value {
    let (status, body) = take(r);
    assert_eq!(status, RR_OK, "{body}");
    if body.is_empty() { Value::Null } else { serde_json::from_str(&body).unwrap() }
}

extern "C" fn no_wake(_: *mut c_void, _: i32) {}

#[test]
fn a_panic_and_bad_input_become_errors() {
    assert_eq!(take(reply(|| panic!("boom"))).0, RR_PANIC);
    assert!(!quiet(|| -> bool { panic!("boom") }));
    let bad = [0xffu8, 0xfe];
    let bad = RrStr { data: bad.as_ptr(), len: 2 };
    let _h = home();
    for r in unsafe { [rr_vault_create(bad), rr_vault_open(bad, NONE), rr_session_save(bad, NONE), rr_import_open(bad, bad, NONE)] } {
        assert_eq!(take(r).0, RR_ERROR);
    }
    assert_eq!(take(unsafe { rr_session_save(s("not json"), NONE) }).0, RR_ERROR);
    unsafe { rr_bytes_free(RrBytes { data: std::ptr::null_mut(), len: 0 }) };
    // Numbers that were never given out.
    assert_eq!(take(rr_screen_state(u64::MAX)).0, RR_ERROR);
    rr_screen_close(u64::MAX);
    rr_screen_key(u64::MAX, true, 0x61);
    assert_eq!(take(rr_import_apply(u64::MAX, true)).0, RR_ERROR);
}

#[test]
fn everything_is_refused_while_locked() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    rr_vault_lock();
    for r in unsafe {
        [
            rr_sessions(),
            rr_session_save(s("{}"), NONE),
            rr_session_delete(s("a")),
            rr_credential_save(s("{}"), NONE),
            rr_folder_rename(s("a"), s("b")),
            rr_vault_set_auto_lock(1),
            rr_vault_remove_passkey(0),
            rr_screen_open(s(r#"{"host":"127.0.0.1"}"#), NONE, NONE, false, no_wake, std::ptr::null_mut()),
        ]
    } {
        assert_eq!(take(r).0, RR_LOCKED);
    }
}

#[test]
fn the_vault_opens_slows_down_and_locks() {
    let _h = home();
    let state = || ok(rr_vault_state());
    assert_eq!(state()["exists"], false);
    assert_eq!(take(unsafe { rr_vault_create(s("short")) }).0, RR_ERROR);
    create(MASTER, FAST).unwrap();
    assert!(state()["exists"] == true && state()["open"].is_object());
    rr_vault_lock();
    assert!(state()["open"].is_null());

    let open = |pw: &str| take(unsafe { rr_vault_open(s(pw), NONE) }).0;
    for _ in 0..3 {
        assert_eq!(open("wrong password"), RR_WRONG_PASSWORD);
    }
    assert_eq!(open(MASTER), RR_WAIT, "even the right one has to wait");
    assert!(state()["wait_seconds"].as_u64().unwrap() > 0);
    *lock(&WRONG) = (0, None);
    assert_eq!(open(MASTER), RR_OK);

    // The app went to the background while the key was being derived.
    let before = LOCKS.load(Ordering::Acquire);
    let v = Vault::open(&store::data_dir(), MASTER).unwrap();
    rr_vault_lock();
    assert_eq!(install(v, before).unwrap_err().0, RR_LOCKED);
    assert!(state()["open"].is_null());
}

/// Stands in for Face ID: the secret depends on the key and the challenge.
#[test]
fn a_passkey_opens_the_vault() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let secret = |c: &[u8; 32]| Zeroizing::new(std::array::from_fn(|i| c[i] ^ 0x5c));
    vault::with(|v| {
        let c = v.passkey_challenge();
        v.add_passkey("Test", &c, &passkey::Created { id: vec![1; 40], secret: secret(&c) }).unwrap();
    });
    assert_eq!(ok(rr_vault_state())["open"]["passkeys"][0]["name"], "Test");
    rr_vault_lock();
    assert_eq!(open_passkey(|_, _| anyhow::bail!(passkey::CANCELLED)).unwrap_err().0, RR_CANCELLED);
    assert!(ok(rr_vault_state())["open"].is_null());
    open_passkey(|c, _| Ok((0, secret(c)))).unwrap();
    ok(rr_vault_remove_passkey(0));
    assert_eq!(ok(rr_vault_state())["open"]["passkeys"], json!([]));
}

#[test]
fn sessions_keep_what_the_app_does_not_show() {
    let h = home();
    create(MASTER, FAST).unwrap();
    let id = ok(unsafe { rr_session_save(s(r#"{"name":"One","protocol":"Vnc","host":"mac.local","port":5900,"group":" Home ","rdp":{"gateway":"gw"}}"#), s("pw-one")) })["id"].as_str().unwrap().to_string();
    assert!(good_id(&id));
    let patch = json!({ "id": id, "name": "Two", "vnc": { "view_only": true } }).to_string();
    ok(unsafe { rr_session_save(s(&patch), NONE) });
    let all = ok(rr_sessions());
    let one = &all["sessions"][0];
    assert_eq!((one["name"].as_str(), one["group"].as_str(), one["rdp"]["gateway"].as_str()), (Some("Two"), Some("Home"), Some("gw")));
    assert_eq!((&one["vnc"]["view_only"], &one["vnc"]["clipboard"], &one["vnc"]["allow_old_login"], &one["has_password"]), (&json!(true), &json!(true), &json!(false), &json!(true)));
    assert!(!all.to_string().contains("pw-one"), "passwords never come out");
    // A wrong type changes nothing.
    assert_eq!(take(unsafe { rr_session_save(s(&json!({ "id": id, "port": "x" }).to_string()), NONE) }).0, RR_ERROR);
    ok(unsafe { rr_folder_rename(s("Home"), s("Flat")) });
    assert_eq!(ok(rr_sessions())["sessions"][0]["group"], "Flat");

    let c = ok(unsafe { rr_credential_save(s(r#"{"name":"Admin","username":"root"}"#), s("pw-admin")) })["id"].clone();
    ok(unsafe { rr_session_save(s(&json!({ "id": id, "credential_id": c }).to_string()), NONE) });
    ok(unsafe { rr_credential_delete(s(c.as_str().unwrap())) });
    let all = ok(rr_sessions());
    assert!(all["sessions"][0]["credential_id"].is_null() && all["credentials"] == json!([]));

    ok(unsafe { rr_session_forget_password(s(&id)) });
    assert_eq!(ok(rr_sessions())["sessions"][0]["has_password"], false);
    ok(unsafe { rr_session_delete(s(&id)) });
    rr_vault_lock();
    ok(unsafe { rr_vault_open(s(MASTER), NONE) });
    assert_eq!(ok(rr_sessions())["sessions"], json!([]));
    let file = std::fs::read(vault::vault_path(&h.1)).unwrap();
    assert!(!file.windows(6).any(|w| w == b"pw-one"));
}

#[test]
fn an_export_from_the_desktop_comes_in() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    ok(unsafe { rr_session_save(s(r#"{"name":"From the desktop"}"#), s("pw")) });
    let export = "purple ladder seventeen";
    let file = vault::with(|v| vault::seal_export(&v.export_plain(true).unwrap(), export, FAST).unwrap()).unwrap();
    let file = RrStr { data: file.as_ptr(), len: file.len() };
    let id = ok(rr_sessions())["sessions"][0]["id"].as_str().unwrap().to_string();
    ok(unsafe { rr_session_delete(s(&id)) });

    let (code, why) = take(unsafe { rr_import_open(file, s("wrong"), NONE) });
    assert!(code == RR_ERROR && why.contains("Wrong password"), "{why}");
    let c = ok(unsafe { rr_import_open(file, s(export), NONE) });
    assert_eq!((&c["sessions"], &c["passwords"], &c["existing"]), (&json!(1), &json!(1), &json!(0)));
    let n = c["id"].as_u64().unwrap();
    assert_eq!(ok(rr_import_apply(n, false))["sessions"], 1);
    assert_eq!(take(rr_import_apply(n, false)).0, RR_ERROR, "only once");
    assert_eq!(ok(rr_sessions())["sessions"][0]["has_password"], true);

    let n = ok(unsafe { rr_import_open(file, s(export), NONE) })["id"].as_u64().unwrap();
    rr_vault_lock();
    ok(unsafe { rr_vault_open(s(MASTER), NONE) });
    assert_eq!(take(rr_import_apply(n, false)).0, RR_ERROR, "locking forgets it");
}

#[test]
fn tailscale_computers_are_listed() {
    let list = |t: &str| ok(unsafe { rr_tailnet_list(s(t)) });
    let said = r#"{"seq":3,"state":"Running","url":"","problem":"","name":"ipad","status":{"BackendState":"Running","Self":{"UserID":1},"Peer":{
        "a":{"HostName":"Studio","DNSName":"studio.t.ts.net.","OS":"macOS","TailscaleIPs":["100.64.0.5"],"Online":true,"UserID":1},
        "b":{"HostName":"phone","DNSName":"phone.t.ts.net.","OS":"iOS","TailscaleIPs":["100.64.0.6"],"Online":true,"UserID":1},
        "c":{"HostName":"b\u202eox\u0000\r\n","DNSName":"","OS":"windows","TailscaleIPs":["100.64.0.7"],"Online":false,"UserID":2}}}}"#;
    let l = list(said);
    let c = l.as_array().unwrap().iter().find(|c| c["host"] == "100.64.0.5").unwrap();
    assert_eq!((&c["name"], &c["protocol"], &c["online"], &c["mine"]), (&json!("Studio"), &json!("Vnc"), &json!(true), &json!(true)));
    let c = l.as_array().unwrap().iter().find(|c| c["host"] == "100.64.0.7").unwrap();
    assert_eq!((&c["name"], &c["protocol"], &c["online"], &c["mine"]), (&json!("box"), &json!("Rdp"), &json!(false), &json!(false)));
    assert_eq!(l.as_array().unwrap().len(), 2, "not the phone: {l}");
    for t in ["", "{", "[]", r#"{"state":"NeedsLogin"}"#, r#"{"status":null}"#, r#"{"status":5}"#, r#"{"status":{"Peer":{"a":{"TailscaleIPs":["8.8.8.8"]}}}}"#] {
        assert_eq!(list(t), json!([]), "{t}");
    }
}

#[test]
fn a_computer_nearby_is_listed_once() {
    let known = json!(["studio.t.ts.net", "studio", " Attic.local "]).to_string();
    let near = |name: &str, ip: &str| json!({ "name": name, "service": "_rfb._tcp", "host": format!("{name}.local."), "ips": [ip], "port": 5900 });
    let heard = json!([near("Studio", "10.0.0.5"), near("attic", "10.0.0.6"), near("Den", "10.0.0.7")]).to_string();
    let found = ok(unsafe { rr_nearby(s(&heard), s(&known)) });
    assert_eq!(found, json!([{ "name": "Den", "ip": "10.0.0.7", "host": "den.local", "ways": [{ "protocol": "Vnc", "port": 5900 }] }]));
}

// ---------------------------------------------------------- a made-up Mac ---

const SIZE: (usize, usize) = (1440, 900);

/// Something like a desktop: wallpaper, a menu bar, a window and a dock.
fn desktop() -> Vec<u32> {
    let (w, h) = SIZE;
    let mix = |a: u32, b: u32, t: usize| (0..3).fold(0, |c, i| c | (((a >> (8 * i) & 255) as usize * (1000 - t) + (b >> (8 * i) & 255) as usize * t) / 1000) << (8 * i)) as u32;
    let mut p: Vec<u32> = (0..w * h).map(|i| mix(0x8fa6bd, 0x3d5168, (i / w) * 600 / h + (i % w) * 400 / w)).collect();
    let mut block = |x: usize, y: usize, bw: usize, bh: usize, c: u32| (y..y + bh).for_each(|r| p[r * w + x..r * w + x + bw].fill(c));
    block(0, 0, w, 28, 0xe9ecef);
    for (i, bw) in [18, 60, 40, 46, 52].into_iter().enumerate() {
        block(20 + i * 74, 9, bw, 10, 0x55606c);
    }
    block(300, 150, 840, 520, 0xf6f7f8);
    block(300, 150, 840, 36, 0xdfe3e7);
    for (i, c) in [0xe0675c, 0xe3b341, 0x5fa86a].into_iter().enumerate() {
        block(316 + i * 24, 161, 14, 14, c);
    }
    block(300, 186, 200, 484, 0xebedf0);
    for i in 0..9 {
        block(324, 212 + i * 34, 110 + (i * 37) % 50, 10, 0x9aa5b1);
        block(536, 216 + i * 44, 300 + (i * 131) % 260, 12, if i == 0 { 0x55728c } else { 0xc2c9d1 });
    }
    block(420, 806, 600, 74, 0xd5dbe2);
    for i in 0..8 {
        block(436 + i * 73, 817, 52, 52, [0x6d8aa6, 0x8aae91, 0xb7a27a, 0x9a8bb0, 0xa9c0d4, 0x7f9a86, 0xb08a86, 0x7c8794][i]);
    }
    p
}

fn rect(px: &[u32], x: usize, y: usize, w: usize, h: usize) -> Vec<u8> {
    let mut m: Vec<u8> = [x, y, w, h].iter().flat_map(|v| (*v as u16).to_be_bytes()).collect();
    m.extend(rfb::ENC_RAW.to_be_bytes());
    for row in y..y + h {
        m.extend(px[row * SIZE.0 + x..][..w].iter().flat_map(|p| p.to_le_bytes()));
    }
    m
}

/// Logs in with type 33, shows the desktop, marks clicks and reports input.
fn serve(mut c: TcpStream, heard: &Sender<Vec<u8>>) -> std::io::Result<()> {
    let n = |c: &mut TcpStream, n: usize| -> std::io::Result<Vec<u8>> {
        let mut v = vec![0; n];
        c.read_exact(&mut v)?;
        Ok(v)
    };
    c.write_all(b"RFB 003.889\n")?;
    n(&mut c, 12)?;
    c.write_all(&[2, 30, 33])?;
    if hp::login_server::accept(&mut c, LOGIN).is_err() {
        return Ok(());
    }
    n(&mut c, 1)?;
    let mut init: Vec<u8> = [SIZE.0, SIZE.1].iter().flat_map(|v| (*v as u16).to_be_bytes()).collect();
    init.extend(crate::tuning::PixelFormat::RGB888.to_bytes());
    init.extend([0, 0, 0, 8]);
    init.extend(b"Test Mac");
    c.write_all(&init)?;
    let mut px = desktop();
    let (mut first, mut asked) = (true, false);
    let mut news: Vec<Vec<u8>> = Vec::new();
    loop {
        let kind = n(&mut c, 1)?[0];
        let rest = match kind {
            0 => n(&mut c, 19)?,
            2 => {
                let h = n(&mut c, 3)?;
                n(&mut c, 4 * u16::from_be_bytes([h[1], h[2]]) as usize)?
            }
            3 => n(&mut c, 9)?,
            4 => n(&mut c, 7)?,
            5 => n(&mut c, 5)?,
            6 => {
                let h = n(&mut c, 7)?;
                n(&mut c, u32::from_be_bytes(h[3..].try_into().unwrap()) as usize)?
            }
            _ => return Ok(()),
        };
        if kind == 3 {
            asked = true;
            if first {
                news.push(rect(&px, 0, 0, SIZE.0, SIZE.1));
                first = false;
            }
        }
        if kind == 5 && rest[0] & 7 != 0 {
            // A mark where the click landed: blue for left, red for right.
            let (x, y) = (u16::from_be_bytes([rest[1], rest[2]]) as usize, u16::from_be_bytes([rest[3], rest[4]]) as usize);
            let (x, y) = (x.clamp(8, SIZE.0 - 8) - 8, y.clamp(8, SIZE.1 - 8) - 8);
            let colour = if rest[0] & 4 != 0 { 0xb5524a } else { 0x2f6097 };
            (y..y + 16).for_each(|r| px[r * SIZE.0 + x..][..16].fill(colour));
            news.push(rect(&px, x, y, 16, 16));
        }
        if matches!(kind, 4..=6) {
            let _ = heard.send([&[kind][..], &rest].concat());
        }
        if asked && !news.is_empty() {
            c.write_all(&[&[0, 0][..], &(news.len() as u16).to_be_bytes(), &news.concat()].concat())?;
            news.clear();
            asked = false;
        }
    }
}

fn mac(at: &str) -> (u16, Receiver<Vec<u8>>) {
    let l = TcpListener::bind(at).unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || serve(c, &tx));
        }
    });
    (port, rx)
}

/// For trying the app in the simulator: a Mac on port 5999 that says what it hears.
#[test]
#[ignore = "writes a file to import in the app, to the path in RR_EXPORT_TO"]
fn an_export_to_try() {
    let _home = home();
    create(MASTER, FAST).unwrap();
    for (name, kind, folder) in [("Office PC", "Rdp", "Work"), ("Web server", "Ssh", "Work"), ("Studio Mac", "Vnc", "")] {
        let j = json!({ "name": name, "protocol": kind, "host": "192.0.2.7", "group": folder, "username": "someone" }).to_string();
        ok(unsafe { rr_session_save(s(&j), s("not a real password")) });
    }
    let file = vault::with(|v| vault::seal_export(&v.export_plain(true).unwrap(), "purple ladder seventeen", FAST).unwrap()).unwrap();
    std::fs::write(std::env::var("RR_EXPORT_TO").unwrap(), file).unwrap();
}

#[test]
#[ignore = "runs until it is stopped"]
fn stand_in() {
    let (port, heard) = mac("127.0.0.1:5999");
    println!("port {port}, any user name, password {LOGIN}");
    for m in heard {
        println!("{m:?}");
    }
}

#[derive(Default)]
struct View {
    size: (usize, usize),
    pixels: Vec<u32>,
}
extern "C" fn on_size(v: *mut c_void, w: usize, h: usize) {
    let v = unsafe { &mut *v.cast::<View>() };
    (v.size, v.pixels) = ((w, h), vec![0; w * h]);
}
extern "C" fn on_rect(v: *mut c_void, x: usize, y: usize, w: usize, h: usize, px: *const u32, stride: usize) {
    let v = unsafe { &mut *v.cast::<View>() };
    for r in 0..h {
        let row = unsafe { std::slice::from_raw_parts(px.add(r * stride), w) };
        v.pixels[(y + r) * v.size.0 + x..][..w].copy_from_slice(row);
    }
}
static WAKES: AtomicU64 = AtomicU64::new(0);
extern "C" fn count(_: *mut c_void, _: i32) {
    WAKES.fetch_add(1, Ordering::Relaxed);
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(20), "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_mac_shows_its_screen_and_takes_input() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let (port, heard) = mac("127.0.0.1:0");
    let session = json!({ "name": "Mac", "protocol": "Vnc", "host": "127.0.0.1", "port": port, "vnc": { "live": false } }).to_string();
    let id = ok(unsafe { rr_session_save(s(&session), NONE) })["id"].clone();
    let one = json!({ "id": id }).to_string();
    let open = |user: RrStr, pw: RrStr| unsafe { rr_screen_open(s(&one), user, pw, true, count, std::ptr::null_mut()) };
    let (code, ask) = take(open(NONE, NONE));
    assert!(code == RR_NEEDS_LOGIN && ask.contains("\"can_remember\":true"), "{ask}");
    let n = ok(open(s("someone"), s(LOGIN)))["screen"].as_u64().unwrap();
    let state = || ok(rr_screen_state(n));
    until("the connection", || state()["status"] == "connected");
    assert_eq!((state()["name"].as_str(), state()["live"].as_bool()), (Some("Test Mac"), Some(false)));
    // Name and password were remembered, so the next time needs no question.
    let saved = &ok(rr_sessions())["sessions"][0];
    assert_eq!((&saved["username"], &saved["has_password"]), (&json!("someone"), &json!(true)));

    let mut v = View::default();
    let frame = |v: &mut View| rr_screen_frame(n, (v as *mut View).cast(), on_size, on_rect);
    until("the picture", || {
        frame(&mut v);
        v.size == SIZE && v.pixels[200 * SIZE.0 + 700] == 0xf6f7f8
    });
    assert!(v.pixels == desktop());

    rr_screen_pointer(n, 0, 100, 50);
    rr_screen_pointer(n, 1, 100, 50);
    rr_screen_pointer(n, 0, 100, 50);
    rr_screen_scroll(n, 0.0, 120.0);
    rr_screen_key(n, true, crate::keys::SUPER_L);
    rr_screen_key(n, false, 0x62); // was never pressed
    unsafe { rr_screen_text(n, s("ü\n")) };
    rr_screen_release_all(n);
    let ptr = |mask: u8| rfb::pointer_event(mask, 100, 50);
    let key = rfb::key_event;
    let want = [ptr(0), ptr(1), ptr(0), ptr(8), ptr(0), ptr(8), ptr(0), key(true, 0xffeb), key(true, 0xfc), key(false, 0xfc), key(true, 0xff0d), key(false, 0xff0d), key(false, 0xffeb)];
    for w in want {
        assert_eq!(heard.recv_timeout(Duration::from_secs(10)).unwrap(), w);
    }
    until("the mark of the click", || {
        frame(&mut v);
        v.pixels[50 * SIZE.0 + 100] == 0x2f6097
    });
    assert_eq!(unsafe { rr_screen_send_clipboard(n, s("hello")) }, RR_CLIP_SENT);
    assert!(heard.recv_timeout(Duration::from_secs(10)).unwrap().ends_with(b"hello"));

    // A new view gets everything again.
    let mut again = View::default();
    rr_screen_redraw(n);
    frame(&mut again);
    assert!(again.pixels == v.pixels);

    rr_screen_close(n);
    let wakes = WAKES.load(Ordering::Relaxed);
    assert!(wakes > 0);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(WAKES.load(Ordering::Relaxed), wakes, "silent once closed");
    assert_eq!(take(rr_screen_state(n)).0, RR_ERROR);
}

#[test]
fn wrong_logins_and_missing_features_are_explained() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let open = |fields: Value, pw: &str| take(unsafe { rr_screen_open(s(&fields.to_string()), s("someone"), s(pw), false, no_wake, std::ptr::null_mut()) });
    for (p, what) in [("Rdp", "RDP"), ("Ssh", "SSH"), ("CloudPc", "365")] {
        if p == "Rdp" && cfg!(not(windows)) {
            continue; // there it works: tests/rdp_core.rs
        }
        let (code, text) = open(json!({ "protocol": p, "host": "x" }), "x");
        assert!(code == RR_NOT_YET && text.contains(what), "{text}");
    }
    assert_eq!(open(json!({ "protocol": "Vnc", "host": " " }), "x").0, RR_ERROR);
    let (port, _heard) = mac("127.0.0.1:0");
    let (code, body) = open(json!({ "protocol": "Vnc", "host": "127.0.0.1", "port": port, "vnc": { "live": false } }), "wrong");
    assert_eq!(code, RR_OK);
    let n = serde_json::from_str::<Value>(&body).unwrap()["screen"].as_u64().unwrap();
    until("the refusal", || ok(rr_screen_state(n))["status"] == "closed");
    let why = ok(rr_screen_state(n))["reason"].to_string();
    assert!(why.contains(hp::REJECTED) || why.contains("password"), "{why}");
    rr_screen_close(n);
}

#[test]
fn an_old_login_is_only_sent_when_allowed() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let mut c = l.accept().unwrap().0;
        c.write_all(b"RFB 003.889\n").unwrap();
        c.read_exact(&mut [0; 12]).unwrap();
        c.write_all(&[1, 30]).unwrap();
        let mut rest = Vec::new();
        let _ = c.read_to_end(&mut rest);
        rest
    });
    let f = json!({ "protocol": "Vnc", "host": "127.0.0.1", "port": port, "vnc": { "live": false } }).to_string();
    let n = ok(unsafe { rr_screen_open(s(&f), s("someone"), s("pw"), false, no_wake, std::ptr::null_mut()) })["screen"].as_u64().unwrap();
    until("the refusal", || ok(rr_screen_state(n))["status"] == "closed");
    assert!(ok(rr_screen_state(n))["reason"].as_str().unwrap().contains("can't prove it is your Mac"));
    assert!(server.join().unwrap().is_empty(), "nothing was sent");
    rr_screen_close(n);
}

/// The same answers the desktop gets, and a sign-in that is kept, wiped or
/// neither, in the order the app goes through it.
#[test]
fn windows_365_follows_the_desktops_rules() {
    use web::*;
    let _h = home();
    create(MASTER, FAST).unwrap();
    let open = |url: &str, main, download| take(unsafe { rr_cloud_may_open(s(url), main, download) });
    assert_eq!(open("https://login.microsoftonline.com/", true, false).0, RR_OK);
    let (code, why) = open("http://windows.cloud.microsoft/", true, false);
    assert!(code == RR_ERROR && why.contains("https"), "{why}");
    let (code, why) = open("https://x.example/a.zip", true, true);
    assert!(code == RR_ERROR && why.contains("this session") && !why.contains("tab"), "{why}");
    assert_eq!(take(unsafe { rr_cloud_may_show(true, NONE) }).0, RR_OK);
    assert_eq!(take(unsafe { rr_cloud_may_show(true, s("attachment; filename=x")) }).0, RR_ERROR);
    let window = |url: &str, sized| take(unsafe { rr_cloud_window(s(url), sized) });
    assert_eq!(window("https://x.example/", true), (RR_OK, "true".into()));
    assert_eq!(window("https://x.example/", false), (RR_OK, "false".into()));
    assert_eq!(window("msauth://x", true).0, RR_ERROR);
    let words = |b: RrBytes| take(RrReply { status: 0, body: b }).1;
    assert_eq!(words(unsafe { rr_cloud_host(s("https://a.example@b.example/x")) }), "b.example");
    for (what, word) in [(RR_USES_CAMERA, "camera"), (RR_USES_LOCATION, "location"), (RR_USES_FILES, "Files")] {
        assert!(words(rr_cloud_refusal(what)).contains(word));
    }

    let start = |id: &str| ok(unsafe { rr_cloud_open(s(&json!({ "id": id }).to_string())) });
    let state = |id: &str| ok(unsafe { rr_cloud_state(s(id)) });
    let to_wipe = || ok(rr_cloud_to_wipe()).as_array().unwrap().len();
    // A session from the desktop, with a field the iPad doesn't show.
    let made = r#"{"name":"Work","protocol":"CloudPc","cloud":{"stay_signed_in":true,"windows_account":true}}"#;
    let id = ok(unsafe { rr_session_save(s(made), NONE) })["id"].as_str().unwrap().to_string();
    assert_eq!(start("nobody")["private"], true, "never keeps what isn't saved");
    let first = start(&id);
    assert!(first["private"] == false && first["wiping"] == false && state(&id)["kept"] == true);
    ok(unsafe { rr_cloud_forget(s(&id)) });
    assert!(start(&id)["wiping"] == true && state(&id)["wiping"] == true && to_wipe() == 1);
    ok(unsafe { rr_cloud_wiped(s(first["key"].as_str().unwrap())) });
    assert!(state(&id)["kept"] == false && to_wipe() == 0);
    // Switched to "sign in each time": the kept one goes.
    assert_eq!(start(&id)["store"], first["store"]);
    ok(unsafe { rr_session_save(s(&json!({ "id": id, "cloud": { "stay_signed_in": false } }).to_string()), NONE) });
    assert!(start(&id)["private"] == true && to_wipe() == 1);
    assert_eq!(ok(rr_sessions())["sessions"][0]["cloud"]["windows_account"], true);
    ok(unsafe { rr_cloud_wiped(s(&id)) });
    // Deleted: the same.
    ok(unsafe { rr_session_save(s(&json!({ "id": id, "cloud": { "stay_signed_in": true } }).to_string()), NONE) });
    start(&id);
    ok(unsafe { rr_session_delete(s(&id)) });
    assert_eq!(ok(rr_cloud_to_wipe())[0]["store"], first["store"]);
    rr_vault_lock();
    assert_eq!(take(unsafe { rr_cloud_open(s(&json!({ "id": id }).to_string())) }).0, RR_LOCKED);
    assert_eq!(to_wipe(), 1, "also while locked");
}

#[test]
fn a_private_key_is_kept_and_goes_with_its_session() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let key = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----";
    let set = |id: &str, key: &str| take(unsafe { rr_session_set_key(s(id), s(key)) }).0;
    assert_eq!(set("nobody", key), RR_ERROR);
    let id = ok(unsafe { rr_session_save(s(r#"{"host":"server","protocol":"Ssh"}"#), NONE) })["id"].as_str().unwrap().to_string();
    let has = || ok(rr_sessions())["sessions"][0]["has_key"].clone();
    assert!(set(&id, "ssh-ed25519 AAAA") == RR_ERROR && has() == false, "that is the public half");
    assert!(set(&id, key) == RR_OK && has() == true);
    assert!(!ok(rr_sessions()).to_string().contains("BEGIN"));
    assert!(set(&id, " ") == RR_OK && has() == false);
    set(&id, key);
    ok(unsafe { rr_session_delete(s(&id)) });
    assert!(!vault::with(|v| v.has_secret(&secrets::session_ssh_key(&id))).unwrap());
}

/// The header is written by hand: same names, same number of arguments, same codes.
#[test]
fn the_header_matches() {
    let header = include_str!("../ios/Core/rustremote.h");
    let code = concat!(include_str!("ffi.rs"), include_str!("ffi_cloud.rs"), include_str!("ffi_editor.rs"), include_str!("ffi_vault.rs"), include_str!("ffi_sync.rs"));
    let args = |t: &str| if t.trim().is_empty() || t.trim() == "void" { 0 } else { t.matches(',').count() + 1 };
    let calls = |t: &str, start: &str| -> std::collections::BTreeMap<String, usize> {
        t.split(start)
            .skip(1)
            .filter_map(|r| {
                let (name, rest) = r.split_once('(')?;
                Some((format!("rr_{name}"), args(rest.split_once(')')?.0)))
            })
            .collect()
    };
    let ours = calls(code, "extern \"C\" fn rr_");
    let mut theirs = std::collections::BTreeMap::new();
    for line in header.lines().filter(|l| !l.starts_with("//") && !l.starts_with("typedef")) {
        theirs.extend(calls(line, " rr_"));
    }
    assert!(ours.len() > 30);
    assert_eq!(ours, theirs);
    for line in code.lines().filter_map(|l| l.strip_prefix("pub const RR_")) {
        let (name, value) = line.trim_end_matches(';').split_once(": i32 = ").unwrap();
        assert!(header.contains(&format!("RR_{name} = {value}")), "{name}");
    }
}

#[test]
fn a_shared_login_only_takes_a_password_for_its_own_name() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let login = store::Credential { id: store::new_id(), name: "Lab".into(), username: "dan".into(), ..Default::default() };
    let key = secrets::credential_key(&login.id);
    change(|st| {
        st.credentials.push(login.clone());
        Ok(())
    })
    .unwrap();
    secrets::set(&key, "old").unwrap();
    let session = Session { credential_id: Some(login.id.clone()), ..Session::default() };
    let typed = |name: &str| Some(Login { username: name.into(), password: zeroize::Zeroizing::new("new".into()) });
    for (name, kept) in [("eve", "old"), ("dan", "new")] {
        assert_eq!(login_for(&session, true, typed(name), true).ok().unwrap().username, name);
        assert_eq!(secrets::get(&key).as_deref(), Some(kept), "{name}");
    }
}

#[test]
fn the_password_of_a_linked_login_is_never_kept() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let link = json!({ "manager": "1password", "item": "x", "title": "Lab" });
    let id = ok(unsafe { rr_credential_save(s(&json!({ "name": "Lab", "username": "dan", "link": link }).to_string()), s("typed")) })["id"].as_str().unwrap().to_string();
    let key = secrets::credential_key(&id);
    assert_eq!(secrets::get(&key), None);
    let session = Session { credential_id: Some(id), ..Session::default() };
    let typed = Login { username: "dan".into(), password: zeroize::Zeroizing::new("typed".into()) };
    assert_eq!(login_for(&session, true, Some(typed), true).ok().unwrap().username, "dan");
    assert_eq!(secrets::get(&key), None);
    let Err(Fail(RR_NEEDS_LOGIN, ask)) = login_for(&session, true, None, false) else { panic!("asks each time") };
    assert!(ask.contains("\"can_remember\":false") && ask.contains("dan"), "{ask}");
}

#[derive(Default)]
struct Video {
    size: (usize, usize),
    /// Where each strip begins, its rows, and its CVPixelBuffer.
    strips: Vec<(usize, usize, usize)>,
}
extern "C" fn on_video(v: *mut c_void, w: usize, h: usize) {
    unsafe { *v.cast::<Video>() = Video { size: (w, h), strips: Vec::new() } };
}
extern "C" fn on_strip(v: *mut c_void, y: usize, rows: usize, buffer: *const c_void) {
    assert!(!buffer.is_null());
    unsafe { &mut *v.cast::<Video>() }.strips.push((y, rows, buffer as usize));
}

/// The iPad's way: the decoder's own pictures, from the recorded video.
#[test]
#[cfg_attr(debug_assertions, ignore = "needs --release")]
fn live_video_is_handed_over_uncopied() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let mac = hp::tests::mac(true);
    let fields = json!({ "protocol": "Vnc", "host": mac.host, "port": mac.port, "video": true }).to_string();
    // It is on by itself, and needs a name.
    assert!(ok(unsafe { rr_screen_open(s(&fields), s(""), s("x"), false, no_wake, std::ptr::null_mut()) })["screen"].is_u64());
    let n = ok(unsafe { rr_screen_open(s(&fields), s("someone"), s(hp::tests::PASSWORD), false, count, std::ptr::null_mut()) })["screen"].as_u64().unwrap();
    if let Err(why) = hp::usable() {
        // As on the desktop: never the unencrypted mode instead.
        until("the reason", || ok(rr_screen_state(n))["status"] == "closed");
        assert!(ok(rr_screen_state(n))["reason"].as_str().unwrap().contains(&why));
        return rr_screen_close(n);
    }
    let mut v = Video::default();
    let next = |v: &mut Video| rr_screen_video(n, (v as *mut Video).cast(), on_video, on_strip);
    if !cfg!(target_vendor = "apple") {
        until("the connection", || ok(rr_screen_state(n))["status"] == "connected");
        assert_eq!(next(&mut v), 0);
        return rr_screen_close(n);
    }
    let mut late = 0;
    until("a picture", || {
        late = next(&mut v);
        late > 0
    });
    assert!(late < 5_000_000, "{late} us old");
    assert_eq!(v.size, (1920, 1080));
    assert_eq!(v.strips.iter().map(|(y, rows, _)| (*y, *rows)).collect::<Vec<_>>(), [(0, 272), (272, 272), (544, 272), (816, 264)]);
    let mut all: Vec<usize> = v.strips.iter().map(|s| s.2).collect();
    all.dedup();
    assert_eq!(all.len(), 4, "each strip is a picture of its own");
    // The Mac's own pointer.
    extern "C" fn on_cursor(c: *mut c_void, w: usize, h: usize, x: usize, y: usize, px: *const u32) {
        let px = unsafe { std::slice::from_raw_parts(px, w * h) };
        unsafe { *c.cast::<[usize; 6]>() = [w, h, x, y, px[0] as usize, px[12 * 24 + 4] as usize] };
    }
    let mut c = [0usize; 6];
    until("the pointer", || rr_screen_cursor(n, (&raw mut c).cast(), on_cursor));
    assert_eq!(c, [24, 24, 7, 7, 0, 0xfff0_8020]);
    // Nothing is copied for the other way of drawing.
    let mut old = View::default();
    assert!(!rr_screen_frame(n, (&raw mut old).cast(), on_size, on_rect));

    // They keep coming; paused, they don't, and the last one is let go.
    let mut frames = |time: u64| {
        let t = Instant::now();
        let mut n = 0;
        while t.elapsed() < Duration::from_millis(time) {
            n += (next(&mut v) > 0) as u32;
            std::thread::sleep(Duration::from_millis(1));
        }
        n
    };
    assert!(frames(1000) > 10);
    rr_screen_set_visible(n, false);
    frames(300);
    rr_screen_redraw(n);
    assert_eq!(frames(300), 0);
    rr_screen_set_visible(n, true);
    until("pictures again", || frames(200) > 2);
    rr_screen_network_changed(n);
    until("pictures after a change of network", || frames(200) > 2);
    assert_eq!(ok(rr_screen_state(n))["status"], "connected");
    rr_screen_close(n);
    assert_eq!(frames(50), 0);
}

#[test]
fn live_video_asks_for_the_macs_user_name() {
    let _h = home();
    create(MASTER, FAST).unwrap();
    let save = |live: bool| {
        let j = json!({ "protocol": "Vnc", "host": "127.0.0.1", "port": 1, "vnc": { "live": live } }).to_string();
        let id = ok(unsafe { rr_session_save(s(&j), s("saved")) })["id"].clone();
        take(unsafe { rr_screen_open(s(&json!({ "id": id }).to_string()), NONE, NONE, false, no_wake, std::ptr::null_mut()) }).0
    };
    assert_eq!((save(true), save(false)), (RR_NEEDS_LOGIN, RR_OK));
}
