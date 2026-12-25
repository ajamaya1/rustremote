//! RDP inside a tab: hosts Microsoft's Remote Desktop ActiveX control (MsTscAx)
//! in a native child window of the main window (via ATL's "AtlAxWin" host).
//!
//! No .rdp file, no mstsc.exe, no "unknown publisher" prompt. The password is
//! given to the control in memory (IMsTscNonScriptable::put_ClearTextPassword).
//! The control is driven by IDispatch late binding, so it works with whichever
//! MsTscAx version is installed (newest tried first).

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use eframe::egui;
use zeroize::Zeroize;
use windows::core::{implement, w, IUnknown, Interface, BSTR, VARIANT, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::System::Com::{
    IConnectionPoint, IConnectionPointContainer, IDispatch, IDispatch_Impl, IDispatch_Vtbl, ITypeInfo, DISPATCH_FLAGS, DISPATCH_METHOD,
    DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Ole::{OleInitialize, DISPID_PROPERTYPUT};
use windows::Win32::System::Variant::{VT_BYREF, VT_I4};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetWindowLongPtrW, MoveWindow, SetWindowLongPtrW,
    ShowWindow, GWL_STYLE, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
};

use crate::launch::{split_user, ResolvedCreds};
use crate::store::{RdpNetwork, Session};
use crate::theme;
use crate::tabs::{TabHost, TabSession, TabStatus, LINK_CHANGED, NOT_CONNECTED};
use rustremote::fill::{Fill, Target, Way};

/// MsTscAx ProgIDs, newest first (ATL resolves the ProgID to the installed control).
const CLSIDS: &[&str] = &[
    "MsTscAx.MsTscAx.13", "MsTscAx.MsTscAx.12", "MsTscAx.MsTscAx.11", "MsTscAx.MsTscAx.10", "MsTscAx.MsTscAx.9",
    "MsTscAx.MsTscAx.8", "MsTscAx.MsTscAx.7", "MsTscAx.MsTscAx.6", "MsTscAx.MsTscAx.5", "MsTscAx.MsTscAx.4",
    "MsTscAx.MsTscAx.3", "MsTscAx.MsTscAx.2", "MsTscAx.MsTscAx",
];

/// IMsTscAxEvents (the control's source interface).
const IID_EVENTS: GUID = GUID::from_u128(0x336D5562_EFA8_482E_8CB3_C5C0FC7A7DB6);
/// IMsTscNonScriptable.
const IID_NONSCRIPT: GUID = GUID::from_u128(0xC1E6743A_41C1_4A74_832A_0DD06C1C7A0E);
/// IMsRdpClientNonScriptable, which has SendKeys.
const IID_NONSCRIPT_KEYS: GUID = GUID::from_u128(0x2F079C4C_87B2_4AFD_97AB_20CDB43038AE);
/// IMsRdpExtendedSettings.
const IID_EXTSETTINGS: GUID = GUID::from_u128(0x302D8188_0052_4807_806A_362B628F9AC5);

const LOCALE: u32 = 0x0400; // LOCALE_USER_DEFAULT

/// A key: extended or not, and its scan code.
type ScanKey = (bool, u8);
const SHIFT: ScanKey = (false, 0x2a);
const CTRL: ScanKey = (false, 0x1d);
const ALT: ScanKey = (false, 0x38);
const WIN: ScanKey = (true, 0x5b);

/// The "Send keys" menu: the same names and order as on the Mac (rdp_iron.rs).
const SEND_KEYS: [(&str, &[ScanKey]); 9] = [
    ("Ctrl+Alt+Del", &[CTRL, ALT, (true, 0x53)]),
    ("Windows key", &[WIN]),
    ("Switch window (Alt+Tab)", &[ALT, (false, 0x0f)]),
    ("Close window (Alt+F4)", &[ALT, (false, 0x3e)]),
    ("Show desktop (Win+D)", &[WIN, (false, 0x20)]),
    ("Lock (Win+L)", &[WIN, (false, 0x26)]),
    ("Task Manager (Ctrl+Shift+Esc)", &[CTRL, SHIFT, (false, 0x01)]),
    ("Screenshot (Win+Shift+S)", &[WIN, SHIFT, (false, 0x1f)]),
    ("F11", &[(false, 0x57)]),
];

/// How long picked keys may wait for the session to get the keyboard.
const KEYS_WAIT: Duration = Duration::from_secs(1);
/// How long after connecting the server gets to accept a new size. The control
/// refuses until the server has opened that channel, which takes several round
/// trips.
const RESIZE_WAIT: Duration = Duration::from_secs(20);

type Shared = Arc<Mutex<State>>;

struct State {
    status: TabStatus,
    log: Vec<String>,
    ctx: Option<egui::Context>,
    /// Set when the server says the session is over (event OnDisconnected).
    disconnect_reason: Option<i32>,
    /// Counts connections, so a login picked for one isn't typed into the next.
    link: u64,
}

impl State {
    fn log(&mut self, line: impl Into<String>) {
        let l = line.into();
        self.log.push(l);
        if self.log.len() > 500 {
            self.log.drain(..100);
        }
        if let Some(c) = &self.ctx {
            c.request_repaint();
        }
    }
}

// ---------------------------------------------------------------- IDispatch helper

#[derive(Clone)]
struct Disp(IDispatch);

impl Disp {
    fn id(&self, name: &str) -> Result<i32> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let names = [PCWSTR(wide.as_ptr())];
        let mut id = 0i32;
        // SAFETY: one terminated name and room for one id; all outlive the call.
        unsafe { self.0.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, LOCALE, &mut id) }
            .map_err(|e| anyhow!("{name}: {e}"))?;
        Ok(id)
    }

    fn invoke(&self, name: &str, flags: DISPATCH_FLAGS, args: &[VARIANT]) -> Result<VARIANT> {
        let id = self.id(name)?;
        // rgvarg is in reverse order.
        let mut rev: Vec<VARIANT> = args.iter().rev().cloned().collect();
        let mut named = DISPID_PROPERTYPUT;
        let params = DISPPARAMS {
            rgvarg: if rev.is_empty() { std::ptr::null_mut() } else { rev.as_mut_ptr() },
            rgdispidNamedArgs: if flags == DISPATCH_PROPERTYPUT { &mut named } else { std::ptr::null_mut() },
            cArgs: rev.len() as u32,
            cNamedArgs: (flags == DISPATCH_PROPERTYPUT) as u32,
        };
        let mut result = VARIANT::default();
        let mut exc = EXCEPINFO::default();
        let mut argerr = 0u32;
        // SAFETY: `params` points at `rev` and `named`, which outlive the call.
        let r = unsafe { self.0.Invoke(id, &GUID::zeroed(), LOCALE, flags, &params, Some(&mut result), Some(&mut exc), Some(&mut argerr)) };
        // SAFETY: the strings of an exception are the caller's to free, once.
        unsafe {
            ManuallyDrop::drop(&mut exc.bstrSource);
            ManuallyDrop::drop(&mut exc.bstrDescription);
            ManuallyDrop::drop(&mut exc.bstrHelpFile);
        }
        r.map_err(|e| anyhow!("{name}: {e}"))?;
        Ok(result)
    }

    fn get(&self, name: &str) -> Result<VARIANT> {
        self.invoke(name, DISPATCH_PROPERTYGET, &[])
    }
    fn put(&self, name: &str, v: impl Into<VARIANT>) -> Result<()> {
        self.invoke(name, DISPATCH_PROPERTYPUT, &[v.into()]).map(|_| ())
    }
    fn call(&self, name: &str, args: &[VARIANT]) -> Result<VARIANT> {
        self.invoke(name, DISPATCH_METHOD, args)
    }
    fn get_i32(&self, name: &str) -> Result<i32> {
        i32::try_from(&self.get(name)?).map_err(|e| anyhow!("{name}: {e}"))
    }
    fn get_disp(&self, name: &str) -> Result<Disp> {
        let v = self.get(name)?;
        let raw = v.as_raw();
        // SAFETY: the pointer member is only used once `vt` says it is one.
        let (vt, p) = unsafe { (raw.Anonymous.Anonymous.vt, raw.Anonymous.Anonymous.Anonymous.pdispVal) };
        if vt != 9 || p.is_null() {
            bail!("{name}: not an object");
        }
        // SAFETY: borrowed from `v`; the clone takes its own reference.
        let d = unsafe { IDispatch::from_raw_borrowed(&p) }.ok_or_else(|| anyhow!("{name}: null"))?.clone();
        Ok(Disp(d))
    }
}

// ---------------------------------------------------------------- event sink

#[windows::core::interface("336D5562-EFA8-482E-8CB3-C5C0FC7A7DB6")]
unsafe trait IMsTscAxEvents: IDispatch {}

#[implement(IMsTscAxEvents)]
struct Sink {
    shared: Shared,
}

impl IMsTscAxEvents_Impl for Sink_Impl {}

