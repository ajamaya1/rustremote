//! Protections for the whole process, for both programs.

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
