//! Microsoft's real web view with made-up pages: nothing goes over the
//! network, and no window is shown. In a process of its own, as the made-up
//! camera is a setting of the whole process.

use super::*;
use crate::store;
use crate::winkeys::{self, AppKey};
use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, IsWindow, IsWindowVisible, PeekMessageW, SendMessageW, ShowWindow, TranslateMessage, MSG, PM_REMOVE, SW_SHOWNA, WINDOW_EX_STYLE, WM_CLOSE,
    WS_OVERLAPPEDWINDOW,
};

const CHILD: &str = "RUSTREMOTE_TEST_365";
const A: &str = "https://one.rustremote.test/index.html";

fn alone(test: &str) {
    if std::env::var_os("SKIP_HARDWARE_TESTS").is_some() {
        return eprintln!("skipped: SKIP_HARDWARE_TESTS");
    }
    let dir = std::env::temp_dir().join(format!("rr-365-{}", store::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("cloudpc::pages::{test}"), "--ignored", "--nocapture"])
        .env("RUSTREMOTE_DATA_DIR", &dir)
        .env(CHILD, "1")
        .env("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "--use-fake-device-for-media-stream")
        .output()
        .unwrap();
    for _ in 0..50 {
        if std::fs::remove_dir_all(&dir).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200)); // Edge lets go of its files
    }
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success() && text.contains("1 passed"), "{text}{}", String::from_utf8_lossy(&out.stderr));
    println!("{text}");
}

#[test]
fn pages_keep_to_the_rules() {
    alone("rules_for_pages");
}

fn pump(what: &str, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(20), "{what}");
        let mut m = MSG::default();
        // SAFETY: this thread's messages.
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn settle() {
    let t = Instant::now();
    pump("", || t.elapsed() > Duration::from_millis(400));
}

/// Runs a script as if the user had clicked; its result must be a text.
fn js(v: &ICoreWebView2, code: &str) -> String {
    let out = Rc::new(RefCell::new(None));
    let o = out.clone();
    let done = webview2_com::CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |_, r| {
        *o.borrow_mut() = Some(r);
        Ok(())
    }));
    let how = serde_json::json!({ "expression": code, "awaitPromise": true, "returnByValue": true, "userGesture": true });
    // SAFETY: a live view on its own thread.
    unsafe { v.CallDevToolsProtocolMethod(w!("Runtime.evaluate"), &HSTRING::from(how.to_string()), &done) }.unwrap();
    pump(code, || out.borrow().is_some());
    let r: serde_json::Value = serde_json::from_str(&out.take().unwrap()).unwrap_or_default();
    r["result"]["value"].as_str().map_or(r.to_string(), String::from)
}

/// A real click, as far as the page can tell.
fn click(v: &ICoreWebView2, x: i32, y: i32) {
    for kind in ["mousePressed", "mouseReleased"] {
        let how = serde_json::json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 });
        let done = webview2_com::CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        // SAFETY: a live view on its own thread.
        unsafe { v.CallDevToolsProtocolMethod(w!("Input.dispatchMouseEvent"), &HSTRING::from(how.to_string()), &done) }.unwrap();
    }
}

/// A key press for whoever has the keyboard.
fn key(k: u16) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, MapVirtualKeyW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_KEYDOWN, WM_KEYUP};
    // SAFETY: plain messages, as Windows sends them.
    unsafe {
        let scan = MapVirtualKeyW(u32::from(k), 0) as isize;
        PostMessageW(GetFocus(), WM_KEYDOWN, k as usize, 1 | scan << 16);
        PostMessageW(GetFocus(), WM_KEYUP, k as usize, 1 | scan << 16 | 3 << 30);
    }
}