#[allow(non_snake_case)]
impl IDispatch_Impl for Sink_Impl {
    fn GetTypeInfoCount(&self) -> windows::core::Result<u32> {
        Ok(0)
    }
    fn GetTypeInfo(&self, _: u32, _: u32) -> windows::core::Result<ITypeInfo> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }
    fn GetIDsOfNames(&self, _: *const GUID, _: *const PCWSTR, _: u32, _: u32, _: *mut i32) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }
    fn Invoke(
        &self,
        dispid: i32,
        _: *const GUID,
        _: u32,
        _: DISPATCH_FLAGS,
        pdispparams: *const DISPPARAMS,
        _: *mut VARIANT,
        _: *mut EXCEPINFO,
        _: *mut u32,
    ) -> windows::core::Result<()> {
        if pdispparams.is_null() {
            return Err(windows::Win32::Foundation::E_POINTER.into());
        }
        // Arguments arrive in reverse order: rgvarg[0] is the last parameter.
        // SAFETY: the control passes `cArgs` valid VARIANTs for this call.
        let args: Vec<i32> = unsafe {
            let p = &*pdispparams;
            (0..p.cArgs as usize)
                .map(|i| {
                    let v = &*p.rgvarg.add(i);
                    let inner = &v.as_raw().Anonymous.Anonymous;
                    // By reference, only 32-bit values are read: some events
                    // pass a 16-bit VARIANT_BOOL that way.
                    if inner.vt & VT_BYREF.0 != 0 && inner.vt != (VT_BYREF.0 | VT_I4.0) {
                        0
                    } else if inner.vt & VT_BYREF.0 != 0 {
                        inner.Anonymous.plVal.as_ref().copied().unwrap_or(0)
                    } else {
                        i32::try_from(v).unwrap_or(0)
                    }
                })
                .collect()
        };
        let arg = |n: usize| args.len().checked_sub(1 + n).map(|i| args[i]).unwrap_or(0); // n-th declared parameter
        let mut st = self.shared.lock().unwrap();
        if matches!(dispid, 1 | 4 | 17 | 34) {
            st.link += 1;
        }
        match dispid {
            1 => st.log("event: connecting"),
            2 => {
                st.log("event: connected");
                st.disconnect_reason = None;
                if !matches!(st.status, TabStatus::Closed(_)) {
                    st.status = TabStatus::Connected;
                }
            }
            3 => {
                st.log("event: login complete");
                if matches!(st.status, TabStatus::Reconnecting(_)) {
                    st.status = TabStatus::Connected;
                }
            }
            4 => {
                let reason = arg(0);
                st.log(format!("event: disconnected, reason {reason:#x}"));
                st.disconnect_reason = Some(reason);
            }
            10 => st.log(format!("event: fatal error {:#x}", arg(0))),
            11 => st.log(format!("event: warning {:#x}", arg(0))),
            17 => {
                // OnAutoReconnecting(disconnectReason, attemptCount, *continue)
                let (reason, n) = (arg(0), arg(1));
                st.log(format!("event: auto-reconnecting, attempt {n} (reason {reason:#x})"));
                if !matches!(st.status, TabStatus::Closed(_)) {
                    st.status = TabStatus::Reconnecting(format!("attempt {n}"));
                }
                // SAFETY: the out value is written only when it is a 32-bit
                // reference, which stays valid until this call returns.
                unsafe {
                    let p = &*pdispparams;
                    if p.cArgs >= 1 {
                        let v = &*p.rgvarg; // last parameter = the out value
                        if v.as_raw().Anonymous.Anonymous.vt == (VT_BYREF.0 | VT_I4.0) {
                            if let Some(out) = v.as_raw().Anonymous.Anonymous.Anonymous.plVal.as_mut() {
                                *out = 0; // autoReconnectContinueAutomatic
                            }
                        }
                    }
                }
            }
            34 => {
                // OnAutoReconnecting2(disconnectReason, networkAvailable, attemptCount, maxAttemptCount)
                let (n, max) = (arg(2), arg(3));
                st.log(format!("event: auto-reconnecting {n}/{max}"));
                if !matches!(st.status, TabStatus::Closed(_)) {
                    st.status = TabStatus::Reconnecting(format!("attempt {n} of {max}"));
                }
            }
            33 => {
                st.log("event: auto-reconnected");
                st.disconnect_reason = None;
                if !matches!(st.status, TabStatus::Closed(_)) {
                    st.status = TabStatus::Connected;
                }
            }
            other => st.log(format!("event {other} ({} args)", args.len())),
        }
        if let Some(c) = &st.ctx {
            c.request_repaint();
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- ATL loader

struct Atl {
    get_control: unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT,
}

fn load_atl() -> Result<Atl> {
    type Proc = unsafe extern "system" fn() -> isize;
    type Init = unsafe extern "system" fn() -> BOOL;
    type GetControl = unsafe extern "system" fn(HWND, *mut *mut c_void) -> HRESULT;
    // SAFETY: the two exports of System32's atl.dll have these documented
    // signatures; the library is never unloaded, so they stay callable.
    unsafe {
        let _ = OleInitialize(None); // no-op if winit already did (S_FALSE)
        let lib = LoadLibraryExW(w!("atl.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).map_err(|e| anyhow!("atl.dll: {e}"))?;
        let init = GetProcAddress(lib, windows::core::s!("AtlAxWinInit")).ok_or_else(|| anyhow!("AtlAxWinInit missing"))?;
        let get = GetProcAddress(lib, windows::core::s!("AtlAxGetControl")).ok_or_else(|| anyhow!("AtlAxGetControl missing"))?;
        let init = std::mem::transmute::<Proc, Init>(init);
        if !init().as_bool() {
            bail!("AtlAxWinInit failed");
        }
        Ok(Atl { get_control: std::mem::transmute::<Proc, GetControl>(get) })
    }
}

// ---------------------------------------------------------------- the tab

struct Live {
    hwnd: HWND,
    parent: HWND,
    control: Disp,
    /// IMsRdpExtendedSettings, if available.
    ext: Option<IUnknown>,
    cp: Option<(IConnectionPoint, u32)>,
    shown: bool,
    last_rect: (i32, i32, i32, i32),
    /// Last size and scale we asked the server for (dynamic resolution).
    req_size: (i32, i32, i32),
    pending_since: Option<Instant>,
    /// The server can't change its size, so the picture is scaled.
    scaling: bool,
    connect_sent: bool,
    /// Since when the session is up; `None` while (re)connecting.
    connected_at: Option<Instant>,
    /// The scale every connection starts with.
    first_scale: i32,
    /// Typing belongs to the session: it had the keyboard last, or was just
    /// opened. Not while the user is busy elsewhere in the app.
    wants_keyboard: bool,
    /// The keyboard layout when connecting: the PC gets the same one.
    layout: isize,
}

impl Live {
    fn has_keyboard(&self) -> bool {
        use windows_sys::Win32::UI::{Input::KeyboardAndMouse::GetFocus, WindowsAndMessaging::IsChild};
        // SAFETY: only compares window handles; a stale handle only fails.
        unsafe {
            let (f, me) = (GetFocus(), self.hwnd.0 as isize);
            f != 0 && (f == me || IsChild(me, f) != 0)
        }
    }

    /// Typing goes to the session. Only takes over from the app's own window,
    /// so never while another program, or a question of the control, is in use.
    fn take_keyboard(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus, SetFocus};
        // SAFETY: focus calls on window handles; a stale handle only fails.
        unsafe {
            let (f, app) = (GetFocus(), self.parent.0 as isize);
            // Nobody has it after the control replaced its windows (reconnecting).
            if f == app || (f == 0 && GetActiveWindow() == app) {
                SetFocus(self.hwnd.0 as isize);
            }
        }
    }

    /// The control's window keeps the keyboard if it had it, also when hidden
    /// or when the app around it is clicked, so what is typed into the search
    /// box or a password field would go to the other computer.
    fn give_back_keyboard(&self) {
        if self.has_keyboard() {
            // SAFETY: a focus call on a window handle; a stale handle only fails.
            unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(self.parent.0 as isize) };
        }
    }

    fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.give_back_keyboard();
            self.shown = false;
        }
        // It gets the keyboard when it is shown again.
        self.wants_keyboard = true;
    }

    /// Presses the keys together in this control's session, whatever window
    /// has the keyboard.
    fn send_keys(&self, keys: &[ScanKey]) -> Result<()> {
        let ns = query(&self.control.0.cast()?, &IID_NONSCRIPT_KEYS).ok_or_else(|| anyhow!("SendKeys not available"))?;
        let (up, data) = key_strokes(keys);
        // SAFETY: `ns` is an IMsRdpClientNonScriptable: 3 methods of IUnknown,
        // 10 of IMsTscNonScriptable, NotifyRedirectDeviceChange, then
        // SendKeys(LONG, VARIANT_BOOL*, LONG*). Both arrays have that length.
        unsafe {
            let this = Interface::as_raw(&ns);
            let vtbl = *(this as *const *const usize);
            let f: unsafe extern "system" fn(*mut c_void, i32, *const i16, *const i32) -> HRESULT = std::mem::transmute(*vtbl.add(14));
            f(this, up.len() as i32, up.as_ptr(), data.as_ptr()).ok().map_err(|e| anyhow!("SendKeys: {e}"))
        }
    }

    /// Asks the server for this size and scale.
    fn ask_size(&self, (w, h, scale): (i32, i32, i32)) -> Result<()> {
        let a = |v: i32| VARIANT::from(v as u32);
        self.control.call("UpdateSessionDisplaySettings", &[a(w), a(h), a(0), a(0), a(0), a(scale), a(100)]).map(|_| ())
    }

    fn set_scaling(&mut self, on: bool) {
        if self.scaling != on {
            if let Some(adv) = sub(&self.control, "AdvancedSettings", 9) {
                let _ = adv.put("SmartSizing", on);
            }
            self.scaling = on;
        }
    }

    /// Lets go of the control, then destroys its window (on the UI thread,
    /// which the control belongs to).
    fn destroy(self) {
        if let Some((cp, cookie)) = &self.cp {
            // SAFETY: the cookie came from this connection point's Advise.
            let _ = unsafe { cp.Unadvise(*cookie) };
        }
        self.give_back_keyboard();
        let Live { hwnd, control, ext, cp, .. } = self;
        drop(cp);
        drop(ext);
        drop(control);
        // SAFETY: our own child window; fails harmlessly if already gone.
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

pub struct RdpTab {
    shared: Shared,
    // connection parameters (password is cleared as soon as it is handed to the control)
    host: String,
    port: u16,
    user: String,
    domain: String,
    password: zeroize::Zeroizing<String>,
    opts: crate::store::RdpOptions,
    live: Option<Live>,
    disconnect_requested: bool,
    /// Picked in the "Send keys" menu, sent once the session is back on screen.
    picked: Option<(&'static [ScanKey], Instant)>,
    /// A login to type, the connection it is for, and since when it waits.
    login: Option<(Fill, u64, Instant)>,
    /// Shown next to the menu.
    notice: Option<&'static str>,
}

impl RdpTab {
    pub fn new(s: &Session, c: &ResolvedCreds) -> Result<Self> {
        if s.host.trim().is_empty() {
            bail!("This session has no address yet. Edit it and fill in the computer's name or address.");
        }
        let shared = Arc::new(Mutex::new(State {
            status: TabStatus::Connecting,
            log: vec![format!("RDP tab for {}:{}", s.host, s.port)],
            ctx: None,
            disconnect_reason: None,
            link: 0,
        }));
        Ok(Self {
            shared,
            host: s.host.trim().to_string(),
            port: s.port,
            user: split_user(&c.username, &c.domain).0,
            domain: split_user(&c.username, &c.domain).1,
            password: zeroize::Zeroizing::new(c.password.clone()),
            opts: s.rdp.clone(),
            live: None,
            disconnect_requested: false,
            picked: None,
            login: None,
            notice: None,
        })
    }

    fn log(&self, l: impl Into<String>) {
        self.shared.lock().unwrap().log(l);
    }

    fn close(&self, reason: Option<String>) {
        let mut st = self.shared.lock().unwrap();
        if !matches!(st.status, TabStatus::Closed(_)) {
            st.status = TabStatus::Closed(reason);
            if let Some(c) = &st.ctx {
                c.request_repaint();
            }
        }
    }

    /// For tests in a real window: the control's window, the one that reads
    /// the keyboard, and the size asked for.
    #[cfg(test)]
    pub fn window(&self) -> Option<isize> {
        self.live.as_ref().map(|l| l.hwnd.0 as isize)
    }
    #[cfg(test)]
    pub fn keyboard_window(&self) -> Option<isize> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW};
        // SAFETY: only called below, with a Vec that outlives the call.
        unsafe extern "system" fn add(w: isize, all: isize) -> i32 {
            (*(all as *mut Vec<isize>)).push(w);
            1
        }
        let (mut all, mut name) = (Vec::<isize>::new(), [0u16; 64]);
        // SAFETY: see `add`; the rest are questions.
        unsafe {
            EnumChildWindows(self.window()?, Some(add), std::ptr::addr_of_mut!(all) as isize);
            all.into_iter().find(|w| {
                let n = GetClassNameW(*w, name.as_mut_ptr(), 64);
                String::from_utf16_lossy(&name[..n as usize]) == "IHWindowClass"
            })
        }
    }
    /// As if the user had picked it from "Send keys".
    #[cfg(test)]
    pub fn pick(&mut self, label: &str) {
        self.picked = SEND_KEYS.iter().find(|(l, _)| *l == label).map(|(_, keys)| (*keys, Instant::now()));
    }
    #[cfg(test)]
    pub fn asked_size(&self) -> Option<(i32, i32, i32)> {
        self.live.as_ref().map(|l| l.req_size)
    }

    /// Creates the ATL host window + control and configures it. `rect` is the
    /// area in parent client pixels (x, y, w, h).
    fn create(&mut self, parent: HWND, rect: (i32, i32, i32, i32), ppp: f32) -> Result<Live> {
        let atl = load_atl()?;
        unsafe {
            // Child windows must not be painted over by the parent's GL surface.
            let style = GetWindowLongPtrW(parent, GWL_STYLE);
            SetWindowLongPtrW(parent, GWL_STYLE, style | WS_CLIPCHILDREN.0 as isize);
        }
        let (x, y, w, h) = rect;
        let mut last_err = String::new();
        let mut made: Option<(HWND, Disp, IUnknown, &str)> = None;
        for clsid in CLSIDS {
            let text: Vec<u16> = clsid.encode_utf16().chain(std::iter::once(0)).collect();
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("AtlAxWin"),
                    PCWSTR(text.as_ptr()),
                    WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                    x,
                    y,
                    w,
                    h,
                    parent,
                    None,
                    None,
                    None,
                )
            };
            let hwnd = match hwnd {
                Ok(h) => h,
                Err(e) => {
                    last_err = format!("CreateWindow: {e}");
                    continue;
                }
            };
            let mut raw: *mut c_void = std::ptr::null_mut();
            let hr = unsafe { (atl.get_control)(hwnd, &mut raw) };
            if hr.is_err() || raw.is_null() {
                last_err = format!("{clsid}: AtlAxGetControl {hr:?}");
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                continue;
            }
            let unk: IUnknown = unsafe { IUnknown::from_raw(raw) };
            match unk.cast::<IDispatch>() {
                Ok(d) if Disp(d.clone()).id("Server").is_err() => {
                    last_err = format!("{clsid}: not a Remote Desktop control");
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                Ok(d) => {
                    made = Some((hwnd, Disp(d), unk, clsid));
                    break;
                }
                Err(e) => {
                    last_err = format!("{clsid}: no IDispatch: {e}");
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
        }
        let (hwnd, control, unk, clsid) =
            made.ok_or_else(|| anyhow!("The Remote Desktop part of Windows could not be started on this computer ({last_err})"))?;
        self.log(format!("created control {clsid}"));
        if let Ok(v) = control.get("Version") {
            if let Ok(s) = BSTR::try_from(&v) {
                self.log(format!("control version {s}"));
            }
        }

        // Event sink.
        let mut cp = None;
        if let Ok(cpc) = unk.cast::<IConnectionPointContainer>() {
            if let Ok(en) = unsafe { cpc.EnumConnectionPoints() } {
                loop {
                    let mut one = [None];
                    if unsafe { en.Next(&mut one, std::ptr::null_mut()) }.is_err() { break; }
                    match one[0].take() {
                        Some(p) => self.log(format!("connection point iid {:?}", unsafe { p.GetConnectionInterface() }.ok())),
                        None => break,
                    }
                }
            }
            match unsafe { cpc.FindConnectionPoint(&IID_EVENTS) } {
                Ok(point) => {
                    let sink: IMsTscAxEvents = Sink { shared: self.shared.clone() }.into();
                    let sink: IUnknown = sink.into();
                    match unsafe { point.Advise(&sink) } {
                        Ok(cookie) => cp = Some((point, cookie)),
                        Err(e) => self.log(format!("event sink: {e}")),
                    }
                }
                Err(e) => self.log(format!("no event connection point: {e}")),
            }
        }

        let ext = unk.cast::<IUnknown>().ok().and_then(|u| query(&u, &IID_EXTSETTINGS));
        let live = Live {
            hwnd,
            parent,
            control,
            ext,
            cp,
            shown: true,
            last_rect: rect,
            req_size: (0, 0, 0),
            pending_since: None,
            scaling: !self.opts.dynamic_resolution,
            connect_sent: false,
            connected_at: None,
            first_scale: scale_factor(ppp),
            wants_keyboard: true,
            layout: crate::fill_keys::layout(),
        };
        if let Err(e) = self.configure(&live, &unk, (w, h), ppp) {
            live.destroy();
            return Err(e);
        }
        Ok(live)
    }

    fn configure(&mut self, live: &Live, unk: &IUnknown, size: (i32, i32), ppp: f32) -> Result<()> {
        let o = self.opts.clone();
        let c = &live.control;
        let log = |what: &str, r: Result<()>| {
            if let Err(e) = r {
                self.shared.lock().unwrap().log(format!("setting {what}: {e}"));
            }
        };
        // Property objects, newest interface first.
        let adv = sub(c, "AdvancedSettings", 9);
        let sec = sub(c, "SecuredSettings", 3);
        let tr = sub(c, "TransportSettings", 3);
        self.log(format!("settings objects: adv={} sec={} transport={}", adv.is_some(), sec.is_some(), tr.is_some()));
        let set = |objs: &[&Option<Disp>], name: &str, v: VARIANT| -> bool {
            for o in objs.iter().filter_map(|o| o.as_ref()) {
                if o.put(name, v.clone()).is_ok() {
                    return true;
                }
            }
            false
        };

        log("Server", c.put("Server", BSTR::from(self.host.as_str())));
        if !self.user.is_empty() {
            log("UserName", c.put("UserName", BSTR::from(self.user.as_str())));
        }
        if !self.domain.is_empty() {
            log("Domain", c.put("Domain", BSTR::from(self.domain.as_str())));
        }
        self.log(format!(
            "login: user \"{}\"{}",
            self.user,
            if self.domain.is_empty() { String::new() } else { format!(", domain \"{}\"", self.domain) }
        ));
        // Password straight into the control, never anywhere else. The
        // scriptable AdvancedSettings.ClearTextPassword is the documented path
        // (what mRemoteNG uses); the IMsTscNonScriptable vtable is a fallback.
        if !self.password.is_empty() {
            let pw = VARIANT::from(BSTR::from(self.password.as_str()));
            if set(&[&adv], "ClearTextPassword", pw) {
                self.log("password: set via AdvancedSettings");
            } else {
                match put_clear_text_password(unk, &self.password) {
                    Ok(()) => self.log("password: set via IMsTscNonScriptable"),
                    Err(e) => self.log(format!("password: {e}")),
                }
            }
        } else {
            self.log("password: none given");
        }
        self.password.zeroize();

        let (mut w, mut h) = size;
        if !o.dynamic_resolution && !o.fullscreen && o.width >= 200 && o.height >= 200 {
            w = o.width as i32;
            h = o.height as i32;
        }
        let (w, h) = clamp_size(w, h);
        log("DesktopWidth", c.put("DesktopWidth", w));
        log("DesktopHeight", c.put("DesktopHeight", h));
        if !set(&[&adv], "RDPPort", VARIANT::from(self.port as i32)) {
            self.log("setting RDPPort failed");
        }
        // Security: CredSSP/NLA, warn on unverified server.
        require(adv.as_ref(), "EnableCredSspSupport", VARIANT::from(true))?;
        require(adv.as_ref(), "AuthenticationLevel", VARIANT::from(o.auth_level()))?;
        set(&[&adv], "PromptForCredentials", VARIANT::from(false));
        set(&[&adv], "NegotiateSecurityLayer", VARIANT::from(true));
        // The control would take the keyboard even in a tab that isn't on
        // screen. The tab hands it over itself.
        set(&[&adv], "GrabFocusOnConnect", VARIANT::from(false));
        // Redirection.
        set(&[&adv, &sec], "RedirectClipboard", VARIANT::from(o.clipboard));
        for k in ["RedirectDrives", "RedirectPrinters", "RedirectPorts", "RedirectSmartCards", "RedirectDevices", "RedirectPOSDevices"] {
            set(&[&adv, &sec], k, VARIANT::from(false));
        }
        if !set(&[&sec, &adv], "AudioRedirectionMode", VARIANT::from(if o.sound { 0i32 } else { 2i32 })) {
            self.log("setting AudioRedirectionMode failed");
        }
        set(&[&adv], "ConnectToAdministerServer", VARIANT::from(o.admin));
        // Keys go to the remote session whenever the control has focus.
        set(&[&sec, &adv], "KeyboardHookMode", VARIANT::from(1i32));
        if o.multimon {
            self.log("multimon is not available inside a tab; ignored");
        }
        // Reconnect.
        set(&[&adv], "EnableAutoReconnect", VARIANT::from(o.auto_reconnect));
        if o.auto_reconnect {
            set(&[&adv], "MaxReconnectAttempts", VARIANT::from(20i32));
        }
        // Gateway.
        let gw = o.gateway.trim();
        if !gw.is_empty() {
            set(&[&tr], "GatewayHostname", VARIANT::from(BSTR::from(gw)));
            set(&[&tr], "GatewayUsageMethod", VARIANT::from(1i32));
            set(&[&tr], "GatewayProfileUsageMethod", VARIANT::from(1i32));
            set(&[&tr], "GatewayCredsSource", VARIANT::from(4i32)); // ask / use the same credentials
            set(&[&tr], "GatewayCredSharing", VARIANT::from(1i32));
        }
        // Network profile.
        let (conn_type, flags, depth16) = match o.network {
            RdpNetwork::Auto => (7, 0, false),
            RdpNetwork::Lan => (6, 0, false),
            RdpNetwork::Broadband => (4, 0, false),
            RdpNetwork::Cellular => (2, SLOW_FLAGS, false),
            RdpNetwork::VerySlow => (1, SLOW_FLAGS, true),
        };
        set(&[&adv], "NetworkConnectionType", VARIANT::from(conn_type));
        // Fast links: smooth fonts and desktop composition, like mstsc on a LAN.
        let flags = if flags == 0 { FAST_FLAGS } else { flags };
        set(&[&adv], "PerformanceFlags", VARIANT::from(flags as i32));
        set(&[&adv], "BandwidthDetection", VARIANT::from(o.network == RdpNetwork::Auto));
        set(&[&adv], "Compress", VARIANT::from(true));
        set(&[&adv], "BitmapPeristence", VARIANT::from(1i32));
        // 32-bit colour is what lets Windows send the desktop as a video
        // (the graphics pipeline with H.264): much smoother than bitmaps.
        log("ColorDepth", c.put("ColorDepth", if depth16 { 16i32 } else { 32i32 }));
        // Scaling: dynamic resolution resizes the remote desktop, otherwise
        // the fixed-size desktop is scaled to the tab.
        set(&[&adv], "SmartSizing", VARIANT::from(!o.dynamic_resolution));
        if let Some(ext) = &live.ext {
            // Unsigned: the control refuses a signed number.
            log("DesktopScaleFactor", ext_put(ext, "DesktopScaleFactor", VARIANT::from(scale_factor(ppp) as u32)));
            log("DeviceScaleFactor", ext_put(ext, "DeviceScaleFactor", VARIANT::from(100u32)));
        }
        self.log(format!("configured: {}x{}, network {:?}, dynamic={}", w, h, o.network, o.dynamic_resolution));
        Ok(())
    }

    fn start_connect(&mut self, live: &mut Live) {
        self.log(format!("connecting to {}:{}", self.host, self.port));
        match live.control.call("Connect", &[]) {
            Ok(_) => live.connect_sent = true,
            Err(e) => {
                self.log(format!("Connect failed: {e}"));
                self.close(Some(format!("Windows could not start the connection. Check the address and settings of this session. ({e})")));
            }
        }
    }

    fn describe_disconnect(&self, live: &Live, reason: i32) -> Option<String> {
        let ext = live.control.get_i32("ExtendedDisconnectReason").unwrap_or(0);
        if let Some(text) = explain(reason, ext, &self.host, self.port) {
            return Some(text);
        }
        if let 0..=3 = reason {
            return None; // closed by us, by the user over there, or by the PC (e.g. signed out)
        }
        let text = live
            .control
            .call("GetErrorDescription", &[VARIANT::from(reason as u32), VARIANT::from(ext as u32)])
            .ok()
            .and_then(|v| BSTR::try_from(&v).ok())
            .map(|b| b.to_string())
            .unwrap_or_default();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let text = if text.is_empty() { "The connection ended because of an error.".into() } else { text };
        Some(format!("{text} (error {reason:#x}/{ext:#x})"))
    }

    /// Follows what the control says, in case events were missed.
    fn poll(&mut self, live: &mut Live) {
        let connected = live.control.get_i32("Connected").unwrap_or(0);
        // While it reconnects by itself, `Connected` stays 1.
        if connected != 1 || matches!(self.status(), TabStatus::Reconnecting(_)) {
            live.connected_at = None;
            self.picked = None;
            self.login = None;
        } else if live.connected_at.is_none() {
            // The size this connection started with, which may not be the tab's any more.
            live.connected_at = Some(Instant::now());
            let size = |name| live.control.get_i32(name).unwrap_or(0);
            live.req_size = (size("DesktopWidth"), size("DesktopHeight"), live.first_scale);
        }
        let reason = self.shared.lock().unwrap().disconnect_reason.take();
        if let Some(r) = reason {
            if ends_session(&self.status(), connected) {
                let text = self.describe_disconnect(live, r);
                self.close(text);
            } else {
                // A drop while auto-reconnect is still working. Kept: if it
                // gives up (Connected == 0), this is why.
                self.shared.lock().unwrap().disconnect_reason.get_or_insert(r);
            }
        } else if connected == 1 {
            let mut st = self.shared.lock().unwrap();
            if st.status == TabStatus::Connecting {
                st.status = TabStatus::Connected;
            }
        }
    }

    /// Who gets what is typed: the session, until the app around it is clicked
    /// or one of its text boxes is in use.
    fn keyboard(&self, live: &mut Live, ctx: &egui::Context) {
        crate::winkeys::watch_inside(live.hwnd.0 as isize);
        let clicked = ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, .. })));
        // Until the button is up, a text box may still be about to take over.
        let pressing = ctx.input(|i| i.pointer.any_down());
        if clicked {
            live.give_back_keyboard();
            live.wants_keyboard = false;
        } else if live.has_keyboard() {
            live.wants_keyboard = true;
        } else if live.wants_keyboard && !pressing && ctx.memory(|m| m.focused().is_none()) {
            live.take_keyboard();
        }
    }

    /// The line above the session. Returns whether its menu is open.
    fn toolbar(&mut self, ui: &mut egui::Ui, status: &TabStatus) -> bool {
        let mut open = false;
        // Always there, or connecting would change the size of the session.
        theme::tool_row(ui, |ui| {
            let on = *status == TabStatus::Connected;
            ui.add_enabled_ui(on, |ui| {
                ui.menu_button("Send keys", |ui| {
                    open = true; // egui returns nothing while the menu stays open
                    for (label, keys) in SEND_KEYS {
                        if theme::menu_item(ui, label) {
                            self.picked = Some((keys, Instant::now()));
                            self.notice = None;
                        }
                    }
                });
            });
            if let Some(n) = self.notice.filter(|_| on) {
                theme::tool_gap(ui);
                ui.colored_label(theme::of(ui.ctx()).warn, n);
            }
        });
        open
    }

    /// Hands picked keys to this tab's own control, once it has the keyboard.
    fn send_picked(&mut self, live: &mut Live, ctx: &egui::Context) {
        let Some((keys, since)) = self.picked.take() else { return };
        live.wants_keyboard = true;
        live.take_keyboard();
        match live.send_keys(keys) {
            Ok(()) => {}
            Err(_) if since.elapsed() < KEYS_WAIT => {
                self.picked = Some((keys, since));
                ctx.request_repaint_after(Duration::from_millis(30));
            }
            Err(e) => {
                self.log(format!("send keys: {e:#}"));
                self.notice = Some("The keys were not sent. Click on the remote screen, then try again.");
            }
        }
    }

    /// Types a login into this tab's own control, once it has the keyboard.
    fn send_login(&mut self, live: &mut Live, ctx: &egui::Context) {
        let Some((fill, link, since)) = self.login.take() else { return };
        if self.shared.lock().unwrap().link != link {
            self.notice = Some(LINK_CHANGED);
            return;
        }
        if since.elapsed() > KEYS_WAIT {
            self.notice = Some("Nothing was typed. Click on the remote screen, then try again.");
            return;
        }
        live.wants_keyboard = true;
        live.take_keyboard();
        let ready = live.has_keyboard() && !crate::fill_keys::holding();
        if !ready {
            self.login = Some((fill, link, since));
            return ctx.request_repaint_after(Duration::from_millis(30));
        }
        if crate::fill_keys::caps_lock() {
            self.notice = Some(CAPS_LOCK);
            return;
        }
        let Ok(keys) = crate::fill_keys::strokes(&fill, live.layout) else {
            self.notice = Some("Nothing was typed: a character isn't on this keyboard layout.");
            return;
        };
        for (i, k) in keys.iter().enumerate() {
            match live.send_keys(k) {
                Ok(()) => {}
                // Not ready yet; nothing has been typed.
                Err(_) if i == 0 => {
                    self.login = Some((fill, link, since));
                    return ctx.request_repaint_after(Duration::from_millis(30));
                }
                Err(e) => {
                    self.log(format!("typing a login stopped: {e:#}"));
                    self.notice = Some("Only part of it was typed. Clear the box on the remote screen, then try again.");
                    return;
                }
            }
        }
    }

    /// Follows the tab's size and scale, once resizing settles.
    fn follow_size(&mut self, live: &mut Live, want: (i32, i32, i32), ctx: &egui::Context) {
        let (Some(since), Some(connected_at)) = (live.pending_since, live.connected_at) else { return };
        if since.elapsed() < Duration::from_millis(400) {
            return ctx.request_repaint_after(Duration::from_millis(100));
        }
        live.pending_since = None;
        if want == live.req_size {
            return;
        }
        match live.ask_size(want) {
            Ok(()) => {
                live.req_size = want;
                live.set_scaling(false);
            }
            Err(_) if connected_at.elapsed() < RESIZE_WAIT => {
                // Not ready yet, or never will be: scale until it is.
                live.set_scaling(true);
                live.pending_since = Some(Instant::now());
                ctx.request_repaint_after(Duration::from_millis(400));
            }
            Err(e) => {
                self.log(format!("the PC can't change its screen size, scaling the picture instead: {e}"));
                live.set_scaling(true);
                live.req_size = want;
            }
        }
    }
}

