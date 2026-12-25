//! Apple's real web view with made-up pages: nothing goes over the network.
//! WebKit works on the main thread only, which the test runner keeps to itself.
//! So these tests run in a copy of this program, before its runner starts.

use super::*;
use crate::store;
use objc2::rc::autoreleasepool;
use objc2::AnyThread;
use objc2_app_kit::{NSApplicationActivationPolicy, NSMenuItem};
use objc2_foundation::{NSDate, NSDictionary, NSRunLoop};
use std::time::{Duration, Instant};

#[test]
fn the_view_follows_the_tab() {
    let r = egui::Rect::from_min_max(egui::pos2(10.0, 40.0), egui::pos2(210.0, 140.0));
    let at = |f: NSRect| (f.origin.x, f.origin.y, f.size.width, f.size.height);
    assert_eq!(at(place(r, 1.0, 500.0, true)), (10.0, 40.0, 200.0, 100.0));
    assert_eq!(at(place(r, 1.0, 500.0, false)), (10.0, 360.0, 200.0, 100.0));
    assert_eq!(at(place(r, 1.5, 500.0, true)), (15.0, 60.0, 300.0, 150.0)); // zoomed in
}

#[test]
fn edit_keys() {
    let cmd = NSEventModifierFlags::Command;
    assert_eq!(edit_action("v", cmd), Some(sel!(paste:)));
    assert_eq!(edit_action("Z", cmd | NSEventModifierFlags::Shift), Some(sel!(redo:)));
    for (k, m) in [("v", NSEventModifierFlags::empty()), ("v", cmd | NSEventModifierFlags::Control), ("q", cmd), ("w", cmd), ("", cmd)] {
        assert_eq!(edit_action(k, m), None, "{k}");
    }
}

#[test]
fn each_session_has_its_own_storage() {
    assert_eq!(store_id("a"), store_id("a"));
    assert_ne!(store_id("a"), store_id("b"));
}

const WHICH: &str = "RUSTREMOTE_TEST_365";

#[used]
#[link_section = "__DATA,__mod_init_func"]
static BEFORE_MAIN: extern "C" fn() = {
    extern "C" fn before_main() {
        let Ok(which) = std::env::var(WHICH) else { return };
        match which.as_str() {
            "pages" => pages(),
            "keyboard" => keyboard(),
            "sign_ins" => sign_ins(),
            "microsoft" => microsoft(),
            "app_window" => app_window(),
            _ => panic!("no such test"),
        }
        println!("test passed");
        std::process::exit(0);
    }
    before_main
};

fn on_the_main_thread(which: &str) {
    let dir = std::env::temp_dir().join(format!("rr-365-{}", store::new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap()).env(WHICH, which).env("RUSTREMOTE_DATA_DIR", &dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && text.contains("test passed"), "{text}");
    println!("{text}");
}

#[test]
fn pages_keep_to_the_rules() {
    on_the_main_thread("pages");
}
#[test]
fn hidden_views_let_go_of_the_keyboard() {
    on_the_main_thread("keyboard");
}
#[test]
fn sign_ins_are_kept_or_wiped() {
    on_the_main_thread("sign_ins");
}
#[test]
#[ignore = "opens a window"]
fn the_page_lies_on_the_app_window() {
    on_the_main_thread("app_window");
}
/// Microsoft's real pages, up to the sign-in page. Nothing is typed.
#[test]
#[ignore = "needs internet"]
fn reaches_the_microsoft_sign_in_page() {
    on_the_main_thread("microsoft");
}

fn pump(what: &str, secs: u64, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(secs), "{what}");
        // As in the app, where every turn of the main loop frees what it can.
        autoreleasepool(|_| NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.02)));
    }
}
fn settle() {
    let t = Instant::now();
    pump("", 5, || t.elapsed() > Duration::from_millis(400));
}

fn window() -> Retained<NSWindow> {
    crate::winsec::harden_process();
    let mtm = MainThreadMarker::new().expect("this is the main thread");
    NSApplication::sharedApplication(mtm).setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let r = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(900.0, 600.0));
    // SAFETY: a window of our own, never shown.
    unsafe {
        let w = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), r, NSWindowStyleMask::Titled, NSBackingStoreType::Buffered, false);
        w.setReleasedWhenClosed(false);
        w
    }
}

fn session(keep: bool) -> Session {
    let mut s = Session { protocol: store::Protocol::CloudPc, ..Session::default() };
    s.cloud.stay_signed_in = keep;
    s
}

fn open(s: &Session, w: &NSWindow) -> (CloudTab, Retained<WebView>) {
    let mut t = CloudTab::new(s, &egui::Context::default());
    let v = t.start(&w.contentView().unwrap(), NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(800.0, 500.0))).unwrap();
    (t, v)
}

