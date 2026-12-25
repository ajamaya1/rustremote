//! Windows 365 Cloud PCs in a tab, on Windows (the Mac's is cloudpc_mac.rs,
//! and cloud_rules.rs has what they share). Microsoft supports only Windows App
//! and its web client for them, so this shows that web client in an embedded Microsoft
//! Edge (WebView2). Sign-in, MFA and company rules are Microsoft's own pages;
//! RustRemote never sees the password.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, Result};
use eframe::egui;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler};
use windows::core::{Interface, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, SetWindowLongPtrW, GWL_STYLE, WS_CLIPCHILDREN};

use crate::cloud_rules::{self as rules, profile_dir, Click, Page, HOME};
use crate::store::Session;
use crate::tabs::{TabHost, TabSession, TabStatus};

mod guard;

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
    env: RefCell<Option<ICoreWebView2Environment>>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    /// Nothing stays on this PC: a private window, as in Edge.
    private: bool,
    /// The app's window that the view lies in (0 until started).
    parent: Cell<isize>,
    popups: RefCell<Vec<guard::Popup>>,
    /// Typing belongs to the page: it had the keyboard last, or was just opened.
    wants_keyboard: Cell<bool>,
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

pub struct CloudTab {
    sh: Rc<Shared>,
    id: String,
    profile: PathBuf,
    windows_account: bool,
    started: bool,
    shown: bool,
    last: RECT,
}

impl CloudTab {
    pub fn new(s: &Session, ctx: &egui::Context) -> Self {
        let private = rules::private(s, rustremote::policy::get());
        let sh = Shared {
            page: Page::new(ctx),
            env: RefCell::new(None),
            controller: RefCell::new(None),
            private,
            parent: Cell::new(0),
            popups: RefCell::default(),
            wants_keyboard: Cell::new(true),
        };
        Self {
            sh: Rc::new(sh),
            id: s.id.clone(),
            profile: profile_dir(&s.id),
            windows_account: !private && s.cloud.windows_account,
            started: false,
            shown: true,
            last: RECT::default(),
        }
    }

    fn start(&mut self, parent: HWND, bounds: RECT, url: &str) -> Result<()> {
        if self.sh.private {
            let _ = std::fs::remove_dir_all(&self.profile); // left over from a kept sign-in
        }
        std::fs::create_dir_all(&self.profile)?;
        if let Some(web) = self.profile.parent() {
            crate::winsec::make_private(web);
        }
        self.sh.parent.set(parent.0 as isize);
        // SAFETY: a style change on our own window, then documented WebView2
        // calls on the thread that owns the window.
        unsafe {
            let style = GetWindowLongPtrW(parent, GWL_STYLE);
            SetWindowLongPtrW(parent, GWL_STYLE, style | WS_CLIPCHILDREN.0 as isize);
            let options = CoreWebView2EnvironmentOptions::default();
            options.set_allow_single_sign_on_using_os_primary_account(self.windows_account);
            let options: ICoreWebView2EnvironmentOptions = options.into();
            let (sh, url) = (self.sh.clone(), url.to_string());
            let done = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, env| {
                let r = hr.map_err(|e| anyhow!("{e}")).and_then(|()| env.ok_or_else(|| anyhow!("no environment")));
                if let Err(e) = r.and_then(|env| make_view(&sh, &env, bounds, url.clone())) {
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
        let (Some(click), Some(v)) = (self.sh.toolbar(ui, view.is_some(), self.sh.private), &view) else { return };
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
                give_back_keyboard(self.sh.parent.get());
                self.sh.wants_keyboard.set(true); // when it is shown again
            }
            let c = self.sh.controller.borrow().clone();
            if let Some(c) = c {
                // SAFETY: plain call on a live object.
                let _ = unsafe { c.SetIsVisible(BOOL::from(on)) };
            }
            self.sh.show_popups(on);
        }
    }

    /// Who gets what is typed: the page, until the app around it is clicked or
    /// one of its text boxes is in use. As in Remote Desktop tabs.
    fn keyboard(&self, ctx: &egui::Context, c: &ICoreWebView2Controller) {
        let (parent, wants) = (self.sh.parent.get(), &self.sh.wants_keyboard);
        let clicked = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. })));
        // Until the button is up, a text box may still be about to take over.
        let pressing = ctx.input(|i| i.pointer.any_down());
        if clicked {
            give_back_keyboard(parent);
            wants.set(false);
        } else if has_keyboard(parent) {
            wants.set(true);
        } else if wants.get() && !pressing && ctx.memory(|m| m.focused().is_none()) && app_has_keyboard(parent) {
            // SAFETY: plain call on a live object.
            let _ = unsafe { c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
        }
    }
}

