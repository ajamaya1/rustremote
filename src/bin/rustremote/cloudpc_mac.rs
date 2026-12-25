//! Windows 365 Cloud PCs in a tab, on the Mac (Windows' is cloudpc.rs, and
//! cloud_rules.rs has what they share). Shows Microsoft's web client in
//! Apple's own web view (WebKit), laid over the window. Sign-in, MFA and
//! company rules are Microsoft's own pages; RustRemote never sees the password.
//!
//! The view says what it is (WebKit, not Safari or Edge). Microsoft's page then
//! warns that the browser isn't officially supported, but goes on: what it
//! needs (WebGL, H.264 decoding, WebAssembly, service workers) is all there.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use anyhow::{anyhow, Result};
use block2::{DynBlock, RcBlock};
use eframe::egui;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{available, define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSMenu, NSUserInterfaceItemIdentification, NSView, NSWindow,
    NSWindowDelegate, NSWindowOrderingMode, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSError, NSHTTPURLResponse, NSNotification, NSPoint, NSRect, NSSize, NSString, NSTimer, NSURLRequest, NSURLResponse, NSURL, NSUUID,
};
use objc2_web_kit::{
    WKFrameInfo, WKInactiveSchedulingPolicy, WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationResponse, WKNavigationResponsePolicy, WKOpenPanelParameters, WKPermissionDecision, WKSecurityOrigin, WKUIDelegate, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};

use crate::cloud_rules::{self as rules, allowed, host_of, new_window, profile_dir, Click, NewWindow, Page, HOME};
use crate::store::Session;
use crate::tabs::{TabHost, TabSession, TabStatus};

/// Keeping a sign-in apart for each session needs macOS 14.
pub fn can_keep() -> bool {
    available!(macos = 14.0)
}

thread_local! {
    /// Kept sign-ins (as `file_id`s) in use by a tab, and by how many.
    static OPEN: RefCell<HashMap<String, usize>> = RefCell::default();
    /// Removals that WebKit is working on.
    static REMOVING: RefCell<HashSet<String>> = RefCell::default();
    static RETRY: RefCell<Option<Retained<NSTimer>>> = const { RefCell::new(None) };
}

/// WebKit names a sign-in's storage with a UUID: made from the session's id.
fn store_id(id: &str) -> Retained<NSUUID> {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(format!("rustremote windows 365 {}", crate::winrdp::file_id(id)));
    let mut b: [u8; 16] = hash[..16].try_into().unwrap();
    b[6] = b[6] & 0x0f | 0x80; // the form for made-up UUIDs, never all zeros
    b[8] = b[8] & 0x3f | 0x80;
    // As text: `from_bytes` fails the type check of test builds on macOS.
    let hex: String = b.iter().map(|x| format!("{x:02X}")).collect();
    let text = [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-");
    NSUUID::from_string(&NSString::from_str(&text)).expect("a well-formed UUID")
}

/// Forgets a saved sign-in, and says how that went.
pub fn forget(id: &str) -> Result<&'static str, &'static str> {
    if OPEN.with_borrow(|o| o.contains_key(&crate::winrdp::file_id(id))) {
        return Err("Close the Windows 365 tab first, then try again.");
    }
    forget_deleted(id);
    Ok("The saved sign-in is being removed.")
}

/// The session was deleted: its sign-in goes as soon as WebKit lets go of it.
pub fn forget_deleted(id: &str) {
    if rules::has_profile(id) {
        rules::wipe_later(id);
        finish_forgetting();
    }
}

/// Removes what is still to be removed, trying every second while WebKit says
/// it's in use. What is left after two minutes is tried again at the next start.
pub fn finish_forgetting() {
    let Some(mtm) = MainThreadMarker::new().filter(|_| can_keep()) else { return };
    if rules::to_wipe().is_empty() || RETRY.with_borrow(Option::is_some) {
        return;
    }
    remove_stores(mtm);
    let tries = Cell::new(0);
    let again = RcBlock::new(move |timer: std::ptr::NonNull<NSTimer>| {
        tries.set(tries.get() + 1);
        if rules::to_wipe().is_empty() || tries.get() > 120 {
            // SAFETY: the timer that is calling us.
            unsafe { timer.as_ref() }.invalidate();
            RETRY.set(None);
        } else {
            remove_stores(mtm);
        }
    });
    // SAFETY: the block runs on this thread, the main one.
    let timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(1.0, true, &again) };
    RETRY.set(Some(timer));
}

