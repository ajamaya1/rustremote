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
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Com::{
    IConnectionPoint, IConnectionPointContainer, IDispatch, IDispatch_Impl, IDispatch_Vtbl, ITypeInfo, DISPATCH_FLAGS, DISPATCH_METHOD,
    DISPATCH_PROPERTYGET, DISPATCH_PROPERTYPUT, DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Ole::{OleInitialize, DISPID_PROPERTYPUT};
use windows::Win32::System::Variant::{VT_BYREF, VT_I4};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetClientRect, GetWindowLongPtrW, GetWindowRect, IsWindowVisible, MoveWindow,
    SendMessageW, SetWindowLongPtrW, ShowWindow, GWL_STYLE, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WM_SIZE, WS_CHILD,
    WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_VISIBLE,
};

use crate::launch::{split_user, ResolvedCreds};
use crate::store::{RdpNetwork, Session};
use crate::tabs::{TabHost, TabSession, TabStatus};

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
/// IMsRdpExtendedSettings.
const IID_EXTSETTINGS: GUID = GUID::from_u128(0x302D8188_0052_4807_806A_362B628F9AC5);

const LOCALE: u32 = 0x0400; // LOCALE_USER_DEFAULT

type Shared = Arc<Mutex<State>>;

struct State {
    status: TabStatus,
    log: Vec<String>,
    ctx: Option<egui::Context>,
    /// Set when the server says the session is over (event OnDisconnected).
    disconnect_reason: Option<i32>,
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
        match dispid {
            1 => st.log("event: connecting"),
            2 => {
                st.log("event: connected");
                st.disconnect_reason = None;
                if !matches!(st.status, TabStatus::Closed(_)) {
                    st.status = TabStatus::Connected;
                }
            }
            3 => st.log("event: login complete"),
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
    /// Last size we asked the server for (dynamic resolution).
    req_size: (i32, i32),
    pending_since: Option<Instant>,
    connect_sent: bool,
}

impl Live {
    /// A hidden window keeps the keyboard if it had it, so typing in the
    /// app (the session editor, the search box) would go nowhere.
    fn give_back_keyboard(&self) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows_sys::Win32::UI::WindowsAndMessaging::IsChild;
        // SAFETY: focus calls on window handles; a stale handle only fails.
        unsafe {
            let f = GetFocus();
            let me = self.hwnd.0 as isize;
            if f != 0 && (f == me || IsChild(me, f) != 0) {
                SetFocus(self.parent.0 as isize);
            }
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
}

impl RdpTab {
    pub fn new(s: &Session, c: &ResolvedCreds) -> Result<Self> {
        if s.host.trim().is_empty() {
            bail!("no host");
        }
        let shared = Arc::new(Mutex::new(State {
            status: TabStatus::Connecting,
            log: vec![format!("RDP tab for {}:{}", s.host, s.port)],
            ctx: None,
            disconnect_reason: None,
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
        })
    }

    fn log(&self, l: impl Into<String>) {
        self.shared.lock().unwrap().log(l);
    }

    fn close(&self, reason: Option<String>) {
        let mut st = self.shared.lock().unwrap();
        if !matches!(st.status, TabStatus::Closed(_)) {
            st.status = TabStatus::Closed(reason);
        }
    }

    /// Debug aid: where the native window is and whether it is visible.
    #[allow(dead_code)]
    pub fn debug_state(&self) -> String {
        match &self.live {
            None => "no window yet".into(),
            Some(l) => unsafe {
                let mut r = RECT::default();
                let _ = GetWindowRect(l.hwnd, &mut r);
                format!(
                    "hwnd visible={} rect=({},{})-({},{})",
                    IsWindowVisible(l.hwnd).as_bool(),
                    r.left,
                    r.top,
                    r.right,
                    r.bottom
                )
            },
        }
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
            made.ok_or_else(|| anyhow!("Remote Desktop ActiveX control could not be created ({last_err})"))?;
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
            req_size: (w, h),
            pending_since: None,
            connect_sent: false,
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
        set(&[&adv], "GrabFocusOnConnect", VARIANT::from(true));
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
            let scale = scale_factor(ppp);
            let _ = ext_put(ext, "DesktopScaleFactor", VARIANT::from(scale));
            let _ = ext_put(ext, "DeviceScaleFactor", VARIANT::from(100i32));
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
                self.close(Some(format!("Could not start the connection: {e}")));
            }
        }
    }

