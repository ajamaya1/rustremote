//! Windows 365 Cloud PCs in a tab, on Windows (the Mac's is cloudpc_mac.rs,
//! and cloud_rules.rs has what they share). Microsoft supports only Windows App
//! and its web client for them, so this shows that web client in an embedded Microsoft
//! Edge (WebView2). Sign-in, MFA and company rules are Microsoft's own pages;
//! RustRemote never sees the password.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, Result};
use eframe::egui;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler, NewWindowRequestedEventHandler, ProcessFailedEventHandler,
    SourceChangedEventHandler, WindowCloseRequestedEventHandler,
};
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::WinRT::EventRegistrationToken;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, SetWindowLongPtrW, GWL_STYLE, WS_CLIPCHILDREN};

use crate::cloud_rules::{self as rules, allowed, host_of, new_window, profile_dir, Click, NewWindow, Page, HOME};
use crate::store::Session;
use crate::tabs::{TabHost, TabSession, TabStatus};

/// Edge can always keep a sign-in.
pub fn can_keep() -> bool {
    true
}

/// Forgets a saved sign-in, and says how that went. Edge holds on to the files
/// while the tab is open and for a few seconds after.
pub fn forget(id: &str) -> Result<&'static str, &'static str> {
    let d = profile_dir(id);
    if d.exists() && std::fs::remove_dir_all(&d).is_err() {
        return Err("Close the Windows 365 tab first, wait a few seconds, then try again.");
    }
    rules::wiped(id);
    Ok("The saved sign-in was removed.")
}

/// The session was deleted: its sign-in goes as soon as Edge lets go of it.
pub fn forget_deleted(id: &str) {
    if forget(id).is_err() {
        rules::wipe_later(id);
        finish_forgetting();
    }
}

/// Removes, in the background, what `forget_deleted` couldn't yet. What is
/// left after two minutes is tried again at the next start.
pub fn finish_forgetting() {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if rules::to_wipe().is_empty() || RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| {
        for _ in 0..240 {
            let left = rules::to_wipe().iter().filter(|id| forget(id).is_err()).count();
            if left == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        RUNNING.store(false, Ordering::Release);
    });
}

/// Reads a string that WebView2 allocated, and frees it.
fn take(get: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> String {
    let mut p = PWSTR::null();
    if get(&mut p).is_err() || p.is_null() {
        return String::new();
    }
    // SAFETY: on success this is a zero-terminated string that we must free.
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const c_void));
        s
    }
}

/// Lives on the window's thread only; WebView2 calls back there too. Nothing
/// is borrowed while WebView2 is being called, as it may call straight back.
struct Shared {
    page: Page,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    /// What makes views, and whether they keep nothing: for sign-in windows.
    env: RefCell<Option<(ICoreWebView2Environment, bool)>>,
    popups: RefCell<Vec<Popup>>,
}

impl std::ops::Deref for Shared {
    type Target = Page;
    fn deref(&self) -> &Page {
        &self.page
    }
}

impl Shared {
    fn view(&self) -> Option<ICoreWebView2> {
        let c = self.controller.borrow().clone()?;
        // SAFETY: plain call on a live object.
        unsafe { c.CoreWebView2() }.ok()
    }
}

/// A small sign-in window. Our own rather than Edge's, so that it follows the
/// same rules as the tab, and is out of sight whenever the tab is: when the
/// vault locks, above all.
struct Popup {
    window: isize,
    /// None while Edge is starting it.
    controller: Option<ICoreWebView2Controller>,
}