fn remove_stores(mtm: MainThreadMarker) {
    for id in rules::to_wipe() {
        if OPEN.with_borrow(|o| o.contains_key(&id)) || !REMOVING.with_borrow_mut(|r| r.insert(id.clone())) {
            continue;
        }
        let store = store_id(&id);
        let done = RcBlock::new(move |err: *mut NSError| {
            REMOVING.with_borrow_mut(|r| r.remove(&id));
            if err.is_null() && std::fs::remove_dir_all(profile_dir(&id)).is_ok() | !rules::has_profile(&id) {
                rules::wiped(&id);
            }
        });
        // SAFETY: macOS 14 or newer (see `finish_forgetting`), on the main thread.
        unsafe { WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(&store, &done, mtm) };
    }
}

struct Popup {
    window: Retained<NSWindow>,
    view: Retained<WebView>,
}

/// Lives on the main thread only; WebKit calls back there too. Nothing is
/// borrowed while WebKit is being called, as it may call straight back.
struct Shared {
    page: Page,
    view: RefCell<Option<Retained<WebView>>>,
    popups: RefCell<Vec<Popup>>,
    /// WebKit holds it weakly, and it holds this weakly.
    guard: OnceCell<Retained<Guard>>,
}

impl std::ops::Deref for Shared {
    type Target = Page;
    fn deref(&self) -> &Page {
        &self.page
    }
}

impl Shared {
    fn view(&self) -> Option<Retained<WebView>> {
        self.view.borrow().clone()
    }
    fn is_main(&self, v: &WKWebView) -> bool {
        self.view.borrow().as_ref().is_some_and(|m| std::ptr::eq::<WKWebView>(&***m, v))
    }
    fn say(&self, text: impl Into<String>) {
        let text = text.into();
        self.log(text.clone());
        *self.notice.borrow_mut() = Some(text);
    }

    /// Sign-in windows go with their tab: on top of it, or out of sight.
    fn show_popups(&self, on: bool) {
        let windows: Vec<_> = self.popups.borrow().iter().map(|p| p.window.clone()).collect();
        let main = self.view().and_then(|v| v.window());
        for w in windows {
            match &main {
                // SAFETY: two live windows of ours, neither inside the other.
                Some(m) if on => unsafe { m.addChildWindow_ordered(&w, NSWindowOrderingMode::Above) },
                _ => {
                    if let Some(m) = w.parentWindow() {
                        m.removeChildWindow(&w);
                    }
                    w.orderOut(None);
                }
            }
        }
    }

    fn close_popups(&self, which: impl Fn(&Popup) -> bool) {
        let (gone, stay) = self.popups.take().into_iter().partition(which);
        self.popups.replace(stay);
        for p in gone {
            let p: Popup = p;
            let_go(&p.view);
            p.window.setDelegate(None);
            if let Some(m) = p.window.parentWindow() {
                m.removeChildWindow(&p.window);
            }
            p.window.close();
        }
    }
}

/// Ends a page and takes its view off the screen.
fn let_go(v: &WebView) {
    // SAFETY: plain calls on a live object.
    unsafe {
        v.setNavigationDelegate(None);
        v.setUIDelegate(None);
        v.stopLoading();
    }
    v.removeFromSuperview();
}

fn text_of(u: Option<Retained<NSURL>>) -> String {
    u.and_then(|u| u.absoluteString()).map(|s| s.to_string()).unwrap_or_default()
}

