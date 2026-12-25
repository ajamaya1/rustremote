//! Windows 365 Cloud PCs in a tab, on Windows (the Mac's is cloudpc_mac.rs,
//! and cloud_rules.rs has what they share). Microsoft supports only Windows App and its
//! web client for them, so this shows that web client in an embedded Microsoft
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
    SourceChangedEventHandler,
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
        let sh = Shared { page: Page::new(ctx), controller: RefCell::new(None) };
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
    // SAFETY: documented WebView2 calls with live objects.
    unsafe {
        let env10: ICoreWebView2Environment10 = env.cast()?;
        let o = env10.CreateCoreWebView2ControllerOptions()?;
        o.SetIsInPrivateModeEnabled(BOOL::from(private))?;
        env10.CreateCoreWebView2ControllerWithOptions(parent, &o, &done)?;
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
                    NewWindow::Popup => {}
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
        egui::Frame::new().inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| self.toolbar(ui));
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        let px = |v: f32| (v * host.pixels_per_point).round() as i32;
        let bounds = RECT { left: px(rect.min.x), top: px(rect.min.y), right: px(rect.max.x), bottom: px(rect.max.y) };
        if !self.started && rules::is_wiping(&self.id) {
            finish_forgetting();
            rules::waiting(ui, rect, "Removing the earlier sign-in ...");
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
            None => rules::waiting(ui, rect, "Opening Windows 365 ..."),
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
