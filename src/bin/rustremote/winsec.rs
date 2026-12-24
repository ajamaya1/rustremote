//! Windows security plumbing: process hardening, private file permissions,
//! "is this Windows session locked?", and trusted system paths.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the user calls the sign-in of this computer, in labels.
pub const SYSTEM: &str = if cfg!(windows) { "Windows" } else { "this Mac" };

use anyhow::{Context, Result};

/// Call first thing in `main`, before any library is loaded at run time.
/// Every step is best effort: an older Windows simply ignores what it lacks.
#[cfg(windows)]
pub fn harden_process() {
    use windows_sys::Win32::System::ErrorReporting::{WerSetFlags, WER_FAULT_REPORTING_FLAG_NOHEAP};
    use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32, LOAD_LIBRARY_SEARCH_USER_DIRS};
    use windows_sys::Win32::System::Threading::SetProcessMitigationPolicy;
    const EXTENSION_POINTS: i32 = 6;
    const IMAGE_LOAD: i32 = 10;
    // SAFETY: process settings; each policy is a 4-byte flags word that
    // outlives its call.
    unsafe {
        // DLLs come from System32 only: not the exe's folder, the current
        // folder or PATH, where someone could plant one.
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32 | LOAD_LIBRARY_SEARCH_USER_DIRS);
        // No legacy DLL injection (AppInit_DLLs, global hooks).
        let on = 1u32;
        SetProcessMitigationPolicy(EXTENSION_POINTS, (&on as *const u32).cast(), 4);
        // No DLLs from network shares or low-integrity files; prefer System32.
        let img = 0b111u32;
        SetProcessMitigationPolicy(IMAGE_LOAD, (&img as *const u32).cast(), 4);
        // Crash reports must not contain the heap (passwords, session contents).
        WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP);
    }
}

/// System32, asked from Windows instead of trusting environment variables.
#[cfg(windows)]
pub fn system32() -> PathBuf {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: the length passed is the buffer's.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return PathBuf::from("C:\\Windows\\System32");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..n]))
}

#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// String SID of the user this process runs as.
#[cfg(windows)]
fn user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: `buf` is aligned and big enough for TOKEN_USER and its SID, which
    // lives inside it. The SID string is terminated and freed with LocalFree.
    unsafe {
        let mut tok = 0;
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return None;
        }
        let mut buf = [0u64; 32]; // aligned; a TOKEN_USER is at most ~84 bytes
        let mut len = 0;
        let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as u32, &mut len);
        CloseHandle(tok);
        if ok == 0 {
            return None;
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return None;
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Some(out)
    }
}

/// Restricts a file or folder to the current user and SYSTEM, and stops it
/// inheriting wider permissions. Returns false if the disk can't do that.
#[cfg(windows)]
pub fn make_private(path: &Path) -> bool {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{GetSecurityDescriptorDacl, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION};
    let Some(sid) = user_sid() else { return false };
    let inherit = if path.is_dir() { "OICI" } else { "" };
    let sddl: Vec<u16> = format!("D:P(A;{inherit};FA;;;SY)(A;{inherit};FA;;;{sid})").encode_utf16().chain(Some(0)).collect();
    let name = wide(path);
    // SAFETY: terminated strings; `dacl` points into `sd`, which is freed
    // only after its last use. `name` is not written to.
    unsafe {
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, std::ptr::null_mut()) == 0 {
            return false;
        }
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl = std::ptr::null_mut();
        let ok = GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) != 0
            && present != 0
            && !dacl.is_null()
            && SetNamedSecurityInfoW(
                name.as_ptr() as _,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                dacl,
                std::ptr::null_mut(),
            ) == 0;
        LocalFree(sd.cast());
        ok
    }
}

/// True while the Windows session is locked (Win+L, screen saver, sleep).
#[cfg(windows)]
pub fn workstation_locked() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::{WTSFreeMemory, WTSQuerySessionInformationW, WTSSessionInfoEx, WTSINFOEXW};
    const CURRENT_SESSION: u32 = u32::MAX;
    const STATE_LOCKED: i32 = 0;
    // SAFETY: the returned buffer is read only if it is large enough, then
    // freed once. Server 0 is this computer.
    unsafe {
        let mut p: *mut u16 = std::ptr::null_mut();
        let mut n = 0u32;
        if WTSQuerySessionInformationW(0, CURRENT_SESSION, WTSSessionInfoEx, &mut p, &mut n) == 0 || p.is_null() {
            return false;
        }
        let locked = n as usize >= std::mem::size_of::<WTSINFOEXW>() && {
            let i = &*p.cast::<WTSINFOEXW>();
            i.Level == 1 && i.Data.WTSInfoExLevel1.SessionFlags == STATE_LOCKED
        };
        WTSFreeMemory(p.cast());
        locked
    }
}