/// Each key down in order, then up in reverse order, for SendKeys.
fn key_strokes(keys: &[ScanKey]) -> (Vec<i16>, Vec<i32>) {
    // As in a WM_KEYDOWN message: repeat count 1, the scan code from bit 16, extended at 24.
    let data = |&(ext, code): &ScanKey| 1 | i32::from(code) << 16 | i32::from(ext) << 24;
    let down = keys.iter().map(|k| (0i16, data(k)));
    let up = keys.iter().rev().map(|k| (-1i16, data(k) | (3u32 << 30) as i32)); // VARIANT_TRUE
    down.chain(up).unzip()
}

const LOGIN_TIP: &str = "Click \"Reconnect\" to type the login again. For a local account on that PC use .\\user or PCNAME\\user; for a Microsoft account use the full email.";

/// Why a session ended, in plain words. `None`: nothing went wrong, or not a
/// reason we know. Numbers: IMsTscAxEvents::OnDisconnected and
/// ExtendedDisconnectReasonCode in Microsoft's documentation.
fn explain(reason: i32, ext: i32, host: &str, port: u16) -> Option<String> {
    let by_server = match ext {
        3 => "The PC ended the session because it was not used for a while.",
        4 => "The PC ended the session because signing in took too long.",
        5 => "Someone connected to that PC from another place, so this session ended.",
        6 => "The PC ran out of memory.",
        7 | 8 => "The PC refused the connection.",
        9 => "This account isn't allowed to use Remote Desktop on that PC. Someone who manages the PC can allow it in its Remote Desktop settings.",
        256..=267 => "The PC has a problem with its Remote Desktop licenses. Ask whoever manages it.",
        _ => "",
    };
    if !by_server.is_empty() {
        return Some(format!("{by_server} (error {reason:#x}/{ext:#x})"));
    }
    let login = |s: &str| format!("{s} {LOGIN_TIP}");
    let text = match reason {
        0x104 | 0x208 | 0x508 | 0x604 => format!("No computer called \"{host}\" was found. Check the name, and whether you need a VPN or Tailscale to reach it."),
        0x308 | 0x804 => format!("\"{host}\" is not a valid address. Edit the session to correct it."),
        0x204 => format!("{host} can't be reached on port {port}. Check that the PC is on and awake, and that Remote Desktop is turned on there."),
        0x108 | 0x704 => format!("{host} took too long to answer. Check that the PC is on and awake, and your network."),
        0x304 | 0x404 | 0x904 => format!("The connection to {host} was lost."),
        0x106 | 0x206 | 0x306 => "This computer ran out of memory.".into(),
        0x807 => login("The PC did not accept the user name or password."),
        0xa07 => login("The PC doesn't know this user name."),
        0x2107 => login("The PC wants the password typed again."),
        0xb07 => "This account is turned off on the PC.".into(),
        0xc07 => "The PC doesn't let this account sign in now. Accounts without a password can't use Remote Desktop, and some may only sign in at certain times.".into(),
        0xd07 => "This account is locked after too many wrong passwords. Wait a while, or ask whoever manages the PC.".into(),
        0xe07 => "This account has expired.".into(),
        0xf07 => "The password has expired. Change it on the PC itself, then connect again.".into(),
        0x1207 => "The password must be changed before the first sign-in. Change it on the PC itself, then connect again.".into(),
        0x1607 | 0x1707 => "A rule on this computer doesn't allow sending your login to that PC.".into(),
        0x1807 => login("The login could not be checked. The domain name may be wrong, or the domain can't be reached."),
        0x1b07 => "The PC's certificate has expired, so its identity can't be verified.".into(),
        0x808 | 0x908 => "The PC has a problem with its Remote Desktop licenses. Ask whoever manages it.".into(),
        _ => return None,
    };
    Some(format!("{text} (error {reason:#x})"))
}