    fn describe_disconnect(&self, live: &Live, reason: i32) -> Option<String> {
        // 1 = local disconnect, 2 = remote disconnect by user, 3 = by server (e.g. logoff)
        if let 0..=3 = reason {
            return None;
        }
        let ext = live.control.get_i32("ExtendedDisconnectReason").unwrap_or(0);
        let text = live
            .control
            .call("GetErrorDescription", &[VARIANT::from(reason as u32), VARIANT::from(ext as u32)])
            .ok()
            .and_then(|v| BSTR::try_from(&v).ok())
            .map(|b| b.to_string())
            .unwrap_or_default();
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut msg = if text.is_empty() { format!("Disconnected (error {reason:#x})") } else { format!("{text} (error {reason:#x}/{ext:#x})") };
        let lower = msg.to_lowercase();
        if lower.contains("logon") || lower.contains("credential") || lower.contains("password") || lower.contains("account") {
            msg.push_str(" - Right-click the tab > \"Reconnect as…\" to retype the login. For a local account on that PC use .\\user or PCNAME\\user; for a Microsoft account use the full email.");
        }
        Some(msg)
    }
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

impl TabSession for RdpTab {
    fn ui(&mut self, ui: &mut egui::Ui, host: &TabHost) {
        let rect = ui.available_rect_before_wrap();
        let (_, _) = ui.allocate_exact_size(rect.size(), egui::Sense::hover());
        let ppp = host.pixels_per_point.max(0.1);
        {
            let mut st = self.shared.lock().unwrap();
            if st.ctx.is_none() {
                st.ctx = Some(ui.ctx().clone());
            }
        }
        let closed = matches!(self.status(), TabStatus::Closed(_));
        if closed {
            if let Some(l) = &mut self.live {
                if l.shown {
                    unsafe {
                        let _ = ShowWindow(l.hwnd, SW_HIDE);
                    }
                    l.give_back_keyboard();
                    l.shown = false;
                }
            }
            let msg = match self.status() {
                TabStatus::Closed(Some(r)) => format!("Disconnected: {r}"),
                _ => "Disconnected".to_string(),
            };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(16.0), ui.visuals().text_color());
            return;
        }
        if host.parent_hwnd == 0 {
            self.close(Some("The main window handle is not available, cannot embed Remote Desktop".into()));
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
        // Position / show.
        if live.last_rect != px {
            unsafe {
                let _ = MoveWindow(live.hwnd, px.0, px.1, px.2, px.3, true);
                // Make sure the ActiveX in-place site follows the new size.
                let mut r = RECT::default();
                if GetClientRect(live.hwnd, &mut r).is_ok() {
                    SendMessageW(live.hwnd, WM_SIZE, WPARAM(0), LPARAM((r.bottom as isize) << 16 | (r.right as isize & 0xffff)));
                }
            }
            live.last_rect = px;
            live.pending_since = Some(Instant::now());
        }
        if !live.shown {
            unsafe {
                let _ = ShowWindow(live.hwnd, SW_SHOWNA);
            }
            live.shown = true;
        }
        // The parent may have been re-created (should not happen); ignore.
        let _ = live.parent;

        // Poll state in case events were missed.
        let connected = live.control.get_i32("Connected").unwrap_or(0);
        let reason = self.shared.lock().unwrap().disconnect_reason.take();
        if let Some(r) = reason {
            if ends_session(&self.status(), connected) {
                let text = self.describe_disconnect(&live, r);
                self.close(text);
            } else {
                // A drop while auto-reconnect is still working. Kept: if it
                // gives up (Connected == 0), this is why.
                self.shared.lock().unwrap().disconnect_reason.get_or_insert(r);
            }
        } else if connected == 1 {
            let mut st = self.shared.lock().unwrap();
            if matches!(st.status, TabStatus::Connecting | TabStatus::Reconnecting(_)) {
                st.status = TabStatus::Connected;
            }
        }

        // Dynamic resolution: ask the server for the new size once resizing settles.
        if self.opts.dynamic_resolution && connected == 1 {
            if let Some(t) = live.pending_since {
                if t.elapsed() > Duration::from_millis(400) {
                    let (w, h) = clamp_size(px.2, px.3);
                    if (w, h) != live.req_size {
                        let a = |v: i32| VARIANT::from(v as u32);
                        let r = live.control.call(
                            "UpdateSessionDisplaySettings",
                            &[a(w), a(h), a(0), a(0), a(0), a(scale_factor(ppp)), a(100)],
                        );
                        match r {
                            Ok(_) => live.req_size = (w, h),
                            Err(e) => {
                                self.log(format!("dynamic resize unsupported by server, scaling instead: {e}"));
                                if let Some(adv) = sub(&live.control, "AdvancedSettings", 9) {
                                    let _ = adv.put("SmartSizing", true);
                                }
                                live.req_size = (w, h);
                            }
                        }
                    }
                    live.pending_since = None;
                } else {
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
            }
        }
        if matches!(self.status(), TabStatus::Connecting | TabStatus::Reconnecting(_)) {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        } else {
            // Cheap safety net so a missed event is still noticed.
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        self.live = Some(live);
    }

    fn hidden(&mut self) {
        if let Some(l) = &mut self.live {
            if l.shown {
                unsafe {
                    let _ = ShowWindow(l.hwnd, SW_HIDE);
                }
                l.give_back_keyboard();
                l.shown = false;
            }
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
}
