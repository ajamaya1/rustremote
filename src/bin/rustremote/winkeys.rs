//! The app's own keys. A remote desktop, a terminal or a Cloud PC takes the
//! whole keyboard, so these few are picked out first, whichever of the app's
//! windows has it:
//!
//! F11 fills the screen with the session, or goes back; Ctrl+Alt+Home goes to
//! the Home screen; Ctrl+Shift+L opens Fill login.
//!
//! egui reads the keyboard on the app's own thread, Remote Desktop on one it
//! makes for each connection: message hooks see their keys first. Edge has processes of its own and asks before it
//! uses such a key (cloudpc/guard.rs).

use std::cell::Cell;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_F11, VK_HOME, VK_L, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EnumChildWindows, GetAncestor, GetWindowThreadProcessId, IsWindow, SetForegroundWindow, SetWindowTextW, SetWindowsHookExW, UnhookWindowsHookEx, GA_ROOT,
    HC_ACTION, HHOOK, MSG, PM_REMOVE, WH_GETMESSAGE, WM_KEYDOWN, WM_KEYUP, WM_NULL, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum AppKey {
    /// Fill the screen, or go back.
    FullScreen,
    /// To the Home screen.
    Home,
    /// Fill login.
    Fill,
    /// Not a key: the page in this window filled itself with something, or stopped.
    Full(bool),
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Held {
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
}

/// Is this one of the app's own?
fn which(key: u16, h: Held) -> Option<AppKey> {
    match (key, h.ctrl, h.alt, h.shift, h.win) {
        (VK_F11, false, false, false, false) => Some(AppKey::FullScreen),
        (VK_HOME, true, true, false, false) => Some(AppKey::Home),
        (VK_L, true, false, true, false) => Some(AppKey::Fill),
        _ => None,
    }
}

fn held() -> Held {
    // SAFETY: plain questions.
    let on = |k: u16| unsafe { GetKeyState(k as i32) } < 0;
    Held { ctrl: on(VK_CONTROL), alt: on(VK_MENU), shift: on(VK_SHIFT), win: on(VK_LWIN) || on(VK_RWIN) }
}

struct State {
    /// The app's windows with sessions: their keys are looked at.
    windows: Vec<HWND>,
    pressed: Vec<(HWND, AppKey, Instant)>,
    /// A window of each thread that reads keys, that thread, and its hook.
    hooks: Vec<(HWND, u32, HHOOK)>,
}

static STATE: Mutex<State> = Mutex::new(State { windows: Vec::new(), pressed: Vec::new(), hooks: Vec::new() });
static CTX: OnceLock<egui::Context> = OnceLock::new();
thread_local! {
    /// Its release doesn't go to the session either.
    static DOWN: Cell<Option<u16>> = const { Cell::new(None) };
}

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts looking at the keys of this window.
pub fn watch(window: HWND, ctx: &egui::Context) {
    if window == 0 {
        return;
    }
    let _ = CTX.set(ctx.clone());
    let mut s = state();
    if !s.windows.contains(&window) {
        s.windows.push(window);
    }
    s.hook(window);
}

/// Also looks at the keys of everything inside this window. Remote Desktop's
/// part that reads them comes with the connection: call it again now and then.
pub fn watch_inside(window: HWND) {
    // SAFETY: only called below, with a list that outlives the call.
    unsafe extern "system" fn add(w: HWND, all: LPARAM) -> i32 {
        (*(all as *mut Vec<HWND>)).push(w);
        1
    }
    let mut all = Vec::<HWND>::new();
    // SAFETY: see `add`.
    unsafe { EnumChildWindows(window, Some(add), std::ptr::addr_of_mut!(all) as LPARAM) };
    let mut s = state();
    for w in all {
        s.hook(w);
    }
}

impl State {
    /// Hooks the thread of this window, once. Only threads of this program.
    fn hook(&mut self, window: HWND) {
        // SAFETY: questions about a window, and hooks of our own for one thread
        // each. A window that is gone may have taken its thread with it.
        unsafe {
            self.hooks.retain(|(w, _, h)| IsWindow(*w) != 0 || (UnhookWindowsHookEx(*h), false).1);
            let mut program = 0;
            let thread = GetWindowThreadProcessId(window, &mut program);
            if thread != 0 && program == GetCurrentProcessId() && !self.hooks.iter().any(|(_, t, _)| *t == thread) {
                let h = SetWindowsHookExW(WH_GETMESSAGE, Some(on_key), 0, thread);
                if h != 0 {
                    self.hooks.push((window, thread, h));
                }
            }
        }
    }
}

/// The window is gone.
pub fn forget(window: HWND) {
    let mut s = state();
    s.windows.retain(|w| *w != window);
    s.pressed.retain(|(w, ..)| *w != window);
}

pub fn press(window: HWND, key: AppKey) {
    state().pressed.push((window, key, Instant::now()));
    if let Some(c) = CTX.get() {
        c.request_repaint_of(egui::ViewportId::ROOT);
    }
}

/// A key went down in this window. True if it is the app's: then the session
/// must not get it.
pub fn offer(window: HWND, key: u16, repeated: bool) -> bool {
    let Some(k) = which(key, held()) else { return false };
    if !repeated {
        press(window, k);
    }
    true
}

/// What was pressed in this window since the last call.
pub fn take(window: HWND) -> Vec<AppKey> {
    let mut s = state();
    let mine = s.pressed.iter().filter(|(w, _, at)| *w == window && at.elapsed() < Duration::from_secs(2)).map(|(_, k, _)| *k).collect();
    s.pressed.retain(|(w, ..)| *w != window);
    mine
}

// SAFETY: only Windows calls this, with a message that is about to be handed out.
unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wp as u32 == PM_REMOVE {
        let m = &mut *(lp as *mut MSG);
        let key = m.wParam as u16;
        match m.message {
            WM_KEYDOWN | WM_SYSKEYDOWN if [VK_F11, VK_HOME, VK_L].contains(&key) => {
                let window = GetAncestor(m.hwnd, GA_ROOT);
                let ours = state().windows.contains(&window);
                if ours && offer(window, key, m.lParam >> 30 & 1 != 0) {
                    DOWN.set(Some(key));
                    m.message = WM_NULL;
                }
            }
            WM_KEYUP | WM_SYSKEYUP if DOWN.get() == Some(key) => {
                DOWN.set(None);
                m.message = WM_NULL;
            }
            _ => {}
        }
    }
    CallNextHookEx(0, code, wp, lp)
}