/// Does a disconnect event end the tab? Not while the control is still
/// retrying by itself (`Connected` is then not 0).
fn ends_session(status: &TabStatus, connected: i32) -> bool {
    connected == 0 || !matches!(status, TabStatus::Reconnecting(_))
}

/// PerformanceFlags for fast links: font smoothing and desktop composition on.
const FAST_FLAGS: u32 = 0x80 | 0x100;

/// PerformanceFlags: no wallpaper, full-window drag, menu animations, themes,
/// cursor shadow, cursor blinking... plus font smoothing off.
const SLOW_FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x20; // font smoothing (0x80) and composition (0x100) are opt-in flags: left off

fn sub(c: &Disp, base: &str, newest: u32) -> Option<Disp> {
    for n in (2..=newest).rev() {
        if let Ok(d) = c.get_disp(&format!("{base}{n}")) {
            return Some(d);
        }
    }
    c.get_disp(base).ok()
}

/// Sets a security option and reads it back: a control that refuses it must
/// not be allowed to connect with its own default instead.
fn require(settings: Option<&Disp>, name: &str, wanted: VARIANT) -> Result<()> {
    let refused = || anyhow!("This version of Remote Desktop refused the security setting {name}, so nothing was connected");
    let settings = settings.ok_or_else(refused)?;
    let want = i32::try_from(&wanted).map_err(|_| refused())?;
    // Whether it took is decided by what reads back, not by what put returns.
    let _ = settings.put(name, wanted);
    match settings.get_i32(name) {
        Ok(got) if got == want => Ok(()),
        _ => Err(refused()),
    }
}

