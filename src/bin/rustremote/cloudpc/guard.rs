//! What the pages of a Windows 365 tab may do, and the small sign-in windows
//! they open.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use anyhow::{anyhow, Result};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CallDevToolsProtocolMethodCompletedHandler, ContainsFullScreenElementChangedEventHandler, ContextMenuRequestedEventHandler,
    CreateCoreWebView2ControllerCompletedHandler, DevToolsProtocolEventReceivedEventHandler, DownloadStartingEventHandler, GetNonDefaultPermissionSettingsCompletedHandler,
    LaunchingExternalUriSchemeEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler, NewWindowRequestedEventHandler, PermissionRequestedEventHandler,
    ProcessFailedEventHandler, SetPermissionStateCompletedHandler, SourceChangedEventHandler, WindowCloseRequestedEventHandler,
};
use windows::core::{w, Interface, HSTRING};
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::System::WinRT::EventRegistrationToken;

use super::{take, Shared};
use crate::cloud_rules::{self as rules, allowed, answer, host_of, new_window, Answer, NewWindow, Wish};
use crate::winkeys;

/// A sign-in window: on top of the app's own.
pub(super) struct Popup {
    window: isize,
    controller: ICoreWebView2Controller,
}

const ON: BOOL = BOOL(1);
const OFF: BOOL = BOOL(0);

fn wish(k: COREWEBVIEW2_PERMISSION_KIND) -> Wish {
    match k {
        COREWEBVIEW2_PERMISSION_KIND_CAMERA | COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => Wish::Camera,
        COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => Wish::Location,
        COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => Wish::Notifications,
        COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS => Wish::Downloads,
        COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => Wish::Clipboard,
        COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY => Wish::Sound,
        _ => Wish::Other,
    }
}

/// Which entries of the right-click menu save something ("saveImageAs").
fn saves(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("save")
}

/// Edge's settings for a view of ours, and the rules for its pages. The
/// callbacks hold the tab's state weakly: it owns the views.
///
/// # Safety
/// Live objects, on the window's thread.
pub(super) unsafe fn set_rules(sh: &Rc<Shared>, c: &ICoreWebView2Controller, main: bool) -> Result<ICoreWebView2> {
    let v = c.CoreWebView2()?;
    let s: ICoreWebView2Settings4 = v.Settings()?.cast()?;
    s.SetAreDevToolsEnabled(OFF)?;
    s.SetAreHostObjectsAllowed(OFF)?;
    s.SetIsWebMessageEnabled(OFF)?;
    s.SetIsStatusBarEnabled(OFF)?;
    s.SetIsPasswordAutosaveEnabled(OFF)?;
    s.SetIsGeneralAutofillEnabled(OFF)?;
    // Edge's own keys (print, find, reload) belong to the Cloud PC.
    s.SetAreBrowserAcceleratorKeysEnabled(OFF)?;
    pages(sh, &v, main)?;
    wishes(sh, &v, main)?;
    if !main {
        // Files dropped on the page would be sent.
        c.cast::<ICoreWebView2Controller4>()?.SetAllowExternalDrop(OFF)?;
        files(sh, &v)?;
    }
    windows(sh, &v, main)?;
    Ok(v)
}