pub fn set_title(window: HWND, title: &str) {
    let t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: a terminated text that outlives the call.
    unsafe { SetWindowTextW(window, t.as_ptr()) };
}

pub fn to_front(window: HWND) {
    // SAFETY: a plain request; a stale handle is refused.
    unsafe { SetForegroundWindow(window) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, PeekMessageW, PostMessageW};

    #[test]
    fn only_these_keys_are_ours() {
        let (none, both) = (Held::default(), Held { ctrl: true, alt: true, ..Held::default() });
        assert_eq!(which(VK_F11, none), Some(AppKey::FullScreen));
        assert_eq!(which(VK_HOME, both), Some(AppKey::Home));
        let fill = Held { ctrl: true, shift: true, ..Held::default() };
        assert_eq!((which(VK_L, fill), which(VK_L, none), which(VK_L, both)), (Some(AppKey::Fill), None, None));
        for (k, h) in [(VK_F11, both), (VK_F11, Held { shift: true, ..none }), (VK_HOME, none), (VK_HOME, Held { ctrl: true, ..none }), (VK_HOME, Held { shift: true, ..both }), (0x7b, none)] {
            assert_eq!(which(k, h), None, "{k}");
        }
    }

    /// Real messages through a real hook: the child window stands in for the
    /// Remote Desktop control.
    #[test]
    fn the_session_never_sees_them() {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: windows of our own on this thread, destroyed below.
        unsafe {
            let make = |parent| CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 9, 9, parent, 0, 0, std::ptr::null());
            let (app, other) = (make(0), make(0));
            assert!(app != 0 && other != 0);
            watch(app, &egui::Context::default());
            let see = |w: HWND, msg: u32, key: u16, lp: isize| {
                PostMessageW(w, msg, key as usize, lp);
                let mut m: MSG = std::mem::zeroed();
                while PeekMessageW(&mut m, w, 0, 0, PM_REMOVE) != 0 {
                    if m.message == msg {
                        return true;
                    }
                }
                false
            };
            assert!(!see(app, WM_KEYDOWN, VK_F11, 1), "kept");
            assert!(!see(app, WM_KEYDOWN, VK_F11, 1 | 1 << 30), "held down: not again");
            assert!(!see(app, WM_KEYUP, VK_F11, 1));
            assert!(see(app, WM_KEYUP, VK_F11, 1), "not ours");
            assert!(see(app, WM_KEYDOWN, b'A' as u16, 1) && see(app, WM_KEYDOWN, VK_HOME, 1));
            assert!(see(other, WM_KEYDOWN, VK_F11, 1), "another program's window in here");
            assert_eq!(take(app), [AppKey::FullScreen]);
            assert!(take(app).is_empty() && take(other).is_empty());
            forget(app);
            assert!(see(app, WM_KEYDOWN, VK_F11, 1));
            DestroyWindow(app);
            DestroyWindow(other);
        }
    }
}