fn message(ui: &egui::Ui, rect: egui::Rect, text: &str, sub: Option<&str>) {
    let (p, color) = (ui.painter_at(rect), ui.visuals().text_color());
    let r = p.text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(18.0), color);
    if let Some(sub) = sub {
        let g = p.layout(sub.to_string(), egui::FontId::proportional(14.0), color, (rect.width() - 40.0).clamp(100.0, 700.0));
        p.galley(egui::Pos2::new(rect.center().x - g.size().x / 2.0, r.bottom() + 8.0), g, color);
    }
}

fn clamp_size(w: i32, h: i32) -> (i32, i32) {
    (((w.clamp(200, 8192)) & !1), h.clamp(200, 8192))
}

fn scale_factor(ppp: f32) -> i32 {
    const VALID: [i32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];
    let want = (ppp * 100.0).round() as i32;
    *VALID.iter().min_by_key(|v| (**v - want).abs()).unwrap()
}

fn query(unk: &IUnknown, iid: &GUID) -> Option<IUnknown> {
    let mut out: *mut c_void = std::ptr::null_mut();
    // SAFETY: QueryInterface on a live object; on success `out` holds one
    // reference, which the new IUnknown owns.
    let hr = unsafe { (Interface::vtable(unk).QueryInterface)(Interface::as_raw(unk), iid, &mut out) };
    if hr.is_ok() && !out.is_null() {
        Some(unsafe { IUnknown::from_raw(out) })
    } else {
        None
    }
}