mod popup {
    use super::*;
    use std::cell::Cell;
    use std::rc::Weak;
    use windows_sys::Win32::Foundation::{LPARAM, LRESULT, RECT as Rect, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{self as win, *};

    thread_local! {
        /// The tab each window belongs to.
        static OWNERS: RefCell<Vec<(isize, Weak<Shared>)>> = const { RefCell::new(Vec::new()) };
        static REGISTERED: Cell<bool> = const { Cell::new(false) };
    }

    fn owner(window: isize) -> Option<Rc<Shared>> {
        OWNERS.with_borrow(|o| o.iter().find(|(w, _)| *w == window).and_then(|(_, sh)| sh.upgrade()))
    }

    fn controller(sh: &Shared, window: isize) -> Option<ICoreWebView2Controller> {
        sh.popups.borrow().iter().find(|p| p.window == window).and_then(|p| p.controller.clone())
    }

    unsafe extern "system" fn on_message(w: isize, m: u32, a: WPARAM, b: LPARAM) -> LRESULT {
        match m {
            WM_CLOSE => {
                match owner(w) {
                    Some(sh) => close(&sh, |p| p.window == w),
                    None => _ = DestroyWindow(w),
                }
                return 0;
            }
            WM_SIZE => {
                if let Some(c) = owner(w).and_then(|sh| controller(&sh, w)) {
                    let _ = c.SetBounds(inside(w));
                }
            }
            WM_SETFOCUS => {
                if let Some(c) = owner(w).and_then(|sh| controller(&sh, w)) {
                    let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
                }
            }
            _ => {}
        }
        DefWindowProcW(w, m, a, b)
    }

    fn inside(w: isize) -> RECT {
        let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: an out-parameter; a stale window leaves it empty.
        unsafe { GetClientRect(w, &mut r) };
        RECT { left: r.left, top: r.top, right: r.right, bottom: r.bottom }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// There is no address bar: the title says which site it is, so that nobody
    /// types a password into the wrong one.
    fn set_title(window: isize, url: &str) {
        let site = host_of(url);
        let title = wide(&if site.is_empty() { "Windows 365".into() } else { format!("{site} \u{2013} Windows 365") });
        // SAFETY: a terminated string.
        unsafe { SetWindowTextW(window, title.as_ptr()) };
    }

    /// Answers the page's wish for a window of `size` (in points).
    pub fn open(sh: &Rc<Shared>, args: &ICoreWebView2NewWindowRequestedEventArgs, size: (u32, u32)) -> Result<()> {
        let (env, private) = sh.env.borrow().clone().ok_or_else(|| anyhow!("no environment"))?;
        let mut main = HWND::default();
        let c = sh.controller.borrow().clone().ok_or_else(|| anyhow!("no page"))?;
        // SAFETY: documented window and WebView2 calls on the window's thread;
        // strings are terminated and live through their call.
        unsafe {
            c.ParentWindow(&mut main)?;
            let main = GetAncestor(main.0 as isize, GA_ROOT);
            let class = wide("RustRemoteSignIn");
            if !REGISTERED.replace(true) {
                let mut k: WNDCLASSW = std::mem::zeroed();
                k.lpfnWndProc = Some(on_message);
                (k.hInstance, k.lpszClassName) = (GetModuleHandleW(std::ptr::null()), class.as_ptr());
                (k.hCursor, k.hbrBackground) = (LoadCursorW(0, IDC_ARROW), 6); // COLOR_WINDOW + 1
                RegisterClassW(&k);
            }
            let scale = |v: u32, most: u32| (v.clamp(300, most) * GetDpiForWindow(main).max(96) / 96) as i32;
            let (w, h) = (scale(size.0, 1000), scale(size.1, 800));
            let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            GetWindowRect(main, &mut r);
            let (x, y) = ((r.left + r.right - w) / 2, (r.top + r.bottom - h) / 2);
            let style = WS_POPUPWINDOW | WS_CAPTION | WS_THICKFRAME | win::WS_CLIPCHILDREN;
            let window = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), style, x, y.max(0), w, h, main, 0, GetModuleHandleW(std::ptr::null()), std::ptr::null());
            if window == 0 {
                return Err(anyhow!("no window"));
            }
            set_title(window, "");
            OWNERS.with_borrow_mut(|o| o.push((window, Rc::downgrade(sh))));
            sh.popups.borrow_mut().push(Popup { window, controller: None });

            let wait = args.GetDeferral()?;
            args.SetHandled(BOOL::from(true))?;
            let (tab, args) = (sh.clone(), args.clone());
            let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, c| {
                let r = hr.map_err(|e| anyhow!("{e}")).and_then(|()| c.ok_or_else(|| anyhow!("no controller")));
                if let Err(e) = r.and_then(|c| ready(&tab, window, c, &args)) {
                    tab.log(format!("a sign-in window could not open: {e}"));
                    close(&tab, |p| p.window == window);
                }
                wait.Complete()
            }));
            let r = make_controller(&env, HWND(window as *mut c_void), private, &done);
            if r.is_err() {
                close(sh, |p| p.window == window);
            }
            r
        }
    }

    fn ready(sh: &Rc<Shared>, window: isize, c: ICoreWebView2Controller, args: &ICoreWebView2NewWindowRequestedEventArgs) -> Result<()> {
        // SAFETY: documented WebView2 calls with live objects, on the window's thread.
        unsafe {
            let known = sh.popups.borrow_mut().iter_mut().find(|p| p.window == window).map(|p| p.controller = Some(c.clone())).is_some();
            if !known {
                return Ok(c.Close()?); // closed meanwhile, with its tab perhaps
            }
            c.SetBounds(inside(window))?;
            let v = c.CoreWebView2()?;
            protect(sh, &v)?;
            let mut token = EventRegistrationToken::default();
            v.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |view, _| {
                    if let Some(v) = view {
                        set_title(window, &take(|p| v.Source(p)));
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let w = Rc::downgrade(sh);
            v.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    // Not from inside its own event: the window does it next.
                    if w.strong_count() > 0 {
                        PostMessageW(window, WM_CLOSE, 0, 0);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            args.SetNewWindow(&v)?;
            sh.log("opened a sign-in window");
            if sh.visible.get() {
                show(sh, true);
                SetForegroundWindow(window);
            } else {
                c.SetIsVisible(BOOL::from(false))?;
            }
        }
        Ok(())
    }

    /// Sign-in windows go with their tab: on top of it, or out of sight.
    pub fn show(sh: &Shared, on: bool) {
        let all: Vec<_> = sh.popups.borrow().iter().map(|p| (p.window, p.controller.clone())).collect();
        for (window, c) in all {
            let Some(c) = c else { continue };
            // SAFETY: plain calls on live objects; a stale window is refused.
            unsafe {
                let _ = c.SetIsVisible(BOOL::from(on));
                ShowWindow(window, if on { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }

    pub fn close(sh: &Shared, which: impl Fn(&Popup) -> bool) {
        let (gone, stay): (Vec<_>, Vec<_>) = sh.popups.take().into_iter().partition(which);
        sh.popups.replace(stay);
        for p in gone {
            OWNERS.with_borrow_mut(|o| o.retain(|(w, _)| *w != p.window));
            // SAFETY: closes our own view and window; neither is used afterwards.
            unsafe {
                if let Some(c) = p.controller {
                    let _ = c.Close();
                }
                DestroyWindow(p.window);
            }
        }
    }
}

pub struct CloudTab {
    sh: Rc<Shared>,
    id: String,
    profile: PathBuf,
    /// Nothing stays on this PC: a private window, as in Edge.
    private: bool,
    windows_account: bool,
    started: bool,
    shown: bool,
    last: RECT,
    /// The window the view lives in (null until started).
    parent: HWND,
}

impl CloudTab {
    pub fn new(s: &Session, ctx: &egui::Context) -> Self {
        let private = rules::private(s, rustremote::policy::get());
        let sh = Shared { page: Page::new(ctx), controller: RefCell::new(None), env: RefCell::new(None), popups: RefCell::default() };
        Self {
            sh: Rc::new(sh),
            id: s.id.clone(),
            profile: profile_dir(&s.id),
            private,
            windows_account: !private && s.cloud.windows_account,
            started: false,
            shown: true,
            last: RECT::default(),
            parent: HWND::default(),
        }
    }

    fn start(&mut self, parent: HWND, bounds: RECT) -> Result<()> {
        if self.private {
            let _ = std::fs::remove_dir_all(&self.profile); // left over from a kept sign-in
        }
        std::fs::create_dir_all(&self.profile)?;
        if let Some(web) = self.profile.parent() {
            crate::winsec::make_private(web);
        }
        self.parent = parent;
        // SAFETY: a style change on our own window, then documented WebView2
        // calls on the thread that owns the window.
        unsafe {
            let style = GetWindowLongPtrW(parent, GWL_STYLE);
            SetWindowLongPtrW(parent, GWL_STYLE, style | WS_CLIPCHILDREN.0 as isize);
            let options = CoreWebView2EnvironmentOptions::default();
            options.set_allow_single_sign_on_using_os_primary_account(self.windows_account);
            let options: ICoreWebView2EnvironmentOptions = options.into();
            let (sh, private) = (self.sh.clone(), self.private);
            let done = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                let r = hr.map_err(|e| anyhow!("{e}")).and_then(|()| env.ok_or_else(|| anyhow!("no environment")));
                if let Err(e) = r.and_then(|env| make_view(&sh, &env, parent, bounds, private)) {
                    sh.fail(format!("Microsoft Edge WebView2 could not start: {e}"));
                }
                Ok(())
            }));
            CreateCoreWebView2EnvironmentWithOptions(PCWSTR::null(), &HSTRING::from(self.profile.as_path()), &options, &done)
                .map_err(|e| anyhow!("Microsoft Edge WebView2 isn't available ({e}). It is part of Windows 11; on Windows 10, install the \"WebView2 Runtime\" from Microsoft."))
        }
    }

    fn toolbar(&self, ui: &mut egui::Ui) {
        let view = self.sh.view();
        let (Some(click), Some(v)) = (self.sh.toolbar(ui, view.is_some(), self.private), &view) else { return };
        // SAFETY: plain calls on a live object, on its own thread.
        let _ = unsafe {
            match click {
                Click::Back => v.GoBack(),
                Click::Reload => v.Reload(),
                Click::Home => v.Navigate(&HSTRING::from(HOME)),
            }
        };
    }

    fn set_visible(&mut self, on: bool) {
        if self.shown != on {
            self.shown = on;
            self.sh.visible.set(on);
            if !on {
                give_back_keyboard(self.parent);
            }
            let c = self.sh.controller.borrow().clone();
            if let Some(c) = c {
                // SAFETY: plain call on a live object.
                let _ = unsafe { c.SetIsVisible(BOOL::from(on)) };
            }
            popup::show(&self.sh, on);
        }
    }
}

fn make_view(sh: &Rc<Shared>, env: &ICoreWebView2Environment, parent: HWND, bounds: RECT, private: bool) -> Result<()> {
    if sh.closed.get() {
        return Ok(());
    }
    let s2 = sh.clone();
    let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, controller| {
        let r = hr.map_err(|e| anyhow!("{e}")).and_then(|()| controller.ok_or_else(|| anyhow!("no controller")));
        if let Err(e) = r.and_then(|c| set_up(&s2, c, bounds)) {
            s2.fail(format!("Microsoft Edge WebView2 could not start: {e}"));
        }
        Ok(())
    }));
    *sh.env.borrow_mut() = Some((env.clone(), private));
    make_controller(env, parent, private, &done)
}

fn make_controller(env: &ICoreWebView2Environment, parent: HWND, private: bool, done: &ICoreWebView2CreateCoreWebView2ControllerCompletedHandler) -> Result<()> {
    // SAFETY: documented WebView2 calls with live objects.
    unsafe {
        let env10: ICoreWebView2Environment10 = env.cast()?;
        let o = env10.CreateCoreWebView2ControllerOptions()?;
        o.SetIsInPrivateModeEnabled(BOOL::from(private))?;
        env10.CreateCoreWebView2ControllerWithOptions(parent, &o, done)?;
    }
    Ok(())
}

/// The rules for every page, in the tab and in a sign-in window.
fn protect(sh: &Rc<Shared>, v: &ICoreWebView2) -> Result<()> {
    // SAFETY: documented WebView2 calls with live objects, all on the window's thread.
    unsafe {
        let s: ICoreWebView2Settings4 = v.Settings()?.cast()?;
        s.SetAreDevToolsEnabled(false)?;
        s.SetAreHostObjectsAllowed(false)?;
        s.SetIsWebMessageEnabled(false)?;
        s.SetIsStatusBarEnabled(false)?;
        s.SetIsPasswordAutosaveEnabled(false)?;
        s.SetIsGeneralAutofillEnabled(false)?;
        // The callbacks hold the tab's state weakly: it owns the controller.
        let mut token = EventRegistrationToken::default();
        let w = Rc::downgrade(sh);
        v.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let (Some(sh), Some(a)) = (w.upgrade(), args) {
                    let url = take(|p| a.Uri(p));
                    if !allowed(&url) {
                        sh.log("blocked a page that isn't encrypted (https)");
                        a.SetCancel(BOOL::from(true))?;
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let w = Rc::downgrade(sh);
        v.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(move |view, args| {
                let (Some(sh), Some(v), Some(a)) = (w.upgrade(), view, args) else { return Ok(()) };
                let url = take(|p| a.Uri(p));
                let mut popup = BOOL::default();
                if let Ok(f) = a.WindowFeatures() {
                    f.HasSize(&mut popup)?;
                }
                match new_window(&url, popup.as_bool()) {
                    NewWindow::Block => a.SetHandled(BOOL::from(true))?,
                    NewWindow::ThisTab => {
                        a.SetHandled(BOOL::from(true))?;
                        sh.log(format!("opening {} in this tab", host_of(&url)));
                        v.Navigate(&HSTRING::from(url))?;
                    }
                    NewWindow::Popup => {
                        let (mut width, mut height) = (0, 0);
                        if let Ok(f) = a.WindowFeatures() {
                            let _ = (f.Width(&mut width), f.Height(&mut height));
                        }
                        if let Err(e) = popup::open(&sh, &a, (width, height)) {
                            sh.log(format!("a sign-in window could not open: {e}"));
                            a.SetHandled(BOOL::from(true))?;
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

fn set_up(sh: &Rc<Shared>, c: ICoreWebView2Controller, bounds: RECT) -> Result<()> {
    // SAFETY: documented WebView2 calls with live objects, all on the window's thread.
    unsafe {
        if sh.closed.get() {
            return Ok(c.Close()?); // the tab was closed meanwhile
        }
        c.SetBounds(bounds)?;
        c.SetIsVisible(BOOL::from(sh.visible.get()))?; // hidden while starting
        let v = c.CoreWebView2()?;
        protect(sh, &v)?;
        let mut token = EventRegistrationToken::default();
        let w = Rc::downgrade(sh);
        v.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |view, _| {
                if let (Some(sh), Some(v)) = (w.upgrade(), view) {
                    let url = take(|p| v.Source(p));
                    sh.moved_to(url);
                }
                Ok(())
            })),
            &mut token,
        )?;
        let w = Rc::downgrade(sh);
        v.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
                if let (Some(sh), Some(a)) = (w.upgrade(), args) {
                    let mut ok = BOOL::default();
                    a.IsSuccess(&mut ok)?;
                    if ok.as_bool() {
                        sh.loaded();
                    } else {
                        let mut why = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                        a.WebErrorStatus(&mut why)?;
                        sh.log(format!("the page did not load (error {})", why.0));
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        let w = Rc::downgrade(sh);
        v.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |view, args| {
                if let (Some(sh), Some(a)) = (w.upgrade(), args) {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                    a.ProcessFailedKind(&mut kind)?;
                    if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED {
                        sh.controller.borrow_mut().take();
                        popup::close(&sh, |_| true);
                        sh.fail("Microsoft Edge WebView2 ended unexpectedly".into());
                    } else if kind == COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED {
                        sh.log("the page crashed; loading it again");
                        if let Some(v) = view {
                            v.Reload()?;
                        }
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
        *sh.controller.borrow_mut() = Some(c);
        sh.log(format!("opening {HOME}"));
        v.Navigate(&HSTRING::from(HOME))?;
    }
    Ok(())
}

/// A hidden (or closed) web view keeps the keyboard if it had it, so typing,
/// maybe a password, would go into the web page. The view's windows are the
/// only ones inside ours that can have it while this tab is on screen.
fn give_back_keyboard(parent: HWND) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows_sys::Win32::UI::WindowsAndMessaging::IsChild;
    let parent = parent.0 as isize;
    // SAFETY: plain window calls; a null or stale handle is refused.
    unsafe {
        let f = GetFocus();
        if parent != 0 && f != 0 && IsChild(parent, f) != 0 {
            SetFocus(parent);
        }
    }
}

fn same(a: &RECT, b: &RECT) -> bool {
    (a.left, a.top, a.right, a.bottom) == (b.left, b.top, b.right, b.bottom)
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
        let px = |v: f32| (v * host.pixels_per_point).round() as i32;
        let bounds = RECT { left: px(rect.min.x), top: px(rect.min.y), right: px(rect.max.x), bottom: px(rect.max.y) };
        if !self.started && rules::is_wiping(&self.id) {
            finish_forgetting();
            rules::waiting(ui, rect, "Removing the earlier sign-in…");
            return;
        }
        if !self.started {
            self.started = true;
            self.last = bounds;
            let r = if host.parent_hwnd == 0 { Err(anyhow!("the main window isn't available")) } else { self.start(HWND(host.parent_hwnd as *mut c_void), bounds) };
            if let Err(e) = r {
                self.sh.fail(format!("{e:#}"));
            }
        }
        let c = self.sh.controller.borrow().clone();
        match c {
            Some(c) => {
                let mut now = RECT::default();
                // SAFETY: plain calls on a live object.
                unsafe {
                    if !same(&self.last, &bounds) || c.Bounds(&mut now).is_err() || !same(&now, &bounds) {
                        let _ = c.SetBounds(bounds);
                        self.last = bounds;
                    }
                }
                self.set_visible(true);
            }
            None => rules::waiting(ui, rect, "Opening Windows 365…"),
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
        // Only if on screen: a hidden tab has done this already, and the
        // keyboard may now be in another tab's window.
        if self.shown {
            give_back_keyboard(self.parent);
        }
        popup::close(&self.sh, |_| true);
        let c = self.sh.controller.borrow_mut().take();
        if let Some(c) = c {
            // SAFETY: closes our own view; the object isn't used afterwards.
            let _ = unsafe { c.Close() };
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
mod tests {
    use super::*;
    use crate::store;
    use std::time::{Duration, Instant};
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, MSG, PM_REMOVE, WINDOW_EX_STYLE, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    #[test]
    fn hiding_or_closing_the_tab_takes_the_keyboard_back() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        let s = Session { protocol: store::Protocol::CloudPc, ..Session::default() };
        // SAFETY: windows of our own on this thread, destroyed below. A child
        // window stands in for the web view.
        unsafe {
            let parent = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 300, 200, None, None, None, None).unwrap();
            let child = CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), w!(""), WS_CHILD | WS_VISIBLE, 0, 0, 100, 20, parent, None, None, None).unwrap();
            let (p, ch) = (parent.0 as isize, child.0 as isize);
            for close in [false, true] {
                let mut tab = CloudTab::new(&s, &egui::Context::default());
                tab.parent = parent;
                SetFocus(ch);
                assert_eq!(GetFocus(), ch);
                if close {
                    tab.disconnect();
                } else {
                    tab.hidden();
                }
                assert_eq!(GetFocus(), p, "close: {close}");
                // A tab that is already hidden leaves other windows alone.
                if !close {
                    SetFocus(ch);
                    tab.hidden();
                    tab.disconnect();
                    assert_eq!(GetFocus(), ch);
                }
            }
            let _ = DestroyWindow(parent);
        }
    }

    #[test]
    fn a_sign_in_still_in_use_is_removed_later() {
        use std::os::windows::fs::OpenOptionsExt;
        let id = store::new_id();
        let d = profile_dir(&id);
        std::fs::create_dir_all(&d).unwrap();
        // Open for this process only, as Edge has its files.
        let f = std::fs::OpenOptions::new().create(true).truncate(true).write(true).share_mode(0).open(d.join("Cookies")).unwrap();
        assert!(forget(&id).is_err() && d.exists());
        forget_deleted(&id);
        assert!(rules::is_wiping(&id));
        drop(f);
        let t = Instant::now();
        while d.exists() || rules::is_wiping(&id) {
            assert!(t.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Edge itself obeys variables like WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
    /// (a debugging port, say), whatever the app asks for. This one names a
    /// browser that isn't there, which is easy to see.
    #[test]
    fn variables_cannot_change_the_browser() {
        const CHILD: &str = "RR_WEBVIEW_CHILD";
        const FOLDER: &str = "WEBVIEW2_BROWSER_EXECUTABLE_FOLDER";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "cloudpc::tests::variables_cannot_change_the_browser", "--nocapture"])
                .env(CHILD, "1")
                .env(FOLDER, "C:\\rr-no-such-folder")
                .output()
                .unwrap();
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            return;
        }
        let version = || {
            let mut v = PWSTR::null();
            // SAFETY: an out-parameter; the string is freed by `take`.
            unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut v) }.map(|()| take(|p| {
                // SAFETY: a valid out-parameter.
                unsafe { *p = v };
                Ok(())
            }))
        };
        let before = version();
        assert!(before.as_ref().map_or(true, String::is_empty), "the variable is obeyed: {before:?}");
        crate::winsec::harden_process();
        match version() {
            Ok(v) if !v.is_empty() => {}
            // Fine on a computer without WebView2, but only there.
            other => assert!(!std::path::Path::new("C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application").exists(), "{other:?}"),
        }
    }

    /// A sign-in window follows the tab's rules, is out of sight when the tab
    /// is (a locked vault), and goes with it. Shows a small window for a moment.
    #[test]
    #[ignore = "needs internet"]
    fn a_sign_in_window_goes_with_its_tab() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowTextW, IsWindow, IsWindowVisible};
        crate::winsec::harden_process();
        let mut tab = CloudTab::new(&Session { protocol: store::Protocol::CloudPc, ..Session::default() }, &egui::Context::default());
        // SAFETY: windows of our own on this thread, destroyed below.
        unsafe {
            let _ = windows::Win32::System::Ole::OleInitialize(None);
            let parent = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 1100, 800, None, None, None, None).unwrap();
            tab.start(parent, RECT { left: 0, top: 0, right: 1000, bottom: 700 }).unwrap();
            let until = |what: &str, done: &dyn Fn() -> bool| {
                let t = Instant::now();
                while !done() {
                    assert!(t.elapsed() < Duration::from_secs(60), "{what}: {:?}", tab.sh.page.log.borrow());
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            };
            until("the page", &|| host_of(&tab.sh.url.borrow()) == "login.microsoftonline.com");
            let run = |js: PCWSTR| tab.sh.view().unwrap().ExecuteScript(js, None).unwrap();
            let popups = || tab.sh.popups.borrow().iter().filter(|p| p.controller.is_some()).map(|p| p.window).collect::<Vec<_>>();
            let open = w!("window.rr = window.open('https://login.microsoftonline.com/', '', 'width=300,height=300')");
            run(open);
            until("the window", &|| popups().len() == 1);
            let first = popups()[0];
            assert!(IsWindowVisible(first) != 0);
            until("the site in its title", &|| {
                let mut t = [0u16; 100];
                let n = GetWindowTextW(first, t.as_mut_ptr(), 100);
                String::from_utf16_lossy(&t[..n as usize]).starts_with("login.")
            });
            run(w!("window.rr.location = 'http://plain.invalid/'"));
            until("the refusal", &|| tab.sh.page.log.borrow().iter().any(|l| l.contains("isn't encrypted")));
            popup::show(&tab.sh, false);
            assert!(IsWindowVisible(first) == 0);
            popup::show(&tab.sh, true);
            assert!(IsWindowVisible(first) != 0);
            run(w!("window.rr.close()"));
            until("the page to close it", &|| popups().is_empty());
            assert!(IsWindow(first) == 0);
            run(open);
            until("another window", &|| popups().len() == 1);
            let second = popups()[0];
            tab.disconnect();
            assert!(IsWindow(second) == 0);
            let _ = DestroyWindow(parent);
        }
    }

    /// Real WebView2 under the hardened DLL rules, up to Microsoft's sign-in
    /// page. Needs internet; nothing is shown or typed.
    #[test]
    #[ignore = "needs internet"]
    fn reaches_the_microsoft_sign_in_page() {
        crate::winsec::harden_process();
        let mut s = Session { protocol: store::Protocol::CloudPc, ..Session::default() };
        for keep in [false, true] {
            s.cloud.stay_signed_in = keep;
            let mut tab = CloudTab::new(&s, &egui::Context::default());
            assert_eq!(tab.private, !keep);
            // SAFETY: a hidden window of our own, destroyed below.
            unsafe {
                let _ = windows::Win32::System::Ole::OleInitialize(None);
                let parent = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 1100, 800, None, None, None, None).unwrap();
                tab.start(parent, RECT { left: 0, top: 0, right: 1000, bottom: 700 }).unwrap();
                let t = Instant::now();
                while host_of(&tab.sh.url.borrow()) != "login.microsoftonline.com" {
                    assert!(t.elapsed() < Duration::from_secs(60) && !matches!(tab.status(), TabStatus::Closed(_)), "{:?}", tab.log());
                    let mut m = MSG::default();
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                tab.disconnect();
                assert_eq!(tab.status(), TabStatus::Closed(None));
                let _ = DestroyWindow(parent);
            }
            let t = Instant::now();
            forget_deleted(&s.id); // removed by itself once Edge lets go
            while profile_dir(&s.id).exists() || rules::is_wiping(&s.id) {
                assert!(t.elapsed() < Duration::from_secs(30), "Edge lets go of its files");
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}
