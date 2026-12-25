//! The tabs sit where Windows puts a title bar. Windows still moves, resizes
//! and snaps the window itself; the app only says which part of its top is
//! which.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use eframe::egui;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnableMenuItem, GetSystemMenu, GetWindowLongPtrW, IsZoomed, PostMessageW, SetWindowPos, ShowWindow, TrackPopupMenu, GWL_STYLE, HTCAPTION, HTCLIENT, HTMAXBUTTON, HTTOP, MF_BYCOMMAND, MF_ENABLED,
    MF_GRAYED, NCCALCSIZE_PARAMS, SC_MAXIMIZE, SC_MOVE, SC_RESTORE, SC_SIZE, SM_CXPADDEDBORDER, SM_CYSIZEFRAME, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, SW_RESTORE,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_ENDSESSION, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK, WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_NCRBUTTONUP, WM_QUERYENDSESSION, WM_SYSCOMMAND, WS_CAPTION,
};

const SUBCLASS_ID: usize = 0x5253;

/// Parts of the window's top, in pixels of its content.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Areas {
    /// Above this line is the title bar. 0: there is none right now.
    pub height: i32,
    /// From here to here are tabs, which take clicks.
    pub tabs: (i32, i32),
    /// Minimize starts here; then maximize, then close.
    pub buttons: i32,
    pub maximize: (i32, i32),
    /// The top edge resizes the window by this much.
    pub edge: i32,
}

static AREAS: Mutex<Areas> = Mutex::new(Areas { height: 0, tabs: (0, 0), buttons: 0, maximize: (0, 0), edge: 0 });
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
static OVER_MAXIMIZE: AtomicBool = AtomicBool::new(false);
static CTX: OnceLock<egui::Context> = OnceLock::new();

/// What is at this point of the content.
fn part(a: &Areas, x: i32, y: i32) -> u32 {
    if y >= a.height {
        HTCLIENT
    } else if y < a.edge {
        HTTOP
    } else if (a.maximize.0..a.maximize.1).contains(&x) {
        HTMAXBUTTON
    } else if x >= a.buttons || (a.tabs.0..a.tabs.1).contains(&x) {
        HTCLIENT
    } else {
        HTCAPTION
    }
}

/// Takes Windows' own title bar away. False if that isn't possible, and the
/// window keeps it.
pub fn install(window: HWND, ctx: &egui::Context) -> bool {
    let _ = CTX.set(ctx.clone());
    // SAFETY: called on the window's own (UI) thread with its handle.
    unsafe { window != 0 && SetWindowSubclass(window, Some(on_message), SUBCLASS_ID, 0) != 0 && SetWindowPos(window, 0, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) != 0 }
}

/// Called with every picture. `edge` is filled in here.
pub fn set(window: HWND, mut a: Areas) {
    // SAFETY: plain questions about a live window.
    a.edge = if unsafe { IsZoomed(window) } != 0 { 0 } else { frame(window) };
    *AREAS.lock().unwrap_or_else(|e| e.into_inner()) = a;
}

/// The mouse is over the maximize button, which Windows watches itself (it
/// offers layouts there).
pub fn over_maximize() -> bool {
    OVER_MAXIMIZE.load(Ordering::Relaxed)
}

/// Windows is shutting down or signing out, or an installer needs the app closed.
pub fn shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Relaxed)
}

fn hover(on: bool) {
    if OVER_MAXIMIZE.swap(on, Ordering::Relaxed) != on {
        if let Some(c) = CTX.get() {
            c.request_repaint();
        }
    }
}

/// How thick the invisible frame around a window is.
fn frame(w: HWND) -> i32 {
    // SAFETY: plain questions about a live window.
    unsafe {
        let dpi = GetDpiForWindow(w).max(96);
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// The menu of the title bar: move, size, close.
unsafe fn system_menu(w: HWND, x: i32, y: i32) {
    let menu = GetSystemMenu(w, 0);
    if menu == 0 {
        return;
    }
    let zoomed = IsZoomed(w) != 0;
    for (item, on) in [(SC_RESTORE, zoomed), (SC_MOVE, !zoomed), (SC_SIZE, !zoomed), (SC_MAXIMIZE, !zoomed)] {
        EnableMenuItem(menu, item, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED });
    }
    let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, w, std::ptr::null());
    if picked != 0 {
        PostMessageW(w, WM_SYSCOMMAND, picked as WPARAM, 0);
    }
}

// SAFETY: only Windows calls this, for the window it was installed on.
unsafe extern "system" fn on_message(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let (x, y) = ((lp & 0xffff) as i16 as i32, (lp >> 16 & 0xffff) as i16 as i32);
    match msg {
        // Full screen has no title bar to take away.
        WM_NCCALCSIZE if wp != 0 && GetWindowLongPtrW(w, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION => {
            let p = lp as *mut NCCALCSIZE_PARAMS;
            let top = (*p).rgrc[0].top;
            let r = DefSubclassProc(w, msg, wp, lp);
            // A maximized window reaches past the screen by its frame.
            let now: &mut RECT = &mut (*p).rgrc[0];
            now.top = top + if IsZoomed(w) != 0 { frame(w) } else { 0 };
            return r;
        }
        WM_NCHITTEST => {
            let r = DefSubclassProc(w, msg, wp, lp);
            if r as u32 != HTCLIENT {
                return r; // the other edges
            }
            let mut p = POINT { x, y };
            ScreenToClient(w, &mut p);
            let a = *AREAS.lock().unwrap_or_else(|e| e.into_inner());
            return part(&a, p.x, p.y) as LRESULT;
        }
        WM_NCMOUSEMOVE => {
            let on = wp as u32 == HTMAXBUTTON;
            hover(on);
            if on {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE | TME_NONCLIENT, hwndTrack: w, dwHoverTime: 0 };
                TrackMouseEvent(&mut t);
            }
        }
        WM_NCMOUSELEAVE => hover(false),
        // Windows would draw an old button of its own.
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wp as u32 == HTMAXBUTTON => return 0,
        WM_NCLBUTTONUP if wp as u32 == HTMAXBUTTON => {
            hover(false);
            ShowWindow(w, if IsZoomed(w) != 0 { SW_RESTORE } else { SW_MAXIMIZE });
            return 0;
        }
        WM_NCRBUTTONUP if wp as u32 == HTCAPTION => {
            system_menu(w, x, y);
            return 0;
        }
        WM_QUERYENDSESSION => SHUTTING_DOWN.store(true, Ordering::Relaxed),
        WM_ENDSESSION => {
            // 0: another program stopped it.
            SHUTTING_DOWN.store(wp != 0, Ordering::Relaxed);
            if wp != 0 {
                crate::place::remember(); // Windows ends the app right after this
            }
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(w, Some(on_message), SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(w, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_of_the_top() {
        let a = Areas { height: 40, tabs: (40, 300), buttons: 862, maximize: (908, 954), edge: 8 };
        for (x, y, what) in [(10, 20, HTCAPTION), (100, 20, HTCLIENT), (100, 3, HTTOP), (500, 20, HTCAPTION), (870, 20, HTCLIENT), (920, 20, HTMAXBUTTON), (960, 20, HTCLIENT), (500, 40, HTCLIENT)] {
            assert_eq!(part(&a, x, y), what, "{x},{y}");
        }
        // Nothing of it in full screen, or while a menu is open.
        assert_eq!(part(&Areas::default(), 500, 0), HTCLIENT);
    }
}
