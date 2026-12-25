//! Company rules on a Mac: managed preferences, which an administrator sends
//! with a configuration profile (see deploy/RustRemote.mobileconfig). Only
//! values a profile forces count; what a user sets with `defaults write` doesn't.

use std::ffi::{c_char, c_void, CString};

type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, encoding: u32) -> Ref;
    fn CFPreferencesAppValueIsForced(key: Ref, app: Ref) -> u8;
    fn CFPreferencesCopyAppValue(key: Ref, app: Ref) -> Ref;
    fn CFGetTypeID(v: Ref) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(v: Ref) -> u8;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(v: Ref, kind: isize, out: *mut c_void) -> u8;
    fn CFRelease(v: Ref);
}

/// The app's bundle identifier: the name of its preferences.
const DOMAIN: &str = "local.rustremote.app";

/// A Core Foundation object of ours, released at the end.
struct Owned(Ref);
impl Owned {
    fn new(r: Ref) -> Option<Self> {
        (!r.is_null()).then_some(Self(r))
    }
    fn string(s: &str) -> Option<Self> {
        const UTF8: u32 = 0x0800_0100;
        let s = CString::new(s).ok()?;
        // SAFETY: a terminated string that is copied.
        Self::new(unsafe { CFStringCreateWithCString(std::ptr::null(), s.as_ptr(), UTF8) })
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: not null, and ours to release once.
        unsafe { CFRelease(self.0) }
    }
}

pub fn read(name: &str) -> Option<u32> {
    forced(DOMAIN, name)
}

fn forced(domain: &str, name: &str) -> Option<u32> {
    let (key, app) = (Owned::string(name)?, Owned::string(domain)?);
    // SAFETY: two valid strings.
    if unsafe { CFPreferencesAppValueIsForced(key.0, app.0) } == 0 {
        return None;
    }
    // SAFETY: as above; the copy is ours to release.
    number(&Owned::new(unsafe { CFPreferencesCopyAppValue(key.0, app.0) })?)
}

/// Profiles have real yes/no values; numbers work as on Windows.
fn number(v: &Owned) -> Option<u32> {
    const SINT64: isize = 4;
    // SAFETY: the type is checked before the value is read, into 64 bits.
    unsafe {
        let kind = CFGetTypeID(v.0);
        if kind == CFBooleanGetTypeID() {
            return Some(u32::from(CFBooleanGetValue(v.0) != 0));
        }
        let mut n = 0i64;
        (kind == CFNumberGetTypeID() && CFNumberGetValue(v.0, SINT64, (&mut n as *mut i64).cast()) != 0).then_some(())?;
        u32::try_from(n).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" {
        static kCFBooleanTrue: Ref;
        static kCFBooleanFalse: Ref;
        fn CFNumberCreate(alloc: Ref, kind: isize, v: *const c_void) -> Ref;
        fn CFPreferencesSetAppValue(key: Ref, v: Ref, app: Ref);
        fn CFPreferencesAppSynchronize(app: Ref) -> u8;
        fn CFRetain(v: Ref) -> Ref;
    }

    fn num(n: i64) -> Owned {
        // SAFETY: reads 64 bits from `n`.
        Owned::new(unsafe { CFNumberCreate(std::ptr::null(), 4, (&n as *const i64).cast()) }).unwrap()
    }

    #[test]
    fn yes_no_and_numbers() {
        // SAFETY: two constants that always exist; the extra count is released by `Owned`.
        let (yes, no) = unsafe { (Owned::new(CFRetain(kCFBooleanTrue)).unwrap(), Owned::new(CFRetain(kCFBooleanFalse)).unwrap()) };
        assert_eq!((number(&yes), number(&no)), (Some(1), Some(0)));
        assert_eq!((number(&num(15)), number(&num(0))), (Some(15), Some(0)));
        assert_eq!((number(&num(-1)), number(&num(1 << 40))), (None, None));
        assert_eq!(number(&Owned::string("1").unwrap()), None);
    }

    /// A user's own setting (as `defaults write` makes it) is seen by the
    /// system but isn't a rule. In a made-up domain, not the app's.
    #[test]
    fn a_users_own_setting_is_no_rule() {
        let domain = format!("local.rustremote.test{}", std::process::id());
        let (key, app, five) = (Owned::string("MaxAutoLockMinutes").unwrap(), Owned::string(&domain).unwrap(), num(5));
        // SAFETY: valid strings and a number; null removes the value again.
        let seen = unsafe {
            CFPreferencesSetAppValue(key.0, five.0, app.0);
            Owned::new(CFPreferencesCopyAppValue(key.0, app.0)).and_then(|v| number(&v))
        };
        let rule = forced(&domain, "MaxAutoLockMinutes");
        // SAFETY: as above.
        unsafe {
            CFPreferencesSetAppValue(key.0, std::ptr::null(), app.0);
            CFPreferencesAppSynchronize(app.0);
        }
        // macOS leaves an empty file behind.
        if let Some(home) = std::env::var_os("HOME") {
            let _ = std::fs::remove_file(std::path::Path::new(&home).join(format!("Library/Preferences/{domain}.plist")));
        }
        assert_eq!(seen, Some(5));
        assert_eq!(rule, None);
    }
}