fn request(url: &str) -> Retained<NSURLRequest> {
    NSURLRequest::requestWithURL(&NSURL::URLWithString(&NSString::from_str(url)).unwrap())
}

fn show(t: &CloudTab, v: &WebView, url: &str, html: &str) {
    // SAFETY: a page of our own, on the main thread.
    unsafe { v.loadSimulatedRequest_responseHTMLString(&request(url), &NSString::from_str(html)) };
    pump(&format!("{url} loads: {:?}", t.log()), 30, || *t.sh.url.borrow() == url && t.status() == TabStatus::Connected && !unsafe { v.isLoading() });
}

/// Runs a script in the page; its result must be a text.
fn js(v: &WKWebView, code: &str) -> String {
    let out = Rc::new(RefCell::new(None));
    let o = out.clone();
    let done = RcBlock::new(move |r: *mut AnyObject, _: *mut NSError| {
        // SAFETY: WebKit's result, valid during this call.
        let text = unsafe { r.as_ref() }.and_then(|r| r.downcast_ref::<NSString>()).map(|s| s.to_string());
        *o.borrow_mut() = Some(text.unwrap_or_default());
    });
    // SAFETY: on the main thread.
    unsafe { v.evaluateJavaScript_completionHandler(&NSString::from_str(code), Some(&done)) };
    pump(code, 30, || out.borrow().is_some());
    out.take().unwrap()
}

const A: &str = "https://one.rustremote.test/";

fn pages() {
    let w = window();
    let (t, v) = open(&session(false), &w);
    // SAFETY: plain read.
    assert!(!unsafe { v.configuration().websiteDataStore().isPersistent() });
    let page = "<a id=h href='http://plain.rustremote.test/'>x</a><a id=d download='x.txt' href='data:text/plain,x'>x</a>\
                <input id=f type=file><p>hello</p>";
    show(&t, &v, A, page);
    let notice = || t.sh.notice.borrow().clone().unwrap_or_default();

    // What Microsoft's page needs is there, under WebKit's own name.
    let has = js(&v, "[typeof VideoDecoder, typeof WebAssembly, typeof AudioContext, typeof navigator.serviceWorker, \
                      String(!!document.createElement('canvas').getContext('webgl'))].join()");
    assert_eq!(has, "function,object,function,object,true");
    let agent = js(&v, "navigator.userAgent");
    assert!(agent.contains("AppleWebKit") && !agent.contains("Safari") && !agent.contains("Edg"), "{agent}");

    // Unencrypted pages, files and other programs don't open.
    js(&v, "document.getElementById('h').click(); ''");
    pump("http is blocked", 10, || notice().contains("https"));
    t.sh.notice.take();
    js(&v, "document.getElementById('d').click(); ''");
    pump("a download is blocked", 10, || notice() == rules::NO_DOWNLOADS);
    t.sh.notice.take();
    js(&v, "location.href = 'ms-settings:'; ''");
    pump("another program is blocked", 10, || notice().contains("https"));
    t.sh.notice.take();
    js(&v, "f = document.createElement('iframe'); f.src = 'data:application/zip,x'; document.body.append(f); ''");
    pump("a file inside a page is blocked", 10, || notice() == rules::NO_DOWNLOADS);
    let url = NSURL::URLWithString(&NSString::from_str("https://one.rustremote.test/file")).unwrap();
    for (header, yes) in [("Attachment; filename=x.html", true), ("inline", false)] {
        let headers = NSDictionary::from_slices(&[&*NSString::from_str("content-disposition")], &[&*NSString::from_str(header)]);
        let r = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(NSHTTPURLResponse::alloc(), &url, 200, None, Some(&headers)).unwrap();
        assert_eq!(rules::may_show(true, &disposition(&r)).is_err(), yes, "{header}");
    }
    settle();
    assert_eq!(js(&v, "document.querySelector('p').textContent"), "hello", "still the same page");
    assert_eq!(*t.sh.url.borrow(), A);

    // Windows: refused, in this tab, or a small one of their own.
    t.sh.notice.take();
    assert_eq!(js(&v, "String(window.open('http://plain.rustremote.test/', '', 'width=400,height=300'))"), "null");
    pump("an http window is blocked", 10, || notice().contains("https"));
    assert!(t.sh.popups.borrow().is_empty());
    js(&v, "window.p = window.open('about:blank', 'signin', 'width=400,height=300'); p.document.title = 'x'; ''");
    pump("a sign-in window opens", 10, || t.sh.popups.borrow().len() == 1);
    assert_eq!(js(&v, "String(p.opener === window)"), "true");
    let popup = t.sh.popups.borrow()[0].window.clone();
    js(&v, "p.close(); ''");
    pump("it closes itself", 10, || t.sh.popups.borrow().is_empty());
    assert!(!popup.isVisible());
    js(&v, "window.p = window.open('about:blank', 'again', 'width=400,height=300'); ''");
    pump("another one", 10, || t.sh.popups.borrow().len() == 1);
    let popup = t.sh.popups.borrow()[0].window.clone();
    popup.close(); // as its close button does
    pump("the user closes it", 10, || t.sh.popups.borrow().is_empty());

    // The bar follows the page.
    show(&t, &v, "https://two.rustremote.test/", "<p>two</p>");
    assert!(t.log().contains(&"now at two.rustremote.test".to_string()), "{:?}", t.log());

    // Right-click menu.
    let mtm = MainThreadMarker::new().unwrap();
    let menu = NSMenu::new(mtm);
    for id in ["WKMenuItemIdentifierCopy", "WKMenuItemIdentifierDownloadImage", "WKMenuItemIdentifierDownloadLinkedFile"] {
        let item = NSMenuItem::new(mtm);
        item.setIdentifier(Some(&NSString::from_str(id)));
        menu.addItem(&item);
    }
    without_downloads(&menu);
    assert_eq!(menu.numberOfItems(), 1);
}