/// Does the server ask for this to be saved as a file?
fn is_attachment(r: &NSURLResponse) -> bool {
    let header = r.downcast_ref::<NSHTTPURLResponse>().and_then(|h| h.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition")));
    header.is_some_and(|h| h.to_string().trim_start().to_ascii_lowercase().starts_with("attachment"))
}

const NO_DOWNLOADS: &str = "A download was blocked: files can't be saved from this tab.";

define_class!(
    // SAFETY: NSObject has no rules for subclasses, and there is no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Weak<Shared>]
    /// Decides what the pages of one tab may do.
    struct Guard;

    unsafe impl NSObjectProtocol for Guard {}

    unsafe impl WKNavigationDelegate for Guard {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_page(&self, _view: &WKWebView, action: &WKNavigationAction, decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>) {
            // SAFETY: plain reads of a live object.
            let (download, main, url) =
                unsafe { (action.shouldPerformDownload(), action.targetFrame().map(|f| f.isMainFrame()), text_of(action.request().URL())) };
            let mut ok = false;
            if let Some(sh) = self.ivars().upgrade().filter(|s| !s.closed.get()) {
                if download {
                    sh.say(NO_DOWNLOADS);
                } else if main == Some(true) && !allowed(&url) {
                    sh.say("Blocked a page that isn't encrypted (https).");
                } else {
                    ok = true; // no frame: a new window, see `new_window` below
                }
            }
            decide.call((if ok { WKNavigationActionPolicy::Allow } else { WKNavigationActionPolicy::Cancel },));
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_answer(&self, _view: &WKWebView, answer: &WKNavigationResponse, decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>) {
            // SAFETY: plain reads of a live object.
            let ok = unsafe { answer.canShowMIMEType() && !is_attachment(&answer.response()) };
            if let (false, Some(sh)) = (ok, self.ivars().upgrade()) {
                sh.say(NO_DOWNLOADS);
            }
            decide.call((if ok { WKNavigationResponsePolicy::Allow } else { WKNavigationResponsePolicy::Cancel },));
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, view: &WKWebView, _: Option<&WKNavigation>) {
            let Some(sh) = self.ivars().upgrade() else { return };
            // Only now is this the page on screen, not one still being asked for.
            // SAFETY: a plain read.
            let url = text_of(unsafe { view.URL() });
            if sh.is_main(view) {
                sh.notice.take();
                sh.moved_to(url);
            } else if let Some(w) = view.window() {
                w.setTitle(&NSString::from_str(&format!("🔒 {}", host_of(&url))));
            }
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, view: &WKWebView, _: Option<&WKNavigation>) {
            if let Some(sh) = self.ivars().upgrade().filter(|s| s.is_main(view)) {
                sh.loaded();
            }
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn not_loaded(&self, view: &WKWebView, _: Option<&WKNavigation>, err: &NSError) {
            self.failed(view, err);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn cut_off(&self, view: &WKWebView, _: Option<&WKNavigation>, err: &NSError) {
            self.failed(view, err);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, view: &WKWebView) {
            if let Some(sh) = self.ivars().upgrade() {
                sh.log("the page crashed; loading it again");
                // SAFETY: plain call on a live object.
                unsafe { view.reload() };
            }
        }
    }

    unsafe impl WKUIDelegate for Guard {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn new_window(&self, view: &WKWebView, config: &WKWebViewConfiguration, action: &WKNavigationAction, features: &WKWindowFeatures) -> Option<Retained<WKWebView>> {
            self.asked_for_window(view, config, action, features)
        }

        #[unsafe(method(webViewDidClose:))]
        fn closed_itself(&self, view: &WKWebView) {
            if let Some(sh) = self.ivars().upgrade() {
                sh.close_popups(|p| std::ptr::eq::<WKWebView>(&**p.view, view));
            }
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn no_camera(&self, _view: &WKWebView, _from: &WKSecurityOrigin, _frame: &WKFrameInfo, _what: WKMediaCaptureType, decide: &DynBlock<dyn Fn(WKPermissionDecision)>) {
            if let Some(sh) = self.ivars().upgrade() {
                sh.say("The microphone and camera can't be used in this tab.");
            }
            decide.call((WKPermissionDecision::Deny,));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn no_uploads(&self, _view: &WKWebView, _what: &WKOpenPanelParameters, _frame: &WKFrameInfo, done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>) {
            if let Some(sh) = self.ivars().upgrade() {
                sh.say("Files can't be sent from this tab.");
            }
            done.call((std::ptr::null_mut(),));
        }
    }

    unsafe impl NSWindowDelegate for Guard {
        #[unsafe(method(windowWillClose:))]
        fn popup_closed(&self, n: &NSNotification) {
            let window = n.object();
            if let Some(sh) = self.ivars().upgrade() {
                sh.close_popups(|p| window.as_deref().is_some_and(|w| std::ptr::eq(Retained::as_ptr(&p.window).cast::<AnyObject>(), w)));
            }
        }
    }
);

impl Guard {
    fn new(sh: &Rc<Shared>, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Rc::downgrade(sh));
        // SAFETY: NSObject's plain initialiser.
        unsafe { msg_send![super(this), init] }
    }

    fn failed(&self, view: &WKWebView, err: &NSError) {
        // Stopped by us or by the next page (cancelled; "frame load interrupted").
        if matches!((err.domain().to_string().as_str(), err.code()), ("NSURLErrorDomain", -999) | ("WebKitErrorDomain", 102)) {
            return;
        }
        if let Some(sh) = self.ivars().upgrade() {
            let why = format!("The page did not load: {}", err.localizedDescription());
            if sh.is_main(view) {
                sh.say(why);
            } else {
                sh.log(why);
            }
        }
    }

    fn asked_for_window(&self, view: &WKWebView, config: &WKWebViewConfiguration, action: &WKNavigationAction, features: &WKWindowFeatures) -> Option<Retained<WKWebView>> {
        let sh = self.ivars().upgrade().filter(|s| !s.closed.get())?;
        // SAFETY: plain calls on live objects.
        unsafe {
            let request = action.request();
            let mut url = text_of(request.URL());
            if url.is_empty() {
                url = "about:blank".into();
            }
            let (w, h) = (features.width(), features.height());
            match new_window(&url, w.is_some() || h.is_some()) {
                NewWindow::Block => {
                    sh.say("Blocked a window that isn't encrypted (https).");
                    None
                }
                NewWindow::ThisTab => {
                    sh.log(format!("opening {} in this tab", host_of(&url)));
                    view.loadRequest(&request);
                    None
                }
                NewWindow::Popup => {
                    let side = |n: Option<Retained<objc2_foundation::NSNumber>>, max| n.map_or(600.0, |n| n.doubleValue()).clamp(300.0, max);
                    Some(self.open_popup(&sh, config, NSSize::new(side(w, 1000.0), side(h, 800.0))))
                }
            }
        }
    }

    fn open_popup(&self, sh: &Shared, config: &WKWebViewConfiguration, size: NSSize) -> Retained<WKWebView> {
        let mtm = self.mtm();
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), size);
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable;
        // SAFETY: a new window of ours; `Popup` keeps it until it's closed.
        let window = unsafe {
            let w = NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, style, NSBackingStoreType::Buffered, false);
            w.setReleasedWhenClosed(false);
            w
        };
        let view = WebView::new(frame, config, self, mtm);
        window.setContentView(Some(&view));
        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        window.setTitle(&NSString::from_str("Windows 365"));
        window.center();
        sh.log("opened a sign-in window");
        sh.popups.borrow_mut().push(Popup { window: window.clone(), view: view.clone() });
        if sh.visible.get() {
            sh.show_popups(true);
            window.makeKeyAndOrderFront(None);
        }
        Retained::into_super(view)
    }
}

define_class!(
    // SAFETY: only documented NSView methods are changed, and there is no Drop.
    #[unsafe(super(WKWebView))]
    #[thread_kind = MainThreadOnly]
    struct WebView;

    impl WebView {
        /// The Edit menu's shortcuts are off while a session is in front (see
        /// `rustremote::mac_menu`), and they normally make Cmd+C, Cmd+V and so on
        /// work in a page. The page itself still gets the keys first.
        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent(&self, event: &NSEvent) -> Bool {
            // SAFETY: NSView's own method, with the event it gave us.
            let handled: bool = unsafe { msg_send![super(self), performKeyEquivalent: event] };
            if handled || !has_keyboard(self) {
                return Bool::new(handled);
            }
            let key = event.charactersByApplyingModifiers(NSEventModifierFlags::Command).map(|s| s.to_string());
            let Some(action) = edit_action(&key.unwrap_or_default(), event.modifierFlags()) else { return Bool::NO };
            // SAFETY: standard edit commands, which take the sender.
            Bool::new(unsafe { NSApplication::sharedApplication(self.mtm()).sendAction_to_from(action, None, Some(self)) })
        }

        /// No "Download image" and the like in the right-click menu.
        #[unsafe(method(willOpenMenu:withEvent:))]
        fn will_open_menu(&self, menu: &NSMenu, event: &NSEvent) {
            // SAFETY: NSView's own method, with what it gave us.
            let _: () = unsafe { msg_send![super(self), willOpenMenu: menu, withEvent: event] };
            without_downloads(menu);
        }
    }
);

impl WebView {
    fn new(frame: NSRect, config: &WKWebViewConfiguration, guard: &Guard, mtm: MainThreadMarker) -> Retained<Self> {
        let this: Allocated<Self> = Self::alloc(mtm);
        let this = this.set_ivars(());
        // SAFETY: WKWebView's own initialiser, then plain calls.
        unsafe {
            let v: Retained<Self> = msg_send![super(this), initWithFrame: frame, configuration: config];
            v.setNavigationDelegate(Some(ProtocolObject::from_ref(guard)));
            v.setUIDelegate(Some(ProtocolObject::from_ref(guard)));
            v.setAllowsLinkPreview(false);
            v
        }
    }
}

fn without_downloads(menu: &NSMenu) {
    for item in menu.itemArray() {
        if item.identifier().is_some_and(|i| i.to_string().contains("Download")) {
            menu.removeItem(&item);
        }
    }
}

fn edit_action(key: &str, mods: NSEventModifierFlags) -> Option<Sel> {
    let other = NSEventModifierFlags::Control | NSEventModifierFlags::Option;
    if !mods.contains(NSEventModifierFlags::Command) || mods.intersects(other) {
        return None;
    }
    let shift = mods.contains(NSEventModifierFlags::Shift);
    Some(match (key.to_lowercase().as_str(), shift) {
        ("c", false) => sel!(copy:),
        ("v", false) => sel!(paste:),
        ("x", false) => sel!(cut:),
        ("a", false) => sel!(selectAll:),
        ("z", false) => sel!(undo:),
        ("z", true) => sel!(redo:),
        _ => return None,
    })
}

/// Does typing go into this view?
fn has_keyboard(v: &NSView) -> bool {
    let first = v.window().and_then(|w| w.firstResponder()).and_then(|r| r.downcast::<NSView>().ok());
    first.is_some_and(|f| f.isDescendantOf(v))
}

/// A hidden (or closed) web view must not keep the keyboard, or typing, maybe
/// a password, would go into the web page.
fn give_back_keyboard(v: &NSView) {
    if let (true, Some(w)) = (has_keyboard(v), v.window()) {
        // SAFETY: the view we lie on, which is in the same window.
        let parent = unsafe { v.superview() };
        w.makeFirstResponder(parent.as_deref().map(|p| &**p));
    }
}

/// Where the tab's area (in egui's points) is on the parent view (in the Mac's).
fn place(rect: egui::Rect, points: f64, parent_height: f64, flipped: bool) -> NSRect {
    let px = |v: f32| (v as f64 * points).round();
    let (x, y, w, h) = (px(rect.min.x), px(rect.min.y), px(rect.max.x) - px(rect.min.x), px(rect.max.y) - px(rect.min.y));
    let y = if flipped { y } else { parent_height - y - h };
    NSRect::new(NSPoint::new(x, y), NSSize::new(w.max(0.0), h.max(0.0)))
}

pub struct CloudTab {
    sh: Rc<Shared>,
    id: String,
    profile: PathBuf,
    /// Nothing stays on this Mac: a private window, as in Safari.
    private: bool,
    started: bool,
    shown: bool,
    /// This tab's kept sign-in is counted in `OPEN`.
    counted: bool,
}

impl CloudTab {
    pub fn new(s: &Session, ctx: &egui::Context) -> Self {
        let private = rules::private(s, rustremote::policy::get()) || !can_keep();
        if private {
            forget_deleted(&s.id); // left over from a kept sign-in
        }
        let sh = Shared { page: Page::new(ctx), view: RefCell::new(None), popups: RefCell::default(), guard: OnceCell::new() };
        Self { sh: Rc::new(sh), id: s.id.clone(), profile: profile_dir(&s.id), private, started: false, shown: true, counted: false }
    }

    fn start(&mut self, parent: &NSView, frame: NSRect) -> Result<Retained<WebView>> {
        let mtm = MainThreadMarker::new().ok_or_else(|| anyhow!("not on the main thread"))?;
        // SAFETY: documented WebKit calls on the main thread; what macOS 12
        // doesn't have is only used where it's there.
        let view = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            if self.private {
                config.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
            } else {
                std::fs::create_dir_all(&self.profile)?;
                if let Some(web) = self.profile.parent() {
                    crate::winsec::make_private(web);
                }
                OPEN.with_borrow_mut(|o| *o.entry(crate::winrdp::file_id(&self.id)).or_default() += 1);
                self.counted = true;
                config.setWebsiteDataStore(&WKWebsiteDataStore::dataStoreForIdentifier(&store_id(&self.id), mtm));
            }
            if available!(macos = 14.0) {
                // The Cloud PC stays connected while another tab is in front.
                config.preferences().setInactiveSchedulingPolicy(WKInactiveSchedulingPolicy::None);
            }
            let guard = self.sh.guard.get_or_init(|| Guard::new(&self.sh, mtm));
            WebView::new(frame, &config, guard, mtm)
        };
        view.setHidden(!self.sh.visible.get());
        parent.addSubview(&view);
        *self.sh.view.borrow_mut() = Some(view.clone());
        Ok(view)
    }

    fn go_home(&self, view: &WebView) {
        if let Some(url) = NSURL::URLWithString(&NSString::from_str(HOME)) {
            self.sh.log(format!("opening {HOME}"));
            // SAFETY: plain call on a live object.
            unsafe { view.loadRequest(&NSURLRequest::requestWithURL(&url)) };
        }
    }

    fn toolbar(&self, ui: &mut egui::Ui) {
        let view = self.sh.view();
        let (Some(click), Some(v)) = (self.sh.toolbar(ui, view.is_some(), self.private), &view) else { return };
        // SAFETY: plain calls on a live object.
        unsafe {
            match click {
                Click::Back => drop(v.goBack()),
                Click::Reload if v.URL().is_some() => drop(v.reload()),
                Click::Reload | Click::Home => self.go_home(v),
            }
        }
    }

    fn set_visible(&mut self, on: bool) {
        if self.shown != on {
            self.shown = on;
            self.sh.visible.set(on);
            if let Some(v) = self.sh.view() {
                if !on {
                    give_back_keyboard(&v);
                }
                v.setHidden(!on);
            }
            self.sh.show_popups(on);
        }
    }
}

impl TabSession for CloudTab {
    fn ui(&mut self, ui: &mut egui::Ui, host: &TabHost) {
        if let TabStatus::Closed(why) = self.status() {
            self.set_visible(false);
            let msg = why.map_or("Closed".into(), |w| format!("Closed: {w}"));
            ui.centered_and_justified(|ui| ui.label(msg));
            return;
        }
        self.toolbar(ui);
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        if !self.started && !self.private && rules::is_wiping(&self.id) {
            finish_forgetting();
            rules::waiting(ui, rect, "Removing the earlier sign-in…");
            return;
        }
        // SAFETY: the main window's own view, which outlives its tabs; egui
        // draws on the thread it belongs to.
        let parent = unsafe { Retained::retain(host.parent_hwnd as *mut NSView) };
        let Some(parent) = parent else {
            self.sh.fail("the main window isn't available".into());
            return;
        };
        let scale = parent.window().map_or(1.0, |w| w.backingScaleFactor());
        let frame = place(rect, host.pixels_per_point as f64 / scale, parent.bounds().size.height, parent.isFlipped());
        if !self.started {
            self.started = true;
            match self.start(&parent, frame) {
                Ok(v) => self.go_home(&v),
                Err(e) => self.sh.fail(format!("The web page could not start: {e:#}")),
            }
        }
        if let Some(v) = self.sh.view() {
            if v.frame() != frame {
                v.setFrame(frame);
            }
            self.set_visible(true);
        }
    }

    fn hidden(&mut self) {
        self.set_visible(false);
    }

    fn status(&self) -> TabStatus {
        self.sh.status.borrow().clone()
    }

    fn disconnect(&mut self) {
        self.sh.closed.set(true);
        self.sh.close_popups(|_| true);
        let v = self.sh.view.borrow_mut().take();
        if let Some(v) = v {
            give_back_keyboard(&v);
            let_go(&v);
        }
        if std::mem::take(&mut self.counted) {
            OPEN.with_borrow_mut(|o| {
                let id = crate::winrdp::file_id(&self.id);
                if let Some(n) = o.get_mut(&id) {
                    *n -= 1;
                    if *n == 0 {
                        o.remove(&id);
                    }
                }
            });
        }
        if !matches!(self.status(), TabStatus::Closed(_)) {
            *self.sh.status.borrow_mut() = TabStatus::Closed(None);
        }
    }

    fn log(&self) -> Vec<String> {
        self.sh.log.borrow().clone()
    }
}

impl Drop for CloudTab {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
#[path = "cloudpc_mac_tests.rs"]
mod tests;