/// Which pages open, and what the bar shows about them.
unsafe fn pages(sh: &Rc<Shared>, v: &ICoreWebView2, main: bool) -> Result<()> {
    let mut token = EventRegistrationToken::default();
    let w = Rc::downgrade(sh);
    v.add_NavigationStarting(
        &NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let (Some(sh), Some(a)) = (w.upgrade(), args) {
                if !allowed(&take(|p| a.Uri(p))) {
                    sh.say(rules::NOT_ENCRYPTED);
                    a.SetCancel(ON)?;
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    let w = Rc::downgrade(sh);
    v.add_SourceChanged(
        &SourceChangedEventHandler::create(Box::new(move |view, args| {
            let (Some(sh), Some(v)) = (w.upgrade(), view) else { return Ok(()) };
            let url = take(|p| v.Source(p));
            if !main {
                sh.popup_at(&v, &url);
                return Ok(());
            }
            let mut new = OFF;
            if args.is_some_and(|a| a.IsNewDocument(&mut new).is_ok()) && new.as_bool() {
                sh.notice.take();
            }
            sh.moved_to(url);
            Ok(())
        })),
        &mut token,
    )?;
    let w = Rc::downgrade(sh);
    v.add_NavigationCompleted(
        &NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            if let (Some(sh), Some(a)) = (w.upgrade(), args) {
                let mut ok = OFF;
                a.IsSuccess(&mut ok)?;
                if !ok.as_bool() {
                    let mut why = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    a.WebErrorStatus(&mut why)?;
                    sh.log(format!("the page did not load (error {})", why.0));
                } else if main {
                    sh.loaded();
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
                    sh.close_popups(|_| true);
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
    // Links to other programs, also from a frame inside the page.
    if let Ok(v) = v.cast::<ICoreWebView2_18>() {
        let w = Rc::downgrade(sh);
        v.add_LaunchingExternalUriScheme(
            &LaunchingExternalUriSchemeEventHandler::create(Box::new(move |_, args| {
                if let Some(a) = args {
                    a.SetCancel(ON)?;
                    if let Some(sh) = w.upgrade() {
                        sh.say(rules::NOT_ENCRYPTED);
                    }
                }
                Ok(())
            })),
            &mut token,
        )?;
    }
    Ok(())
}

/// Camera, microphone, location and so on.
unsafe fn wishes(sh: &Rc<Shared>, v: &ICoreWebView2, main: bool) -> Result<()> {
    let mut token = EventRegistrationToken::default();
    let w = Rc::downgrade(sh);
    v.add_PermissionRequested(
        &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(a) = args else { return Ok(()) };
            let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
            a.PermissionKind(&mut kind)?;
            let Answer::No(news) = answer(wish(kind), main) else { return Ok(()) };
            a.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
            if let Ok(a) = a.cast::<ICoreWebView2PermissionRequestedEventArgs3>() {
                a.SetSavesInProfile(OFF)?; // it is asked again each time, and told again
            }
            if let Some(sh) = w.upgrade() {
                match news {
                    Some(n) => sh.say(n),
                    None => sh.log(format!("not allowed in this tab (permission {})", kind.0)),
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    // Earlier versions let the user allow these for good.
    let profile = v.cast::<ICoreWebView2_13>()?.Profile()?;
    if let Ok(p) = profile.cast::<ICoreWebView2Profile4>() {
        let p2 = p.clone();
        p.GetNonDefaultPermissionSettings(&GetNonDefaultPermissionSettingsCompletedHandler::create(Box::new(move |hr, list| {
            hr?;
            let Some(list) = list else { return Ok(()) };
            let mut n = 0;
            list.Count(&mut n)?;
            for i in 0..n {
                let one = list.GetValueAtIndex(i)?;
                let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                one.PermissionKind(&mut kind)?;
                if answer(wish(kind), true) != Answer::Usual {
                    let from = HSTRING::from(take(|p| one.PermissionOrigin(p)));
                    p2.SetPermissionState(kind, &from, COREWEBVIEW2_PERMISSION_STATE_DEFAULT, &SetPermissionStateCompletedHandler::create(Box::new(|_| Ok(()))))?;
                }
            }
            Ok(())
        })))?;
    }
    Ok(())
}

/// Nothing is saved from a sign-in window or sent to it from this computer's
/// files.
unsafe fn files(sh: &Rc<Shared>, v: &ICoreWebView2) -> Result<()> {
    let mut token = EventRegistrationToken::default();
    let w = Rc::downgrade(sh);
    v.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
        &DownloadStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(a) = args {
                a.SetCancel(ON)?;
                a.SetHandled(ON)?; // without Edge's own window about it
                if let Some(sh) = w.upgrade() {
                    sh.say(rules::NO_DOWNLOADS);
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    v.cast::<ICoreWebView2_11>()?.add_ContextMenuRequested(
        &ContextMenuRequestedEventHandler::create(Box::new(move |_, args| {
            let Some(a) = args else { return Ok(()) };
            let items = a.MenuItems()?;
            let mut n = 0;
            items.Count(&mut n)?;
            for i in (0..n).rev() {
                if saves(&take(|p| items.GetValueAtIndex(i)?.Name(p))) {
                    items.RemoveValueAtIndex(i)?;
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    // Edge has no event for "choose a file"; its debugging interface does.
    let done = || CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|hr, _| hr));
    v.CallDevToolsProtocolMethod(w!("Page.enable"), w!("{}"), &done())?;
    v.CallDevToolsProtocolMethod(w!("Page.setInterceptFileChooserDialog"), w!(r#"{"enabled":true,"cancel":true}"#), &done())?;
    let w = Rc::downgrade(sh);
    v.GetDevToolsProtocolEventReceiver(w!("Page.fileChooserOpened"))?.add_DevToolsProtocolEventReceived(
        &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, _| {
            if let Some(sh) = w.upgrade() {
                sh.say(rules::NO_UPLOADS);
            }
            Ok(())
        })),
        &mut token,
    )?;
    Ok(())
}

/// New windows, closing them, full screen.
unsafe fn windows(sh: &Rc<Shared>, v: &ICoreWebView2, main: bool) -> Result<()> {
    let mut token = EventRegistrationToken::default();
    let w = Rc::downgrade(sh);
    v.add_NewWindowRequested(
        &NewWindowRequestedEventHandler::create(Box::new(move |view, args| {
            let (Some(v), Some(a)) = (view, args) else { return Ok(()) };
            a.SetHandled(ON)?; // never a window we know nothing about
            let Some(sh) = w.upgrade().filter(|s| !s.closed.get()) else { return Ok(()) };
            let url = take(|p| a.Uri(p));
            let url = if url.is_empty() { "about:blank".into() } else { url };
            let (mut sized, mut wide, mut high) = (OFF, 0, 0);
            if let Ok(f) = a.WindowFeatures() {
                f.HasSize(&mut sized)?;
                f.Width(&mut wide)?;
                f.Height(&mut high)?;
            }
            match new_window(&url, sized.as_bool()) {
                NewWindow::Block => sh.say(rules::WINDOW_NOT_ENCRYPTED),
                NewWindow::ThisTab => {
                    sh.log(format!("opening {} in this tab", host_of(&url)));
                    v.Navigate(&HSTRING::from(url))?;
                }
                NewWindow::Popup => {
                    let side = |n: u32, max| if n == 0 { 600 } else { n.clamp(300, max) as i32 };
                    if let Err(e) = open_popup(&sh, &a, (side(wide, 1000), side(high, 800))) {
                        sh.log(format!("the sign-in window did not open: {e:#}"));
                    }
                }
            }
            Ok(())
        })),
        &mut token,
    )?;
    if !main {
        let w = Rc::downgrade(sh);
        v.add_WindowCloseRequested(
            &WindowCloseRequestedEventHandler::create(Box::new(move |view, _| {
                if let (Some(sh), Some(v)) = (w.upgrade(), view) {
                    sh.close_popups(|p| p.shows(&v));
                }
                Ok(())
            })),
            &mut token,
        )?;
        return Ok(());
    }
    // The page's own full screen button.
    let w = Rc::downgrade(sh);
    v.add_ContainsFullScreenElementChanged(
        &ContainsFullScreenElementChangedEventHandler::create(Box::new(move |view, _| {
            if let (Some(sh), Some(v)) = (w.upgrade(), view) {
                let mut on = OFF;
                v.ContainsFullScreenElement(&mut on)?;
                winkeys::press(sh.parent.get(), winkeys::AppKey::Full(on.as_bool()));
            }
            Ok(())
        })),
        &mut token,
    )?;
    Ok(())
}

/// The app's own keys: a page gets every other one.
///
/// # Safety
/// A live view, on the window's thread.
pub(super) unsafe fn app_keys(c: &ICoreWebView2Controller, window: isize) -> Result<()> {
    let mut token = EventRegistrationToken::default();
    c.add_AcceleratorKeyPressed(
        &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(a) = args else { return Ok(()) };
            let (mut kind, mut key, mut how) = (COREWEBVIEW2_KEY_EVENT_KIND::default(), 0, COREWEBVIEW2_PHYSICAL_KEY_STATUS::default());
            a.KeyEventKind(&mut kind)?;
            a.VirtualKey(&mut key)?;
            a.PhysicalKeyStatus(&mut how)?;
            let down = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
            if down && winkeys::offer(window, key as u16, how.WasKeyDown.as_bool()) {
                a.SetHandled(ON)?;
            }
            Ok(())
        })),
        &mut token,
    )?;
    Ok(())
}

// ---------------------------------------------------------------- sign-in windows

thread_local! {
    /// Whose sign-in window is it?
    static OWNERS: RefCell<Vec<(isize, Weak<Shared>)>> = const { RefCell::new(Vec::new()) };
}

/// Makes the window, and lets the page fill it once its view is there.
unsafe fn open_popup(sh: &Rc<Shared>, args: &ICoreWebView2NewWindowRequestedEventArgs, size: (i32, i32)) -> Result<()> {
    let env = sh.env.borrow().clone().ok_or_else(|| anyhow!("no environment"))?;
    let window = make_window(sh.parent.get(), size)?;
    OWNERS.with_borrow_mut(|o| o.push((window, Rc::downgrade(sh))));
    let (wait, args, w) = (args.GetDeferral()?, args.clone(), Rc::downgrade(sh));
    let done = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, controller| {
        let made = hr.map_err(|e| anyhow!("{e}")).and_then(|()| {
            let sh = w.upgrade().filter(|s| !s.closed.get()).ok_or_else(|| anyhow!("the tab is closed"))?;
            let c = controller.ok_or_else(|| anyhow!("no controller"))?;
            let v = set_rules(&sh, &c, false)?;
            args.SetNewWindow(&v)?;
            sh.log("opened a sign-in window");
            sh.popups.borrow_mut().push(Popup { window, controller: c });
            if sh.visible.get() {
                sh.show_popups(true);
                winkeys::to_front(window);
            }
            Ok(())
        });
        if let Err(e) = made {
            if let Some(sh) = w.upgrade() {
                sh.log(format!("the sign-in window did not open: {e:#}"));
            }
            drop_window(window);
        }
        wait.Complete()
    }));
    let made = super::make_controller(&env, HWND(window as _), sh.private, &done);
    if made.is_err() {
        drop_window(window);
    }
    made
}

impl Popup {
    #[cfg(test)]
    pub(super) fn of(&self) -> (HWND, ICoreWebView2) {
        // SAFETY: a plain question to a live object.
        (HWND(self.window as _), unsafe { self.controller.CoreWebView2() }.unwrap())
    }

    fn shows(&self, v: &ICoreWebView2) -> bool {
        // SAFETY: a plain question to a live object.
        unsafe { self.controller.CoreWebView2() }.is_ok_and(|m| m == *v)
    }
}

impl Shared {
    fn popup_at(&self, v: &ICoreWebView2, url: &str) {
        if let Some(p) = self.popups.borrow().iter().find(|p| p.shows(v)) {
            winkeys::set_title(p.window, &format!("🔒 {}", host_of(url)));
        }
    }

    /// Sign-in windows go with their tab: on top of it, or out of sight.
    pub(super) fn show_popups(&self, on: bool) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOWNA};
        let all: Vec<_> = self.popups.borrow().iter().map(|p| (p.window, p.controller.clone())).collect();
        for (w, c) in all {
            // SAFETY: our own window and view; a stale handle is refused.
            unsafe {
                fit(w, &c);
                let _ = c.SetIsVisible(BOOL::from(on));
                crate::wincover::set(w, false, eframe::egui::Color32::GRAY);
                ShowWindow(w, if on { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }

    pub(super) fn close_popups(&self, which: impl Fn(&Popup) -> bool) {
        let (gone, stay): (Vec<_>, Vec<_>) = self.popups.take().into_iter().partition(which);
        self.popups.replace(stay);
        for p in &gone {
            // SAFETY: closes our own view; it isn't used afterwards.
            let _ = unsafe { p.controller.Close() };
            drop_window(p.window);
        }
        if !gone.is_empty() {
            self.wants_keyboard.set(true); // back to the page that opened it
            self.ctx.request_repaint();
        }
    }
}

/// The view fills its window.
fn fit(window: isize, c: &ICoreWebView2Controller) {
    // SAFETY: plain calls on our own window and view.
    unsafe {
        let mut r = RECT::default();
        if windows::Win32::UI::WindowsAndMessaging::GetClientRect(HWND(window as _), &mut r).is_ok() {
            let _ = c.SetBounds(r);
        }
    }
}

fn drop_window(window: isize) {
    OWNERS.with_borrow_mut(|o| o.retain(|(w, _)| *w != window));
    // SAFETY: our own window; fails harmlessly if already gone.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(window) };
}

/// A hidden window in the middle of the app's, `size` in the page's pixels.
fn make_window(parent: isize, (w, h): (i32, i32)) -> Result<isize> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, GetWindowRect, LoadCursorW, RegisterClassW, IDC_ARROW, WNDCLASSW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW};
    const CLASS: &[u16] = &[b'r' as u16, b'r' as u16, b'-' as u16, b's' as u16, b'i' as u16, b'g' as u16, b'n' as u16, 0];
    // SAFETY: registers our class (a second time fails harmlessly) and makes a
    // window of it; every pointer outlives its call.
    unsafe {
        let me = GetModuleHandleW(std::ptr::null());
        let mut class: WNDCLASSW = std::mem::zeroed();
        class.lpfnWndProc = Some(on_message);
        class.hInstance = me;
        class.lpszClassName = CLASS.as_ptr();
        class.hCursor = LoadCursorW(0, IDC_ARROW);
        class.hbrBackground = 6; // COLOR_WINDOW + 1
        RegisterClassW(&class);
        let dpi = GetDpiForWindow(parent).max(96);
        let px = |v: i32| v * dpi as i32 / 96;
        let mut r = RECT { left: 0, top: 0, right: px(w), bottom: px(h) };
        AdjustWindowRectExForDpi(&mut r, WS_OVERLAPPEDWINDOW, 0, 0, dpi);
        let mut on: RECT = std::mem::zeroed();
        GetWindowRect(parent, &mut on);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = ((on.left + on.right - w) / 2, ((on.top + on.bottom - h) / 2).max(on.top));
        let title: Vec<u16> = "Windows 365\0".encode_utf16().collect();
        let window = CreateWindowExW(0, CLASS.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, x, y, w, h, parent, 0, me, std::ptr::null());
        if window == 0 {
            return Err(anyhow!("no window: {}", std::io::Error::last_os_error()));
        }
        Ok(window)
    }
}

// SAFETY: only Windows calls this, for windows of the class above.
unsafe extern "system" fn on_message(w: isize, msg: u32, wp: usize, lp: isize) -> isize {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{DefWindowProcW, SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER, WM_CLOSE, WM_DPICHANGED, WM_SETFOCUS, WM_SIZE};
    let owner = OWNERS.with_borrow(|o| o.iter().find(|(x, _)| *x == w).and_then(|(_, s)| s.upgrade()));
    let view = owner.as_ref().and_then(|s| s.popups.borrow().iter().find(|p| p.window == w).map(|p| p.controller.clone()));
    match (msg, owner, view) {
        (WM_CLOSE, Some(sh), _) => {
            sh.close_popups(|p| p.window == w);
            return 0;
        }
        (WM_SIZE, _, Some(c)) => fit(w, &c),
        (WM_SETFOCUS, _, Some(c)) => {
            let _ = c.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            return 0;
        }
        (WM_DPICHANGED, ..) => {
            let r = &*(lp as *const RECT);
            SetWindowPos(w, 0, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            return 0;
        }
        _ => {}
    }
    DefWindowProcW(w, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_right_click_menu_loses() {
        for (name, gone) in [("saveAs", true), ("saveImageAs", true), ("saveLinkAs", true), ("copy", false), ("paste", false), ("", false)] {
            assert_eq!(saves(name), gone, "{name}");
        }
    }
}