fn keyboard() {
    let w = window();
    let content = w.contentView().unwrap();
    let mut t = CloudTab::new(&session(false), &egui::Context::default());
    let v = t.start(&content, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(10.0, 10.0))).unwrap();
    show(&t, &v, A, "<input autofocus>");
    t.started = true;

    // Drawn by egui: the view fills the tab, below the bar.
    let ctx = egui::Context::default();
    let frame = |t: &mut CloudTab| {
        let host = TabHost { parent_hwnd: Retained::as_ptr(&content) as isize, pixels_per_point: w.backingScaleFactor() as f32, full: None };
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))), ..Default::default() };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| t.ui(ui, &host));
        });
    };
    frame(&mut t);
    let f = v.frame();
    assert!(f.size.width == 900.0 && f.size.height > 500.0 && f.size.height < 590.0, "{f:?}");
    assert_eq!(f.origin.y, 0.0, "the bar is above it"); // this parent counts from the bottom

    for _ in 0..2 {
        assert!(w.makeFirstResponder(Some(&v)) && has_keyboard(&v));
        js(&v, "window.p = window.open('about:blank', '', 'width=400,height=300'); ''");
        t.hidden(); // the vault locks, or a menu or dialog opens
        assert!(v.isHidden() && !has_keyboard(&v));
        assert!(t.sh.popups.borrow().iter().all(|p| !p.window.isVisible()));
        // Hidden already: it leaves the keyboard alone.
        t.hidden();
        frame(&mut t);
        assert!(!v.isHidden() && !has_keyboard(&v));
    }
    w.makeFirstResponder(Some(&v));
    t.disconnect();
    // SAFETY: plain read.
    assert!(unsafe { v.superview() }.is_none() && t.sh.popups.borrow().is_empty());
    assert!(!w.firstResponder().is_some_and(|r| std::ptr::eq(Retained::as_ptr(&r).cast::<AnyObject>(), Retained::as_ptr(&v).cast())));
    assert_eq!(t.status(), TabStatus::Closed(None));
}

fn stored() -> Vec<Retained<NSUUID>> {
    let out = Rc::new(RefCell::new(None));
    let o = out.clone();
    let got = RcBlock::new(move |all: std::ptr::NonNull<NSArray<NSUUID>>| {
        // SAFETY: WebKit's list, valid during this call.
        *o.borrow_mut() = Some(unsafe { all.as_ref() }.to_vec());
    });
    // SAFETY: macOS 14 or newer, on the main thread.
    unsafe { WKWebsiteDataStore::fetchAllDataStoreIdentifiers(&got, MainThreadMarker::new().unwrap()) };
    pump("the list of stores", 30, || out.borrow().is_some());
    out.take().unwrap()
}