/// How long ago the user last touched mouse or keyboard, if RustRemote is the
/// program in front. This also sees input that goes to an embedded RDP session.
#[cfg(windows)]
pub fn idle_while_in_front() -> Option<Duration> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: plain queries with valid out-pointers.
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        if pid != std::process::id() {
            return None;
        }
        let mut li = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        (GetLastInputInfo(&mut li) != 0).then(|| Duration::from_millis(GetTickCount().wrapping_sub(li.dwTime) as u64))
    }
}

/// Call first thing in `main`.
#[cfg(not(windows))]
pub fn harden_process() {
    // SAFETY: plain process settings, made before any other thread exists.
    unsafe {
        // New files are for this user only.
        libc::umask(0o077);
        // A crash must not write passwords or session contents to disk.
        let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        libc::setrlimit(libc::RLIMIT_CORE, &none);
        // Other programs can't attach and read our memory.
        #[cfg(all(target_os = "macos", not(debug_assertions), not(test)))]
        libc::ptrace(libc::PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0);
    }
}
#[cfg(not(windows))]
#[allow(dead_code)]
pub fn system32() -> PathBuf {
    PathBuf::from("/usr/bin")
}
#[cfg(not(windows))]
pub fn make_private(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let mode = if path.is_dir() { 0o700 } else { 0o600 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).is_ok()
}

/// True while the Mac's screen is locked or another user is in front.
#[cfg(target_os = "macos")]
pub fn workstation_locked() -> bool {
    use std::ffi::{c_char, c_void};
    type Ref = *const c_void;
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGSessionCopyCurrentDictionary() -> Ref;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(alloc: Ref, s: *const c_char, encoding: u32) -> Ref;
        fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
        fn CFGetTypeID(v: Ref) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(v: Ref) -> u8;
        fn CFRelease(v: Ref);
    }
    const UTF8: u32 = 0x0800_0100;
    // SAFETY: Core Foundation calls with checked, non-null objects; what we created or copied is released.
    unsafe {
        let dict = CGSessionCopyCurrentDictionary();
        if dict.is_null() {
            return false; // no desktop session (e.g. started over ssh)
        }
        let get = |name: &std::ffi::CStr| -> Option<bool> {
            let key = CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), UTF8);
            if key.is_null() {
                return None;
            }
            let v = CFDictionaryGetValue(dict, key);
            let out = (!v.is_null() && CFGetTypeID(v) == CFBooleanGetTypeID()).then(|| CFBooleanGetValue(v) != 0);
            CFRelease(key);
            out
        };
        let locked = get(c"CGSSessionScreenIsLocked") == Some(true) || get(c"kCGSSessionOnConsoleKey") == Some(false);
        CFRelease(dict);
        locked
    }
}
#[cfg(not(any(windows, target_os = "macos")))]
pub fn workstation_locked() -> bool {
    false
}
/// Every session is drawn by RustRemote itself here, so it sees all input anyway.
#[cfg(not(windows))]
pub fn idle_while_in_front() -> Option<Duration> {
    None
}

/// Writes a file only this user can read, and makes sure it reached the disk.
/// Permissions are tightened before any content goes in.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let ctx = || format!("writing {}", path.display());
    let mut f = std::fs::File::create(path).with_context(ctx)?;
    make_private(path);
    f.write_all(data).with_context(ctx)?;
    f.sync_all().with_context(ctx)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn private_files_have_only_user_and_system() {
        let p = std::env::temp_dir().join(format!("rr-acl-{}", crate::store::new_id()));
        write_private(&p, b"x").unwrap();
        let out = std::process::Command::new(system32().join("icacls.exe")).arg(&p).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let _ = std::fs::remove_file(&p);
        assert_eq!(text.matches(":(").count(), 2, "{text}");
        assert!(!text.contains("(I)"), "nothing inherited: {text}");
    }

    #[test]
    fn system_paths_and_lock_state() {
        assert!(system32().join("kernel32.dll").is_file());
        let _ = workstation_locked();
    }
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn private_files_are_for_this_user_only() {
        let d = std::env::temp_dir().join(format!("rr-mode-{}", crate::store::new_id()));
        std::fs::create_dir(&d).unwrap();
        assert!(make_private(&d));
        let p = d.join("f");
        write_private(&p, b"x").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&d), mode(&p)), (0o700, 0o600));
        std::fs::remove_dir_all(&d).unwrap();
        let _ = workstation_locked();
    }
}