/// IMsTscNonScriptable::put_ClearTextPassword (first method after IUnknown).
fn put_clear_text_password(control: &IUnknown, password: &str) -> Result<()> {
    let ns = query(control, &IID_NONSCRIPT).ok_or_else(|| anyhow!("IMsTscNonScriptable not available"))?;
    let bstr = BSTR::from(password);
    // SAFETY: `ns` is an IMsTscNonScriptable, whose vtable slot 3 (after
    // IUnknown) is put_ClearTextPassword(BSTR).
    unsafe {
        let this = Interface::as_raw(&ns);
        let vtbl = *(this as *const *const usize);
        let f: unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT = std::mem::transmute(*vtbl.add(3));
        f(this, bstr.as_ptr()).ok().map_err(|e| anyhow!("put_ClearTextPassword: {e}"))
    }
}

/// IMsRdpExtendedSettings::put_Property(BSTR, VARIANT*) (first method after IUnknown).
fn ext_put(ext: &IUnknown, name: &str, v: VARIANT) -> Result<()> {
    let b = BSTR::from(name);
    // SAFETY: `ext` came from querying IMsRdpExtendedSettings, whose vtable
    // slot 3 is put_Property(BSTR, VARIANT*).
    unsafe {
        let this = Interface::as_raw(ext);
        let vtbl = *(this as *const *const usize);
        let f: unsafe extern "system" fn(*mut c_void, *const u16, *const VARIANT) -> HRESULT = std::mem::transmute(*vtbl.add(3));
        f(this, b.as_ptr(), &v).ok().map_err(|e| anyhow!("{name}: {e}"))
    }
}

const CAPS_LOCK: &str = "Caps Lock is on, so nothing was typed. Turn it off, then try again.";

impl TabSession for RdpTab {
    fn fill_target(&mut self) -> Result<Target, String> {
        let up = self.live.as_ref().is_some_and(|l| l.connected_at.is_some() && l.control.get_i32("Connected").unwrap_or(0) == 1);
        let st = self.shared.lock().unwrap();
        if !up || st.status != TabStatus::Connected {
            return Err(NOT_CONNECTED.into());
        }
        Ok(Target { link: st.link, way: Way::Keys, asks: true })
    }

    /// Checks everything now; the keys go out when the control is back on
    /// screen and has the keyboard, within a second or not at all.
    fn type_login(&mut self, fill: Fill, link: u64) -> Result<(), String> {
        let t = self.fill_target()?;
        if t.link != link {
            return Err(LINK_CHANGED.into());
        }
        fill.check(t.way)?;
        if crate::fill_keys::caps_lock() {
            return Err(CAPS_LOCK.into());
        }
        if let Some(l) = &self.live {
            crate::fill_keys::strokes(&fill, l.layout)?;
        }
        self.notice = None;
        self.login = Some((fill, link, Instant::now()));
        Ok(())
    }

    fn ui(&mut self, ui: &mut egui::Ui, host: &TabHost) {
        let ctx = ui.ctx().clone();
        self.shared.lock().unwrap().ctx.get_or_insert_with(|| ctx.clone());
        let status = self.status();
        let menu_open = host.tools() && self.toolbar(ui, &status);
        let rect = host.area(ui);
        let ppp = host.pixels_per_point.max(0.1);
        if let TabStatus::Closed(why) = &status {
            if let Some(l) = &mut self.live {
                l.hide();
            }
            message(ui, rect, "Disconnected", why.as_deref());
            return;
        }
        if host.parent_hwnd == 0 {
            self.close(Some("Remote Desktop can't be shown inside this window. Restart the app, or choose separate windows in Settings.".into()));
            return;
        }
        let parent = HWND(host.parent_hwnd as *mut c_void);
        // Physical pixel rectangle in the parent's client area.
        let px = (
            (rect.min.x * ppp).round() as i32,
            (rect.min.y * ppp).round() as i32,
            ((rect.width() * ppp).round() as i32).max(1),
            ((rect.height() * ppp).round() as i32).max(1),
        );

        if self.live.is_none() {
            match self.create(parent, px, ppp) {
                Ok(mut live) => {
                    self.start_connect(&mut live);
                    self.live = Some(live);
                }
                Err(e) => {
                    self.log(format!("{e:#}"));
                    self.close(Some(format!("{e:#}")));
                    return;
                }
            }
        }
        let mut live = self.live.take().unwrap();
        self.poll(&mut live);
        if menu_open {
            // The native window would cover the menu.
            live.hide();
            message(ui, rect, "Pick the keys to send", None);
            // Bring the picture back right after a pick; else still notice events.
            ctx.request_repaint_after(if self.picked.is_some() { Duration::ZERO } else { Duration::from_secs(1) });
            self.live = Some(live);
            return;
        }

        let (w, h) = clamp_size(px.2, px.3);
        let want = (w, h, scale_factor(ppp));
        if live.last_rect != px {
            unsafe {
                let _ = MoveWindow(live.hwnd, px.0, px.1, px.2, px.3, true);
            }
            live.last_rect = px;
            live.pending_since = Some(Instant::now());
        } else if live.pending_since.is_none() && live.req_size != want {
            live.pending_since = Some(Instant::now()); // another scale, or a new connection
        }
        if !live.shown {
            unsafe {
                let _ = ShowWindow(live.hwnd, SW_SHOWNA);
            }
            live.shown = true;
        }

        if live.connected_at.is_some() {
            self.keyboard(&mut live, &ctx);
            if self.opts.dynamic_resolution {
                self.follow_size(&mut live, want, &ctx);
            }
            self.send_picked(&mut live, &ctx);
            self.send_login(&mut live, &ctx);
        }
        self.live = Some(live);
        // Cheap safety net so a missed event is still noticed.
        let connecting = matches!(self.status(), TabStatus::Connecting | TabStatus::Reconnecting(_));
        ctx.request_repaint_after(Duration::from_millis(if connecting { 250 } else { 1000 }));
    }

    fn hidden(&mut self) {
        // Keys picked for a session that is no longer on screen are dropped.
        self.picked = None;
        if self.login.take().is_some() {
            self.notice = Some("Nothing was typed: something covered the session. Try again.");
        }
        if let Some(l) = &mut self.live {
            l.hide();
        }
    }