/// A web server without a network: a folder for each address.
fn sites(v: &ICoreWebView2) {
    let page = "<a id=h href='http://plain.rustremote.test/'>x</a><a id=d download='x.txt' href='data:text/plain,x'>x</a>\
                <a id=b href='https://two.rustremote.test/' target=_blank>x</a><input id=f type=file><p>hello</p><input id=t><script>addEventListener('keydown', e => { if (e.key == 'F11') window.f11 = 1 })</script>";
    for (host, html) in [("one", page), ("two", "<p style='margin:300px 0 0'>two</p><input id=f type=file style='position:fixed;left:0;top:0;width:300px;height:100px'>")] {
        let dir = store::data_dir().join(host);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.html"), html).unwrap();
        std::fs::write(dir.join("file.zip"), "x").unwrap();
        // SAFETY: a live view on its own thread.
        unsafe {
            let v: ICoreWebView2_3 = v.cast().unwrap();
            v.SetVirtualHostNameToFolderMapping(&HSTRING::from(format!("{host}.rustremote.test")), &HSTRING::from(dir.as_path()), COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW).unwrap();
        }
    }
}

fn open(tab: &mut CloudTab, parent: HWND) -> ICoreWebView2 {
    tab.start(parent, RECT { left: 0, top: 0, right: 900, bottom: 600 }, "about:blank").unwrap();
    pump("the view starts", || {
        assert!(!matches!(tab.status(), TabStatus::Closed(_)), "{:?}", tab.log());
        tab.status() == TabStatus::Connected
    });
    let v = tab.sh.view().unwrap();
    sites(&v);
    v
}

fn go(tab: &CloudTab, v: &ICoreWebView2, url: &str) {
    // SAFETY: a live view on its own thread.
    unsafe { v.Navigate(&HSTRING::from(url)).unwrap() };
    pump(url, || *tab.sh.url.borrow() == url);
    pump(url, || js(v, "document.readyState") == "complete");
    // Edge drops keys and clicks until a new page has been on screen for a moment.
    js(v, "new Promise(r => requestAnimationFrame(() => setTimeout(() => r(''), 1200)))");
}

