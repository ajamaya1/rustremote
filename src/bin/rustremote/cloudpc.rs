//! Windows 365 Cloud PCs in a tab. Microsoft supports only Windows App and its
//! web client for them, so this shows that web client in an embedded Microsoft
//! Edge (WebView2). Sign-in, MFA and company rules are Microsoft's own pages;
//! RustRemote never sees the password.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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

use crate::theme;
use crate::store::{self, Session};
use crate::tabs::{TabHost, TabSession, TabStatus};

/// Microsoft's page with your Cloud PCs.
pub const HOME: &str = "https://windows.cloud.microsoft/";

/// Edge's files for one session: cookies (your sign-in) and cache.
pub fn profile_dir(id: &str) -> PathBuf {
    let base = match (std::env::var_os("RUSTREMOTE_DATA_DIR"), std::env::var_os("LOCALAPPDATA")) {
        (None, Some(d)) => PathBuf::from(d).join("RustRemote"),
        _ => store::data_dir(),
    };
    base.join("web").join(crate::winrdp::file_id(id))
}

/// Forgets a saved sign-in. False if Edge still has the files open.
pub fn forget(id: &str) -> bool {
    let d = profile_dir(id);
    !d.exists() || std::fs::remove_dir_all(&d).is_ok()
}

/// Only encrypted pages may open in the tab.
fn allowed(url: &str) -> bool {
    url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) || url == "about:blank"
}

/// "https://login.microsoftonline.com/x?y" -> "login.microsoftonline.com".
fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.rsplit('@').next().unwrap_or("")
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
    ctx: egui::Context,
    status: RefCell<TabStatus>,
    log: RefCell<Vec<String>>,
    controller: RefCell<Option<ICoreWebView2Controller>>,
    url: RefCell<String>,
    closed: Cell<bool>,
    /// Whether the tab is on screen, for a view that is still being made.
    visible: Cell<bool>,
}

impl Shared {
    fn log(&self, line: impl Into<String>) {
        let mut l = self.log.borrow_mut();
        l.push(line.into());
        let excess = l.len().saturating_sub(200);
        l.drain(..excess);
        self.ctx.request_repaint();
    }
    fn fail(&self, why: String) {
        self.log(why.clone());
        if !matches!(*self.status.borrow(), TabStatus::Closed(_)) {
            *self.status.borrow_mut() = TabStatus::Closed(Some(why));
        }
    }
    fn view(&self) -> Option<ICoreWebView2> {
        let c = self.controller.borrow().clone()?;
        // SAFETY: plain call on a live object.
        unsafe { c.CoreWebView2() }.ok()
    }
}

pub struct CloudTab {
    sh: Rc<Shared>,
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
        let keep = s.cloud.stay_signed_in && !rustremote::policy::get().no_saved_passwords;
        let sh = Shared {
            ctx: ctx.clone(),
            status: RefCell::new(TabStatus::Connecting),
            log: RefCell::new(Vec::new()),
            controller: RefCell::new(None),
            url: RefCell::new(HOME.into()),
            closed: Cell::new(false),
            visible: Cell::new(true),
        };
        Self {
            sh: Rc::new(sh),
            profile: profile_dir(&s.id),
            private: !keep,
            windows_account: keep && s.cloud.windows_account,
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
        theme::tool_row(ui, |ui| {
            let view = self.sh.view();
            ui.add_enabled_ui(view.is_some(), |ui| {
                // SAFETY: plain calls on a live object, on its own thread.
                unsafe {
                    if theme::icon_button(ui, theme::Icon::Back, "Back", false).clicked() {
                        let _ = view.as_ref().map(|v| v.GoBack());
                    }
                    if theme::icon_button(ui, theme::Icon::Sync, "Load the page again", false).clicked() {
                        let _ = view.as_ref().map(|v| v.Reload());
                    }
                    if theme::tool(ui, false, "My Cloud PCs").clicked() {
                        let _ = view.as_ref().map(|v| v.Navigate(&HSTRING::from(HOME)));
                    }
                }
            });
            theme::tool_gap(ui);
            // Shown so that nobody types a password into the wrong site.
            theme::icon(ui, theme::Icon::Lock);
            ui.label(host_of(&self.sh.url.borrow())).on_hover_text("The site you are on");
            if self.private {
                theme::small(ui, "Private: you sign in each time");
            }
        });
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
                    let changed = host_of(&url) != host_of(&sh.url.borrow());
                    *sh.url.borrow_mut() = url.clone();
                    if changed {
                        sh.log(format!("now at {}", host_of(&url)));
                    }
                    sh.ctx.request_repaint();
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
                        if *sh.status.borrow() == TabStatus::Connecting {
                            *sh.status.borrow_mut() = TabStatus::Connected;
                        }
                    } else {
                        let mut why = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                        a.WebErrorStatus(&mut why)?;
                        sh.log(format!("the page did not load (error {})", why.0));
                    }
                    sh.ctx.request_repaint();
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
                if !allowed(&url) {
                    a.SetHandled(BOOL::from(true))?;
                } else if !popup.as_bool() {
                    // A Cloud PC wants its own browser tab: use this one.
                    a.SetHandled(BOOL::from(true))?;
                    sh.log(format!("opening {} in this tab", host_of(&url)));
                    v.Navigate(&HSTRING::from(url))?;
                } // Small sign-in windows open as such: they talk to the page that opened them.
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
        self.toolbar(ui);
        let rect = ui.available_rect_before_wrap();
        ui.allocate_rect(rect, egui::Sense::hover());
        let px = |v: f32| (v * host.pixels_per_point).round() as i32;
        let bounds = RECT { left: px(rect.min.x), top: px(rect.min.y), right: px(rect.max.x), bottom: px(rect.max.y) };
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
            None => {
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "Opening Windows 365…", egui::FontId::proportional(16.0), ui.visuals().text_color());
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            }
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

/// Is there a kept sign-in for this session?
pub fn has_profile(id: &str) -> bool {
    Path::is_dir(&profile_dir(id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, MSG, PM_REMOVE, WINDOW_EX_STYLE, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };

    #[test]
    fn only_https_and_the_real_host_is_shown() {
        assert!(allowed(HOME) && allowed("HTTPS://x/") && allowed("about:blank"));
        for bad in ["http://windows.cloud.microsoft/", "file:///C:/x", "javascript:1", "ms-settings:", "", "https:/"] {
            assert!(!allowed(bad), "{bad}");
        }
        assert_eq!(host_of("https://login.microsoftonline.com/a?b=https://x.y/"), "login.microsoftonline.com");
        assert_eq!(host_of("https://login.microsoftonline.com@evil.example/a"), "evil.example");
        assert_eq!(host_of("https://h.example?x=/y"), "h.example");
    }

    #[test]
    fn an_imported_id_cannot_point_elsewhere() {
        let web = profile_dir("abc").parent().unwrap().to_path_buf();
        for bad in ["", "..", "..\\..", "C:\\Users", "\\\\host\\share", "a/../../b"] {
            let d = profile_dir(bad);
            assert_eq!(d.parent(), Some(web.as_path()), "{bad}");
            assert!(d.file_name().is_some(), "{bad}");
        }
    }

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
            while !forget(&s.id) {
                assert!(t.elapsed() < Duration::from_secs(30), "Edge lets go of its files");
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
}