fn make_view(sh: &Rc<Shared>, env: &ICoreWebView2Environment, bounds: RECT, url: String) -> Result<()> {
    if sh.closed.get() {
        return Ok(());
    }
    *sh.env.borrow_mut() = Some(env.clone());
    let s2 = sh.clone();
    let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, controller| {
        let r = hr.map_err(|e| anyhow!("{e}")).and_then(|()| controller.ok_or_else(|| anyhow!("no controller")));
        if let Err(e) = r.and_then(|c| set_up(&s2, c, bounds, &url)) {
            s2.fail(format!("Microsoft Edge WebView2 could not start: {e}"));
        }
        Ok(())
    }));
    make_controller(env, HWND(sh.parent.get() as *mut c_void), sh.private, &done)
}

/// A view in this window, with nothing kept if `private`.
fn make_controller(env: &ICoreWebView2Environment, window: HWND, private: bool, done: &ICoreWebView2CreateCoreWebView2ControllerCompletedHandler) -> Result<()> {
    // SAFETY: documented WebView2 calls with live objects.
    unsafe {
        let env10: ICoreWebView2Environment10 = env.cast()?;
        let o = env10.CreateCoreWebView2ControllerOptions()?;
        o.SetIsInPrivateModeEnabled(BOOL::from(private))?;
        env10.CreateCoreWebView2ControllerWithOptions(window, &o, done)?;
    }
    Ok(())
}

fn set_up(sh: &Rc<Shared>, c: ICoreWebView2Controller, bounds: RECT, url: &str) -> Result<()> {
    // SAFETY: documented WebView2 calls with live objects, all on the window's thread.
    unsafe {
        if sh.closed.get() {
            return Ok(c.Close()?); // the tab was closed meanwhile
        }
        c.SetBounds(bounds)?;
        c.SetIsVisible(BOOL::from(sh.visible.get()))?; // hidden while starting
        let v = guard::set_rules(sh, &c, true)?;
        guard::app_keys(&c, sh.parent.get())?;
        *sh.controller.borrow_mut() = Some(c);
        sh.log(format!("opening {url}"));
        v.Navigate(&HSTRING::from(url))?;
    }
    Ok(())
}

/// A hidden (or closed) web view keeps the keyboard if it had it, so typing,
/// maybe a password, would go into the web page. The view's windows are the
/// only ones inside ours that can have it while this tab is on screen.
fn give_back_keyboard(parent: isize) {
    if has_keyboard(parent) {
        // SAFETY: a plain call; a stale handle is refused.
        unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(parent) };
    }
}

/// Does typing go to something inside this window?
fn has_keyboard(parent: isize) -> bool {
    use windows_sys::Win32::UI::{Input::KeyboardAndMouse::GetFocus, WindowsAndMessaging::IsChild};
    // SAFETY: only compares window handles.
    unsafe {
        let f = GetFocus();
        parent != 0 && f != 0 && IsChild(parent, f) != 0
    }
}

/// Is it the app's own window that has the keyboard (not another program's, or
/// a sign-in window)?
fn app_has_keyboard(parent: isize) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus};
    // SAFETY: plain questions.
    let (f, active) = unsafe { (GetFocus(), GetActiveWindow()) };
    parent != 0 && (f == parent || (f == 0 && active == parent))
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
        if host.tools() {
            self.toolbar(ui);
        }
        let rect = host.area(ui);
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
            let r = if host.parent_hwnd == 0 { Err(anyhow!("the main window isn't available")) } else { self.start(HWND(host.parent_hwnd as *mut c_void), bounds, HOME) };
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
                self.keyboard(ui.ctx(), &c);
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1)); // notice where the keyboard is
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
            give_back_keyboard(self.sh.parent.get());
        }
        self.sh.close_popups(|_| true);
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
    use crate::cloud_rules::host_of;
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
                tab.sh.parent.set(p);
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
            assert_eq!(tab.sh.private, !keep);
            // SAFETY: a hidden window of our own, destroyed below.
            unsafe {
                let _ = windows::Win32::System::Ole::OleInitialize(None);
                let parent = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 1100, 800, None, None, None, None).unwrap();
                tab.start(parent, RECT { left: 0, top: 0, right: 1000, bottom: 700 }, HOME).unwrap();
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

#[cfg(test)]
#[path = "cloudpc/tests.rs"]
mod pages;
