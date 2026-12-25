//! Protections for the whole process, for both programs.

/// Environment variables that weaken a library we use. Programs started by this
/// one inherit what is left, so theirs are gone too. Proxy settings stay: people
/// need them, and the other side still has to prove who it is.
fn weakens(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    // Writes the keys of every TLS connection to a file (rustls, curl, WebView2).
    name == "SSLKEYLOGFILE"
        // Replace the certificates this computer trusts (rustls-native-certs).
        // Not used on Windows, where they may be meant for a program ssh starts.
        || (!cfg!(windows) && matches!(&*name, "SSL_CERT_FILE" | "SSL_CERT_DIR"))
        // Extra switches for the Windows 365 page, such as a debugging port that
        // any program on this computer could use, or another browser to run.
        || name.starts_with("WEBVIEW2_")
        // Where to send a Windows login instead of the company's own servers.
        || name.starts_with("SSPI_KDC_URL")
        || name == "SSPI_DNS_URL"
        || name.starts_with("IRONRDP_")
        // Loads any DLL as the graphics driver.
        || name == "GLUTIN_WGL_OPENGL_DLL"
}

/// Part of `harden_process`: must run before any other thread exists.
fn forget_weakening_variables() {
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(weakens) {
            std::env::remove_var(&name);
        }
    }
}

/// Call first thing in `main`, before any library is loaded at run time.
/// Every step is best effort: an older Windows simply ignores what it lacks.
#[cfg(windows)]
pub fn harden_process() {
    forget_weakening_variables();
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
    forget_weakening_variables();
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

#[cfg(test)]
mod tests {
    use std::process::Command;

    const CHILD: &str = "RR_HARDEN_CHILD";
    const GONE: [&str; 6] = ["SSLKEYLOGFILE", "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", "SSPI_KDC_URL_EXAMPLE", "SSPI_DNS_URL", "IRONRDP_AVD_TOKEN_CACHE", "GLUTIN_WGL_OPENGL_DLL"];
    const KEPT: [&str; 3] = ["HTTPS_PROXY", "SSH_AUTH_SOCK", "KRB5_CONFIG"];

    /// In a process of its own, as it changes the whole process.
    #[test]
    fn weakening_variables_are_gone_here_and_in_programs_we_start() {
        if std::env::var_os(CHILD).is_none() {
            let mut c = Command::new(std::env::current_exe().unwrap());
            c.args(["--exact", "harden::tests::weakening_variables_are_gone_here_and_in_programs_we_start", "--nocapture"]).env(CHILD, "1");
            for n in GONE.iter().chain(&KEPT).chain(&["SSL_CERT_FILE", "SSL_CERT_DIR"]) {
                c.env(n, "rr-test-value");
            }
            let out = c.output().unwrap();
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            return;
        }
        super::harden_process();
        let mut list = if cfg!(windows) { Command::new("C:\\Windows\\System32\\cmd.exe") } else { Command::new("/usr/bin/env") };
        if cfg!(windows) {
            list.args(["/d", "/c", "set"]);
        }
        let theirs = String::from_utf8_lossy(&list.output().unwrap().stdout).to_string();
        let has = |n: &str| theirs.lines().any(|l| l.starts_with(&format!("{n}=")));
        for n in GONE {
            assert!(std::env::var_os(n).is_none() && !has(n), "{n} is still there");
        }
        for n in KEPT {
            assert!(std::env::var_os(n).is_some() && has(n), "{n} is gone");
        }
        for n in ["SSL_CERT_FILE", "SSL_CERT_DIR"] {
            assert_eq!(has(n), cfg!(windows), "{n}");
        }
    }
}