    fn status(&self) -> TabStatus {
        self.shared.lock().unwrap().status.clone()
    }

    fn disconnect(&mut self) {
        if self.disconnect_requested {
            return;
        }
        self.disconnect_requested = true;
        if let Some(l) = &self.live {
            if l.connect_sent {
                let _ = l.control.call("Disconnect", &[]);
            }
        }
        self.log("disconnected by user");
        self.close(None);
    }

    fn log(&self) -> Vec<String> {
        self.shared.lock().unwrap().log.clone()
    }
}

impl Drop for RdpTab {
    fn drop(&mut self) {
        if let Some(mut l) = self.live.take() {
            // Stop listening before the disconnect below raises events.
            if let Some((cp, cookie)) = l.cp.take() {
                // SAFETY: the cookie came from this connection point's Advise.
                let _ = unsafe { cp.Unadvise(cookie) };
            }
            if !self.disconnect_requested && l.connect_sent && l.control.get_i32("Connected").unwrap_or(0) != 0 {
                let _ = l.control.call("Disconnect", &[]);
            }
            l.destroy();
        }
    }
}

#[cfg(test)]
mod user_tests {
    use super::*;
    use crate::store::Protocol;
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, MSG, PM_REMOVE, WS_OVERLAPPEDWINDOW};

    /// The real Remote Desktop control, loaded under the hardened DLL rules,
    /// with the secure settings read back from it. Nothing is shown.
    #[test]
    fn real_control_loads_and_is_locked_down() {
        if std::env::var_os("SKIP_HARDWARE_TESTS").is_some() {
            return eprintln!("skipped: SKIP_HARDWARE_TESTS");
        }
        crate::winsec::harden_process();
        let s = Session {
            host: "127.0.0.1".into(),
            port: 1,
            protocol: Protocol::Rdp,
            rdp: crate::store::RdpOptions { strict_cert: true, auto_reconnect: false, clipboard: false, ..Default::default() },
            ..Session::default()
        };
        let c = ResolvedCreds { username: "tester".into(), domain: String::new(), password: "not-a-real-password".into() };
        let mut tab = RdpTab::new(&s, &c).unwrap();
        let parent = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 900, 700, None, None, None, None)
        }
        .unwrap();
        let mut live = tab.create(parent, (0, 0, 800, 600), 1.0).unwrap();
        assert!(tab.password.is_empty(), "our copy of the password is wiped");
        let adv = sub(&live.control, "AdvancedSettings", 9).unwrap();
        assert_eq!(adv.get_i32("AuthenticationLevel").unwrap(), 1);
        for k in ["RedirectDrives", "RedirectPrinters", "RedirectPorts", "RedirectSmartCards", "RedirectClipboard"] {
            assert_eq!(adv.get_i32(k).unwrap(), 0, "{k}");
        }
        assert_ne!(adv.get_i32("EnableCredSspSupport").unwrap(), 0, "NLA on");
        // Every level a session can ask for reads back, so none is refused.
        for level in [0i32, 2, 1] {
            require(Some(&adv), "AuthenticationLevel", VARIANT::from(level)).unwrap();
        }
        tab.start_connect(&mut live);
        assert!(live.connect_sent);
        // The refused connection has to come back as an event.
        let start = Instant::now();
        let connected = |l: &Live| l.control.get_i32("Connected").unwrap_or(0);
        while connected(&live) != 0 && start.elapsed() < Duration::from_secs(25) {
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&m) };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(connected(&live), 0, "{:?}", tab.shared.lock().unwrap().log);
        // Hiding the tab hands the keyboard back to the app's window.
        unsafe {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
            let _ = ShowWindow(parent, windows::Win32::UI::WindowsAndMessaging::SW_SHOW);
            SetFocus(live.hwnd.0 as isize);
            let had = GetFocus();
            live.shown = true;
            tab.live = Some(live);
            tab.hidden();
            live = tab.live.take().unwrap();
            if had == live.hwnd.0 as isize {
                assert_eq!(GetFocus(), parent.0 as isize, "the keyboard came back");
            }
        }
        unsafe {
            let _ = DestroyWindow(live.hwnd);
            let _ = DestroyWindow(parent);
        }
    }

    /// Stands in for a control's settings object: takes every put without
    /// complaint and always reads back `self.0`.
    #[implement(IDispatch)]
    struct Stubborn(i32);

    #[allow(non_snake_case)]
    impl IDispatch_Impl for Stubborn_Impl {
        fn GetTypeInfoCount(&self) -> windows::core::Result<u32> {
            Ok(0)
        }
        fn GetTypeInfo(&self, _: u32, _: u32) -> windows::core::Result<ITypeInfo> {
            Err(windows::Win32::Foundation::E_NOTIMPL.into())
        }
        fn GetIDsOfNames(&self, _: *const GUID, _: *const PCWSTR, _: u32, _: u32, id: *mut i32) -> windows::core::Result<()> {
            // SAFETY: `Disp::id` passes room for one id.
            unsafe { *id = 1 };
            Ok(())
        }
        fn Invoke(
            &self,
            _: i32,
            _: *const GUID,
            _: u32,
            flags: DISPATCH_FLAGS,
            _: *const DISPPARAMS,
            result: *mut VARIANT,
            _: *mut EXCEPINFO,
            _: *mut u32,
        ) -> windows::core::Result<()> {
            if flags == DISPATCH_PROPERTYGET {
                // SAFETY: a get has a result to fill, an initialised VARIANT.
                unsafe { *result = VARIANT::from(self.0) };
            }
            Ok(())
        }
    }

    #[test]
    fn a_refused_security_setting_stops_the_connection() {
        let stubborn = Disp(Stubborn(0).into());
        let e = require(Some(&stubborn), "AuthenticationLevel", VARIANT::from(2i32)).unwrap_err();
        assert!(e.to_string().contains("AuthenticationLevel"), "{e}");
        assert!(require(Some(&stubborn), "EnableCredSspSupport", VARIANT::from(true)).is_err());
        assert!(require(Some(&stubborn), "AuthenticationLevel", VARIANT::from(0i32)).is_ok());
        assert!(require(None, "AuthenticationLevel", VARIANT::from(0i32)).is_err());
    }

    #[test]
    fn a_disconnect_ends_the_tab_once_retrying_stops() {
        let retrying = TabStatus::Reconnecting("attempt 20 of 20".into());
        assert!(!ends_session(&retrying, 2));
        assert!(ends_session(&retrying, 0), "auto-reconnect gave up");
        assert!(ends_session(&TabStatus::Connected, 0));
        assert!(ends_session(&TabStatus::Connecting, 0));
    }

    #[test]
    fn splits_domain_backslash_user() {
        assert_eq!(split_user("CORP\\amy", ""), ("amy".into(), "CORP".into()));
        assert_eq!(split_user(".\\amy", ""), (".\\amy".into(), "".into()));
        assert_eq!(split_user("amy@outlook.com", ""), ("amy@outlook.com".into(), "".into()));
        assert_eq!(split_user("amy", "PC1"), ("amy".into(), "PC1".into()));
        assert_eq!(split_user("X\\amy", "PC1"), ("X\\amy".into(), "PC1".into()));
    }

    /// Reads back what `ext_put` set (vtable slot 4, get_Property).
    fn ext_get(ext: &IUnknown, name: &str) -> Option<u32> {
        let (b, mut v) = (BSTR::from(name), VARIANT::default());
        // SAFETY: as in `ext_put`; get_Property(BSTR, VARIANT*) follows it.
        unsafe {
            let this = Interface::as_raw(ext);
            let vtbl = *(this as *const *const usize);
            let f: unsafe extern "system" fn(*mut c_void, *const u16, *mut VARIANT) -> HRESULT = std::mem::transmute(*vtbl.add(4));
            f(this, b.as_ptr(), &mut v).ok().ok()?;
        }
        u32::try_from(&v).ok()
    }

    /// Scale, keyboard and speed settings, read back from the real control.
    #[test]
    fn real_control_takes_scale_keyboard_and_network_settings() {
        if std::env::var_os("SKIP_HARDWARE_TESTS").is_some() {
            return eprintln!("skipped: SKIP_HARDWARE_TESTS");
        }
        let parent = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 900, 700, None, None, None, None)
        }
        .unwrap();
        for (ppp, scale, network, conn, flags) in [
            (1.0, 100, RdpNetwork::Auto, 7, FAST_FLAGS),
            (1.25, 125, RdpNetwork::Lan, 6, FAST_FLAGS),
            (1.5, 150, RdpNetwork::Broadband, 4, FAST_FLAGS),
            (2.0, 200, RdpNetwork::Cellular, 2, SLOW_FLAGS),
            (1.0, 100, RdpNetwork::VerySlow, 1, SLOW_FLAGS),
        ] {
            let s = Session {
                host: "127.0.0.1".into(),
                protocol: Protocol::Rdp,
                rdp: crate::store::RdpOptions { network, ..Default::default() },
                ..Session::default()
            };
            let c = ResolvedCreds { username: "tester".into(), domain: String::new(), password: String::new() };
            let mut tab = RdpTab::new(&s, &c).unwrap();
            let live = tab.create(parent, (0, 0, 800, 600), ppp).unwrap();
            let ext = live.ext.as_ref().unwrap();
            assert_eq!((ext_get(ext, "DesktopScaleFactor"), ext_get(ext, "DeviceScaleFactor")), (Some(scale), Some(100)));
            let adv = sub(&live.control, "AdvancedSettings", 9).unwrap();
            assert_eq!(adv.get_i32("NetworkConnectionType").unwrap(), conn);
            assert_eq!(adv.get_i32("PerformanceFlags").unwrap(), flags as i32);
            assert_eq!(adv.get_i32("GrabFocusOnConnect").unwrap(), 0, "a tab in the background must not take the keyboard");
            assert!(live.send_keys(SEND_KEYS[0].1).is_err(), "nothing to send keys to");
            // The control follows its window by itself.
            unsafe {
                use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_CHILD};
                MoveWindow(live.hwnd, 0, 0, 640, 500, true).unwrap();
                let mut r = windows::Win32::Foundation::RECT::default();
                windows::Win32::UI::WindowsAndMessaging::GetWindowRect(GetWindow(live.hwnd, GW_CHILD).unwrap(), &mut r).unwrap();
                assert_eq!((r.right - r.left, r.bottom - r.top), (640, 500));
            }
            live.destroy();
        }
        let _ = unsafe { DestroyWindow(parent) };
    }

    #[test]
    fn send_keys_menu_is_the_same_as_on_the_mac() {
        let mac = include_str!("rdp_iron.rs");
        let list = &mac[mac.find("ui.menu_button(\"Send keys\"").unwrap()..];
        let list = &list[..list.find("];").unwrap()];
        let names: Vec<&str> = list.lines().filter_map(|l| l.trim().strip_prefix("(\"")?.split('"').next()).collect();
        assert_eq!(names, SEND_KEYS.map(|(n, _)| n));
    }

    #[test]
    fn keys_go_down_in_order_and_up_in_reverse() {
        let (up, data) = key_strokes(SEND_KEYS[0].1); // Ctrl+Alt+Del
        assert_eq!(up, [0, 0, 0, -1, -1, -1]);
        let codes: Vec<(bool, i32)> = data.iter().map(|d| (d >> 24 & 1 == 1, d >> 16 & 0xff)).collect();
        assert_eq!(codes, [(false, 0x1d), (false, 0x38), (true, 0x53), (true, 0x53), (false, 0x38), (false, 0x1d)]);
        assert!(SEND_KEYS.iter().all(|(_, k)| k.len() * 2 <= 20), "the control takes 20 at a time");
    }

    #[test]
    fn keys_picked_for_a_tab_that_left_the_screen_are_dropped() {
        let s = Session { host: "pc.example".into(), protocol: Protocol::Rdp, ..Session::default() };
        let c = ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() };
        let mut tab = RdpTab::new(&s, &c).unwrap();
        tab.picked = Some((SEND_KEYS[1].1, Instant::now()));
        tab.hidden();
        assert!(tab.picked.is_none());
    }

    /// The native window makes room for the menu and comes back after it.
    #[test]
    fn the_menu_is_not_covered_by_the_session() {
        if std::env::var_os("SKIP_HARDWARE_TESTS").is_some() {
            return eprintln!("skipped: SKIP_HARDWARE_TESTS");
        }
        let s = Session { host: "127.0.0.1".into(), protocol: Protocol::Rdp, ..Session::default() };
        let c = ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() };
        let mut tab = RdpTab::new(&s, &c).unwrap();
        let parent = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 900, 700, None, None, None, None)
        }
        .unwrap();
        // As if connected; nothing is.
        tab.live = Some(tab.create(parent, (0, 30, 800, 570), 1.0).unwrap());
        tab.shared.lock().unwrap().status = TabStatus::Connected;
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frame = |tab: &mut RdpTab, events: Vec<egui::Event>| {
            time += 0.05;
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
            let raw = egui::RawInput { screen_rect: Some(screen), time: Some(time), events, focused: true, ..Default::default() };
            let out = ctx.run(raw, |ctx| {
                let host = TabHost { parent_hwnd: parent.0 as isize, pixels_per_point: 1.0, full: None };
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| tab.ui(ui, &host));
            });
            // Where each text was drawn.
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos + t.galley.size() / 2.0)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let find = |texts: &[(String, egui::Pos2)], what: &str| texts.iter().find(|(t, _)| t == what).map(|(_, p)| *p);
        let click = |pos, pressed| {
            vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]
        };
        frame(&mut tab, vec![]);
        let texts = frame(&mut tab, vec![]);
        let button = find(&texts, "Send keys").expect("the menu button");
        assert!(tab.live.as_ref().unwrap().shown);
        frame(&mut tab, click(button, true));
        frame(&mut tab, click(button, false));
        let texts = (0..3).map(|_| frame(&mut tab, vec![])).last().unwrap();
        assert!(!tab.live.as_ref().unwrap().shown, "out of the way");
        for (name, _) in SEND_KEYS {
            assert!(find(&texts, name).is_some(), "{name} in {texts:?}");
        }
        let item = find(&texts, "Lock (Win+L)").unwrap();
        frame(&mut tab, click(item, true));
        tab.notice = Some("old");
        frame(&mut tab, click(item, false));
        assert!(tab.notice.is_none(), "picked");
        assert!(tab.picked.is_none(), "not kept for later: there is no connection");
        frame(&mut tab, vec![]);
        let live = tab.live.as_ref().unwrap();
        assert!(live.shown && live.wants_keyboard, "back, and ready to type");
        drop(tab);
        let _ = unsafe { DestroyWindow(parent) };
    }

    /// Clicking the app around the session takes the keyboard away from it, and
    /// only a session that should have it gets it back.
    #[test]
    fn a_click_in_the_app_takes_the_keyboard_from_the_session() {
        if std::env::var_os("SKIP_HARDWARE_TESTS").is_some() {
            return eprintln!("skipped: SKIP_HARDWARE_TESTS");
        }
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        let s = Session { host: "127.0.0.1".into(), protocol: Protocol::Rdp, ..Session::default() };
        let c = ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() };
        let mut tab = RdpTab::new(&s, &c).unwrap();
        let parent = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("test"), WS_OVERLAPPEDWINDOW, 0, 0, 900, 700, None, None, None, None)
        }
        .unwrap();
        let mut live = tab.create(parent, (0, 0, 800, 600), 1.0).unwrap();
        unsafe {
            let _ = ShowWindow(parent, SW_SHOWNA);
            SetFocus(parent.0 as isize);
        }
        if unsafe { GetFocus() } == parent.0 as isize {
            let ctx = egui::Context::default();
            let frame = |events: Vec<egui::Event>, live: &mut Live| {
                let _ = ctx.run(egui::RawInput { events, ..Default::default() }, |ctx| tab.keyboard(live, ctx));
            };
            let mouse = |pressed| {
                let (pos, button) = (egui::pos2(5.0, 5.0), egui::PointerButton::Primary);
                vec![egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE }]
            };
            frame(vec![], &mut live);
            assert!(live.has_keyboard(), "a session that was just opened");
            frame(mouse(true), &mut live);
            assert_eq!(unsafe { GetFocus() }, parent.0 as isize, "typing goes to the app");
            // As after a menu closed by this same click.
            live.wants_keyboard = true;
            frame(vec![], &mut live);
            assert!(!live.has_keyboard(), "not while the button is down");
            live.wants_keyboard = false;
            frame(mouse(false), &mut live);
            assert!(!live.has_keyboard(), "stays with the app");
            live.hide();
            frame(vec![], &mut live);
            assert!(live.has_keyboard(), "back on screen");
        } else {
            eprintln!("skipped: this desktop gives no window the keyboard");
        }
        live.destroy();
        let _ = unsafe { DestroyWindow(parent) };
    }

    #[test]
    fn endings_are_explained_in_plain_words() {
        let why = |reason, ext| explain(reason, ext, "pc.example", 3390);
        assert_eq!(why(1, 0), None);
        assert_eq!(why(2, 11), None, "disconnected by the user over there");
        assert_eq!(why(3, 12), None, "signed out");
        assert_eq!(why(0x7777, 0), None, "unknown: Windows' own text is used");
        assert!(why(3, 5).unwrap().contains("another place"));
        assert!(why(0x204, 0).unwrap().contains("pc.example can't be reached on port 3390"));
        assert!(why(0x807, 0).unwrap().contains("Reconnect"));
        assert!(why(0xc07, 0).unwrap().contains("without a password"));
        for code in [0x104, 0x108, 0x204, 0x308, 0x807, 0x904, 0xd07, 0xf07, 0x1807, 0x1b07] {
            let t = why(code, 0).unwrap();
            assert!(t.contains(". ") && t.ends_with(&format!("(error {code:#x})")), "{t}");
        }
    }
}
