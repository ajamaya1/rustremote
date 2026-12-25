//! While a code for a new device is on the screen, this computer says on the
//! local network where it can be reached, so that an iPad next to it finds it.
//! It says its name and its Tailscale address; sync itself only ever answers
//! on Tailscale. The system's own Bonjour service does the talking: nothing
//! listens here, and no firewall rule is needed.
//!
//! Anyone on the network could say the same with another address. That is
//! harmless: without the code nobody can pose as this computer.

use std::net::IpAddr;

/// What an iPad looks for, with the address in the text field `a`.
const SERVICE: &str = "_rustremote._tcp";
const ADDRESS: &str = "a";

/// A name for one label: short enough, and without dots.
fn label(name: &str) -> String {
    let clean = rustremote::tailnet::shown(name).replace(['.', '\\'], " ");
    let end = (0..=clean.len().min(60)).rev().find(|n| clean.is_char_boundary(*n)).unwrap_or(0);
    match clean[..end].trim() {
        "" => "Computer".into(),
        s => s.into(),
    }
}

/// Ends when dropped.
pub struct Announcement(#[allow(dead_code)] imp::Inner);

impl Announcement {
    /// `None` if the system can't: then the address is typed by hand.
    pub fn new(name: &str, at: IpAddr, port: u16) -> Option<Self> {
        imp::start(&label(name), &at.to_string(), port).map(Self)
    }
}

#[cfg(windows)]
mod imp {
    use super::{ADDRESS, SERVICE};
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::DNS_REQUEST_PENDING;
    use windows_sys::Win32::NetworkManagement::Dns::*;

    /// Windows may still read these after the calls return.
    pub struct Inner(*mut DNS_SERVICE_REGISTER_REQUEST);

    unsafe extern "system" fn registered(_: u32, _: *const c_void, instance: *const DNS_SERVICE_INSTANCE) {
        if !instance.is_null() {
            DnsServiceFreeInstance(instance);
        }
    }

    pub fn start(name: &str, at: &str, port: u16) -> Option<Inner> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (service, host) = (wide(&format!("{name}.{SERVICE}.local")), wide(&format!("{}.local", name.replace(' ', "-"))));
        let (key, value) = (wide(ADDRESS), wide(at));
        // SAFETY: all strings end with 0 and outlive the call, which copies them.
        let instance = unsafe { DnsServiceConstructInstance(service.as_ptr(), host.as_ptr(), std::ptr::null(), std::ptr::null(), port, 0, 0, 1, &key.as_ptr(), &value.as_ptr()) };
        if instance.is_null() {
            return None;
        }
        // SAFETY: all fields are numbers, pointers or an optional function.
        let mut r: DNS_SERVICE_REGISTER_REQUEST = unsafe { std::mem::zeroed() };
        r.Version = DNS_QUERY_REQUEST_VERSION1;
        r.pServiceInstance = instance;
        r.pRegisterCompletionCallback = Some(registered);
        let r = Box::into_raw(Box::new(r));
        // SAFETY: the request stays where it is until the program ends.
        let ok = unsafe { DnsServiceRegister(r, std::ptr::null_mut()) } == DNS_REQUEST_PENDING as u32;
        // Not kept in `Inner` on failure: never registered, so nothing to end.
        ok.then_some(Inner(r))
    }

    impl Drop for Inner {
        fn drop(&mut self) {
            // SAFETY: registered above. Windows finishes in the background, so
            // these few bytes are left for it.
            unsafe { DnsServiceDeRegister(self.0, std::ptr::null_mut()) };
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{ADDRESS, SERVICE};
    use std::ffi::{c_char, c_void, CString};

    /// `DNSServiceRef`. Closing it ends the announcement.
    pub struct Inner(*mut c_void);

    // <dns_sd.h>, part of libSystem.
    extern "C" {
        #[allow(clippy::too_many_arguments)]
        fn DNSServiceRegister(
            service: *mut *mut c_void, flags: u32, interface: u32, name: *const c_char, kind: *const c_char, domain: *const c_char,
            host: *const c_char, port: u16, text_len: u16, text: *const c_void, reply: *const c_void, context: *mut c_void,
        ) -> i32;
        fn DNSServiceRefDeallocate(service: *mut c_void);
    }

    pub fn start(name: &str, at: &str, port: u16) -> Option<Inner> {
        let (name, kind) = (CString::new(name).ok()?, CString::new(SERVICE).ok()?);
        let entry = format!("{ADDRESS}={at}");
        let text = [&[entry.len() as u8], entry.as_bytes()].concat();
        let mut service = std::ptr::null_mut();
        // SAFETY: the strings end with 0 and outlive the call; no domain, host
        // or reply function means the usual ones.
        let r = unsafe {
            DNSServiceRegister(&mut service, 0, 0, name.as_ptr(), kind.as_ptr(), std::ptr::null(), std::ptr::null(), port.to_be(), text.len() as u16, text.as_ptr().cast(), std::ptr::null(), std::ptr::null_mut())
        };
        (r == 0 && !service.is_null()).then_some(Inner(service))
    }

    impl Drop for Inner {
        fn drop(&mut self) {
            // SAFETY: from DNSServiceRegister, and closed only here.
            unsafe { DNSServiceRefDeallocate(self.0) };
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod imp {
    pub struct Inner;
    pub fn start(_: &str, _: &str, _: u16) -> Option<Inner> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_in_one_label() {
        assert_eq!(label("My Mac.local"), "My Mac local");
        assert_eq!(label("\u{202e}\n"), "Computer");
        assert!(label(&"é".repeat(100)).len() <= 60);
    }

    /// By hand: look for it from another computer for the next 20 seconds
    /// (`dns-sd -Z _rustremote._tcp local`).
    #[test]
    #[ignore]
    fn can_be_seen_from_another_computer() {
        let a = Announcement::new("Announce test", "100.64.0.1".parse().unwrap(), 27417).unwrap();
        std::thread::sleep(std::time::Duration::from_secs(20));
        drop(a);
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}