fn sign_ins() {
    let w = window();
    if !can_keep() {
        assert!(CloudTab::new(&session(true), &egui::Context::default()).private);
        return;
    }
    let (kept, asks) = (session(true), session(false));
    let cookie = |s: &Session, set: &str| {
        autoreleasepool(|_| {
            let (t, v) = open(s, &w);
            show(&t, &v, A, "<p>x</p>");
            let c = js(&v, &format!("{set}; document.cookie"));
            settle(); // cookies reach the disk a little later
            c
        })
    };
    let set = "document.cookie = 'login=1; max-age=9999; secure'";
    assert_eq!(cookie(&kept, set), "login=1");
    assert_eq!(cookie(&asks, set), "login=1");
    assert!(rules::has_profile(&kept.id) && !rules::has_profile(&asks.id));
    assert_eq!(cookie(&kept, "0"), "login=1", "stays signed in");
    assert_eq!(cookie(&asks, "0"), "", "asks each time");
    assert_eq!(cookie(&session(true), "0"), "", "another session has its own");
    assert!(stored().contains(&store_id(&kept.id)) && !stored().contains(&store_id(&asks.id)));

    // In use: not now. Deleted with its tab: gone as soon as WebKit lets go.
    autoreleasepool(|_| {
        let (t, v) = open(&kept, &w);
        show(&t, &v, A, "<p>x</p>");
        assert!(forget(&kept.id).is_err() && rules::has_profile(&kept.id));
        drop((t, v)); // closes the tab
        forget_deleted(&kept.id);
    });
    pump("the sign-in is wiped", 60, || !rules::has_profile(&kept.id) && !rules::is_wiping(&kept.id));
    assert!(!stored().contains(&store_id(&kept.id)));
    assert_eq!(cookie(&kept, "0"), "", "signed out");

    // Switched to "ask each time": the kept one goes too.
    let mut s = kept;
    s.cloud.stay_signed_in = false;
    let t = CloudTab::new(&s, &egui::Context::default());
    assert!(t.private);
    pump("the old sign-in is wiped", 60, || !rules::has_profile(&s.id) && !rules::is_wiping(&s.id));

    // A store that never was (WebKit's files were removed by hand) counts as wiped.
    std::fs::create_dir_all(profile_dir("never")).unwrap();
    assert!(forget("never").is_ok());
    pump("nothing to wipe", 60, || !rules::has_profile("never") && !rules::is_wiping("never"));

    // Leave nothing behind.
    for id in std::fs::read_dir(profile_dir("x").parent().unwrap()).unwrap().flatten() {
        forget_deleted(id.file_name().to_str().unwrap());
    }
    pump("all wiped", 60, || rules::to_wipe().is_empty());
}

fn microsoft() {
    let w = window();
    let (t, v) = open(&session(false), &w);
    t.go_home(&v);
    pump("Microsoft's sign-in page", 60, || host_of(&t.sh.url.borrow()) == "login.microsoftonline.com");
    pump("its text", 60, || js(&v, "document.body ? document.body.innerText : ''").contains("Sign in"));
    println!("{:?}", t.log());
}

/// A real window of the app's toolkit, with egui drawing underneath.
fn app_window() {
    struct Win {
        tab: CloudTab,
        parent: isize,
        start: Instant,
    }
    impl eframe::App for Win {
        fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
            ctx.request_repaint();
            assert!(self.start.elapsed() < Duration::from_secs(60), "the page never got its place");
            // SAFETY: the window's own view.
            let parent = unsafe { Retained::retain(self.parent as *mut NSView) }.unwrap();
            if !self.tab.started {
                self.tab.started = true; // no page from the network
                self.tab.start(&parent, NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1.0, 1.0))).unwrap();
            }
            let host = TabHost { parent_hwnd: self.parent, pixels_per_point: ctx.pixels_per_point(), full: None };
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| self.tab.ui(ui, &host));
            let (v, all) = (self.tab.sh.view().unwrap(), parent.bounds().size);
            let f = v.frame();
            if f.size.width < 2.0 {
                return;
            }
            assert!(parent.isFlipped());
            assert!(f.origin.x == 0.0 && (f.size.width - all.width).abs() < 1.5, "{f:?} in {all:?}");
            assert!(f.origin.y > 10.0 && f.origin.y < 60.0 && (f.origin.y + f.size.height - all.height).abs() < 1.5, "{f:?} in {all:?}");
            // Clicks on the page go to it, those on the bar to the app.
            let at = |y: f64| parent.hitTest(parent.convertPoint_toView(NSPoint::new(100.0, y), unsafe { parent.superview() }.as_deref()));
            assert!(at(f.origin.y + 50.0).is_some_and(|h| h.isDescendantOf(&v)));
            assert!(at(5.0).is_some_and(|h| !h.isDescendantOf(&v)));
            self.tab.hidden();
            assert!(at(f.origin.y + 50.0).is_some_and(|h| !h.isDescendantOf(&v)));
            self.tab.disconnect();
            println!("test passed");
            std::process::exit(0);
        }
    }
    let make = |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(RawWindowHandle::AppKit(h)) = cc.window_handle().map(|h| h.as_raw()) else { panic!("no window") };
        Ok(Box::new(Win { tab: CloudTab::new(&session(false), &cc.egui_ctx), parent: h.ns_view.as_ptr() as isize, start: Instant::now() }))
    };
    eframe::run_native("test", eframe::NativeOptions::default(), Box::new(make)).unwrap();
    panic!("the window closed");
}