#[test]
#[ignore = "started by the test above"]
fn rules_for_pages() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    crate::winsec::harden_process();
    let mut s = Session { protocol: store::Protocol::CloudPc, ..Session::default() };
    s.cloud.stay_signed_in = true; // so that there could be something to remember
    let ctx = egui::Context::default();
    // SAFETY: windows of our own, off the screen, destroyed below.
    let parent = unsafe {
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        let p = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("rr-365 test"), WS_OVERLAPPEDWINDOW, -4000, -4000, 1000, 700, None, None, None, None).unwrap();
        let _ = ShowWindow(p, SW_SHOWNA);
        p
    };
    winkeys::watch(parent.0 as isize, &ctx);
    let mut tab = CloudTab::new(&s, &ctx);
    let v = open(&mut tab, parent);
    let sh = tab.sh.clone();
    let notice = || sh.notice.borrow().clone().unwrap_or_default();
    let clear = || drop(sh.notice.take());
    go(&tab, &v, A);

    // The keyboard goes to the page, also after something was refused.
    let keep = |tab: &CloudTab| {
        let c = tab.sh.controller.borrow().clone().unwrap();
        let _ = ctx.run(egui::RawInput::default(), |ctx| tab.keyboard(ctx, &c));
    };
    let window = parent.0 as isize;
    // SAFETY: our own window.
    unsafe { SetFocus(window) };
    if app_has_keyboard(window) {
        keep(&tab);
        pump("the page has the keyboard", || has_keyboard(window));
    } else {
        println!("no keyboard on this desktop");
    }
    let typing = has_keyboard(window);
    let type_x = || {
        if !typing {
            return;
        }
        assert!(has_keyboard(window), "after {:?}", sh.log.borrow().last());
        js(&v, "t.value = ''; t.focus(); ''");
        key(b'X' as u16);
        pump("typing works", || js(&v, "t.value") == "x");
    };
    type_x();

    // The app's own keys, and the page's own full screen button.
    if typing {
        winkeys::take(window);
        key(windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_F11);
        let mut keys = Vec::new();
        let mut seen = |want: &[AppKey]| {
            pump("full screen", || {
                keys.extend(winkeys::take(window));
                keys == want
            })
        };
        seen(&[AppKey::FullScreen]);
        assert_eq!(js(&v, "String(window.f11)"), "undefined", "the page didn't see it");
        assert_eq!(js(&v, "document.body.requestFullscreen().then(() => 'ok', e => e.message)"), "ok");
        seen(&[AppKey::FullScreen, AppKey::Full(true)]);
        js(&v, "document.exitFullscreen().then(() => 'ok', e => e.message)");
        seen(&[AppKey::FullScreen, AppKey::Full(true), AppKey::Full(false)]);
        println!("the keyboard was checked");
    }

    // Unencrypted pages, files and other programs don't open.
    js(&v, "document.getElementById('h').click(); ''");
    pump("http is blocked", || notice() == rules::NOT_ENCRYPTED);
    clear();
    js(&v, "document.getElementById('d').click(); ''");
    pump("a download is blocked", || notice() == rules::NO_DOWNLOADS);
    clear();
    js(&v, "location.href = 'https://one.rustremote.test/file.zip'; ''");
    pump("a file is blocked", || notice() == rules::NO_DOWNLOADS);
    clear();
    js(&v, "location.href = 'ms-settings:'; ''");
    pump("another program is blocked", || notice() == rules::NOT_ENCRYPTED);
    clear();
    js(&v, "f = document.createElement('iframe'); f.src = 'ms-settings:'; document.body.append(f); ''");
    pump("also from a frame", || notice() == rules::NOT_ENCRYPTED);

    // Camera, microphone, location, notifications.
    for (what, code, news) in [
        ("camera", "navigator.mediaDevices.getUserMedia({video:true}).then(() => 'yes', e => e.name)", rules::NO_CAMERA),
        ("microphone", "navigator.mediaDevices.getUserMedia({audio:true}).then(() => 'yes', e => e.name)", rules::NO_CAMERA),
        ("location", "new Promise(r => navigator.geolocation.getCurrentPosition(() => r('yes'), e => r('NotAllowedError ' + e.code)))", "Your location can't be used in this tab."),
    ] {
        clear();
        let r = js(&v, code);
        println!("{what}: {r}");
        if r == "NotFoundError" {
            continue; // this computer has none, so nothing is asked
        }
        assert!(r.starts_with("NotAllowedError"), "{what}: {r}");
        assert_eq!(notice(), news);
    }
    type_x();
    clear();
    let r = js(&v, "Notification.requestPermission()");
    println!("notifications: {r}, {:?}", tab.log().last());
    assert_eq!(r, "denied");
    for (what, code) in [("fonts", "queryLocalFonts().then(f => 'yes ' + f.length, e => e.name)"), ("screens", "getScreenDetails().then(() => 'yes', e => e.name)"), ("midi", "navigator.requestMIDIAccess({sysex:true}).then(() => 'yes', e => e.name)")] {
        let r = js(&v, code);
        println!("{what}: {r}");
        assert!(!r.starts_with("yes") || r == "yes 0", "{what}: {r}");
    }
    assert_eq!(notice(), "", "nobody asked for these");

    // Choosing a file, also in a frame from another site.
    for (what, code) in [
        ("a file box", "document.getElementById('f').click(); ''"),
        ("a file box of a script", "i = document.createElement('input'); i.type = 'file'; i.click(); ''"),
    ] {
        clear();
        js(&v, code);
        pump(what, || notice() == rules::NO_UPLOADS);
    }
    for how in ["showOpenFilePicker", "showSaveFilePicker", "showDirectoryPicker"] {
        clear();
        let r = js(&v, &format!("Promise.race([window.{how}().then(() => 'yes', e => e.name + e.message), new Promise(r => setTimeout(() => r('a window?'), 2000))])"));
        assert!(r.starts_with("AbortError") && notice() == rules::NO_UPLOADS, "{how}: {r}");
    }
    clear();
    js(&v, "new Promise(r => { f = document.createElement('iframe'); f.src = 'https://two.rustremote.test/index.html'; f.style = 'position:fixed;left:0;top:0;width:500px;height:300px'; f.onload = () => r(''); document.body.append(f) })");
    settle();
    click(&v, 40, 20);
    pump("a file box of another site inside the page", || notice() == rules::NO_UPLOADS);
    js(&v, "f.remove(); ''");
    settle();
    type_x();
    assert_eq!(js(&v, "document.querySelector('p').textContent"), "hello", "still the same page");
    assert_eq!(*tab.sh.url.borrow(), A);

    // Windows: refused, in this tab, or a small one of their own.
    clear();
    let r = js(&v, "String(window.open('http://plain.rustremote.test/', '', 'width=400,height=300'))");
    pump("an http window is blocked", || notice() == rules::NOT_ENCRYPTED_WINDOW);
    println!("blocked window: {r}");
    assert!(sh.popups.borrow().is_empty());
    let count = || sh.popups.borrow().len();
    js(&v, "window.p = window.open('about:blank', 'signin', 'width=400,height=300'); ''");
    pump("a sign-in window opens", || count() == 1);
    assert_eq!(js(&v, "String(p.closed) + (p !== null)"), "falsetrue");
    let (w, inside) = sh.popups.borrow()[0].of();
    sites(&inside); // each view has its own
    js(&v, "p.location = 'https://two.rustremote.test/index.html'; ''");
    pump("its page", || js(&inside, "document.querySelector('p')?.textContent || ''") == "two");
    assert_eq!(js(&inside, "String(opener !== null)"), "true", "it can answer the page that opened it");
    let title = || {
        let mut t = [0u16; 100];
        // SAFETY: a buffer of that size.
        let n = unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(w, &mut t) };
        String::from_utf16_lossy(&t[..n as usize])
    };
    assert_eq!(title(), "🔒 two.rustremote.test");
    // The same rules there.
    clear();
    js(&inside, "location.href = 'https://two.rustremote.test/file.zip'; ''");
    pump("a file in it is blocked", || notice() == rules::NO_DOWNLOADS);
    clear();
    let r = js(&inside, "navigator.mediaDevices.getUserMedia({video:true}).then(() => 'yes', e => e.name)");
    assert!(r.starts_with("NotAllowedError") && notice() == rules::NO_CAMERA, "{r}");
    clear();
    js(&inside, "document.getElementById('f').click(); ''");
    pump("a file box in it", || notice() == rules::NO_UPLOADS);
    // It goes with its tab.
    let seen = || unsafe { IsWindowVisible(w) }.as_bool();
    assert!(seen());
    tab.hidden();
    assert!(!seen(), "out of sight with its tab, also when the vault locks");
    tab.set_visible(true);
    assert!(seen());
    js(&v, "p.close(); ''");
    pump("it closes itself", || count() == 0);
    assert!(!unsafe { IsWindow(w) }.as_bool());
    js(&v, "window.p = window.open('about:blank', 'again', 'width=400,height=300'); ''");
    pump("another one", || count() == 1);
    let (w, _) = sh.popups.borrow()[0].of();
    unsafe { SendMessageW(w, WM_CLOSE, None, None) }; // its close button
    assert_eq!(count(), 0);
    pump("the page knows", || js(&v, "String(p.closed)") == "true");
    if typing {
        // As in the app: when the window is active again, so is the page.
        unsafe { SetFocus(window) };
        assert!(sh.wants_keyboard.get());
        keep(&tab);
        pump("back to the page", || has_keyboard(window));
        type_x();
    }

    // A link that wants a window of its own gets this tab.
    js(&v, "document.getElementById('b').click(); ''");
    pump("in this tab", || tab.sh.url.borrow().starts_with("https://two."));
    assert!(tab.log().contains(&"now at two.rustremote.test".to_string()), "{:?}", tab.log());
    // SAFETY: our own window.
    unsafe {
        tab.disconnect();
        let _ = DestroyWindow(parent);
    }
}
