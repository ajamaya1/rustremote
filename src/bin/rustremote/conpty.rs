//! Minimal Windows pseudo console (ConPTY) wrapper: runs any command line
//! attached to a pseudo console and exposes its output as a byte stream.
//! Used for the built-in SSH terminal; equally able to host a local shell.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows_sys::Win32::System::Console::{ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess, InitializeProcThreadAttributeList,
    TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

const PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE: usize = 0x0002_0016;
const STILL_ACTIVE: u32 = 259;

struct Inner {
    hpc: Mutex<Option<HPCON>>,
    input_w: HANDLE,
    output_r: HANDLE,
    process: HANDLE,
    thread: HANDLE,
}

impl Drop for Inner {
    fn drop(&mut self) {
        unsafe {
            if let Some(h) = self.hpc.get_mut().ok().and_then(|o| o.take()) {
                ClosePseudoConsole(h);
            }
            CloseHandle(self.input_w);
            CloseHandle(self.output_r);
            CloseHandle(self.thread);
            CloseHandle(self.process);
        }
    }
}

/// A command running inside a pseudo console. Cheap to clone (shared handle).
#[derive(Clone)]
pub struct Pty {
    inner: Arc<Inner>,
}

/// Blocking reader for the console output; ends (EOF) once the pseudo
/// console is closed.
pub struct PtyReader {
    inner: Arc<Inner>,
}

fn pipe() -> io::Result<(HANDLE, HANDLE)> {
    let (mut r, mut w): (HANDLE, HANDLE) = (0, 0);
    let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: std::ptr::null_mut(), bInheritHandle: 0 };
    if unsafe { CreatePipe(&mut r, &mut w, &sa, 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((r, w))
}

fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Quotes one argument for a Windows command line (CommandLineToArgvW rules).
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for ch in a.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Builds a command line from a program and its arguments.
pub fn command_line(program: &str, args: &[String]) -> Vec<String> {
    std::iter::once(program.to_string()).chain(args.iter().cloned()).collect()
}

fn env_block(overrides: &[(&str, &str)]) -> Vec<u16> {
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
        .filter(|(k, _)| !k.is_empty())
        .collect();
    for (k, v) in overrides {
        match vars.iter_mut().find(|(ek, _)| ek.eq_ignore_ascii_case(k)) {
            Some(e) => e.1 = v.to_string(),
            None => vars.push((k.to_string(), v.to_string())),
        }
    }
    vars.sort_by_key(|(k, _)| k.to_uppercase());
    let mut block = Vec::new();
    for (k, v) in vars {
        block.extend(std::ffi::OsStr::new(&format!("{k}={v}")).encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

impl Pty {
    /// Starts `cmdline` in a new pseudo console of `cols` x `rows`.
    pub fn spawn(argv: &[String], cols: u16, rows: u16, cwd: Option<&Path>, env: &[(&str, &str)]) -> io::Result<Pty> {
        unsafe {
            let (in_r, in_w) = pipe()?;
            let (out_r, out_w) = match pipe() {
                Ok(p) => p,
                Err(e) => {
                    CloseHandle(in_r);
                    CloseHandle(in_w);
                    return Err(e);
                }
            };
            let mut hpc: HPCON = 0;
            let size = COORD { X: cols.max(1) as i16, Y: rows.max(1) as i16 };
            let hr = CreatePseudoConsole(size, in_r, out_w, 0, &mut hpc);
            // The pseudo console holds its own copies of these ends.
            CloseHandle(in_r);
            CloseHandle(out_w);
            if hr < 0 {
                CloseHandle(in_w);
                CloseHandle(out_r);
                return Err(io::Error::other(format!("CreatePseudoConsole failed (0x{:08X}); Windows 10 1809 or newer is required", hr as u32)));
            }
            let fail = |e: io::Error| {
                ClosePseudoConsole(hpc);
                CloseHandle(in_w);
                CloseHandle(out_r);
                Err(e)
            };

            let mut attr_size = 0usize;
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut attr_size);
            let mut attr_buf = vec![0u64; attr_size.div_ceil(8)]; // pointer-aligned
            let attr_list = attr_buf.as_mut_ptr().cast();
            if InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) == 0 {
                return fail(io::Error::last_os_error());
            }
            if UpdateProcThreadAttribute(attr_list, 0, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, hpc as *const _, std::mem::size_of::<HPCON>(), std::ptr::null_mut(), std::ptr::null()) == 0 {
                let e = io::Error::last_os_error();
                DeleteProcThreadAttributeList(attr_list);
                return fail(e);
            }

            let mut si: STARTUPINFOEXW = std::mem::zeroed();
            si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            si.lpAttributeList = attr_list;
            // Don't let the child pick up our (possibly redirected) std handles.
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            si.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
            si.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
            si.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
            let mut cmd = wide(&argv.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" "));
            let cwd_w = cwd.map(|p| wide(&p.to_string_lossy()));
            let env_w = env_block(env);
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let ok = CreateProcessW(
                std::ptr::null(),
                cmd.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                env_w.as_ptr().cast(),
                cwd_w.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
                &si.StartupInfo,
                &mut pi,
            );
            let err = io::Error::last_os_error();
            DeleteProcThreadAttributeList(attr_list);
            if ok == 0 {
                return fail(err);
            }
            Ok(Pty { inner: Arc::new(Inner { hpc: Mutex::new(Some(hpc)), input_w: in_w, output_r: out_r, process: pi.hProcess, thread: pi.hThread }) })
        }
    }

    pub fn reader(&self) -> PtyReader {
        PtyReader { inner: self.inner.clone() }
    }

    /// Sends bytes to the program's input.
    pub fn write_all(&self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let mut n = 0u32;
            let ok = unsafe { WriteFile(self.inner.input_w, data.as_ptr().cast(), data.len() as u32, &mut n, std::ptr::null_mut()) };
            if ok == 0 || n == 0 {
                return Err(io::Error::last_os_error());
            }
            data = &data[n as usize..];
        }
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let g = self.inner.hpc.lock().unwrap_or_else(|e| e.into_inner());
        match *g {
            Some(h) => {
                let hr = unsafe { ResizePseudoConsole(h, COORD { X: cols.max(1) as i16, Y: rows.max(1) as i16 }) };
                if hr < 0 {
                    Err(io::Error::other(format!("ResizePseudoConsole failed (0x{:08X})", hr as u32)))
                } else {
                    Ok(())
                }
            }
            None => Err(io::Error::other("pseudo console closed")),
        }
    }

    /// Exit code if the process has ended.
    pub fn try_exit_code(&self) -> Option<u32> {
        let mut code = 0u32;
        let ok = unsafe { GetExitCodeProcess(self.inner.process, &mut code) };
        (ok != 0 && code != STILL_ACTIVE).then_some(code)
    }

    /// Blocks until the process ends; returns its exit code.
    pub fn wait(&self) -> u32 {
        unsafe {
            if WaitForSingleObject(self.inner.process, INFINITE) != WAIT_OBJECT_0 {
                return u32::MAX;
            }
        }
        self.try_exit_code().unwrap_or(u32::MAX)
    }

    pub fn kill(&self) {
        unsafe {
            TerminateProcess(self.inner.process, 1);
        }
    }

    /// Closes the pseudo console (ends the output stream once drained).
    /// Keep a reader running while calling this.
    pub fn close(&self) {
        let h = self.inner.hpc.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = h {
            unsafe {
                ClosePseudoConsole(h);
            }
        }
    }
}

impl io::Read for PtyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut n = 0u32;
        let ok = unsafe { ReadFile(self.inner.output_r, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n, std::ptr::null_mut()) };
        if ok == 0 {
            // Broken pipe = the pseudo console went away: plain EOF.
            return Ok(0);
        }
        Ok(n as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{Duration, Instant};

    /// Runs a command to completion in a pseudo console, feeding a vt100 parser.
    fn argv(cmdline: &str) -> Vec<String> {
        cmdline.split(' ').map(String::from).collect()
    }

    fn run(cmdline: &[String], cols: u16, rows: u16) -> (String, u32) {
        let pty = Pty::spawn(cmdline, cols, rows, None, &[("TERM", "xterm-256color")]).expect("spawn");
        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows.try_into().unwrap(), cols.try_into().unwrap(), 100)));
        let mut rd = pty.reader();
        let p2 = parser.clone();
        let t = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = rd.read(&mut buf) {
                if n == 0 {
                    break;
                }
                p2.lock().unwrap().process(&buf[..n]);
            }
        });
        let w = pty.clone();
        let waiter = std::thread::spawn(move || {
            let c = w.wait();
            w.close();
            c
        });
        let code = waiter.join().unwrap();
        t.join().unwrap();
        let text = parser.lock().unwrap().screen().contents();
        (text, code)
    }

    #[test]
    fn echo_hello() {
        let (text, code) = run(&argv("cmd.exe /c echo hello"), 80, 24);
        assert!(text.contains("hello"), "screen was: {text:?}");
        assert_eq!(code, 0);
    }

    #[test]
    fn exit_code_propagates() {
        let (_, code) = run(&argv("cmd.exe /c exit 7"), 80, 24);
        assert_eq!(code, 7);
    }

    #[test]
    fn resize_and_input() {
        // A short, fixed folder: a long prompt would wrap the text looked for.
        let root = crate::winsec::system32();
        let pty = Pty::spawn(&argv("cmd.exe /q"), 80, 24, root.ancestors().last(), &[]).expect("spawn");
        let parser = Arc::new(Mutex::new(vt100::Parser::new(24.try_into().unwrap(), 80.try_into().unwrap(), 100)));
        let mut rd = pty.reader();
        let p2 = parser.clone();
        let t = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = rd.read(&mut buf) {
                if n == 0 {
                    break;
                }
                p2.lock().unwrap().process(&buf[..n]);
            }
        });
        pty.resize(100, 30).unwrap();
        pty.resize(40, 10).unwrap();
        pty.write_all(b"echo typed_ok\r").unwrap();
        let start = Instant::now();
        loop {
            if parser.lock().unwrap().screen().contents().matches("typed_ok").count() >= 2 {
                break; // echoed command line + its output
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no echo: {:?}", parser.lock().unwrap().screen().contents());
            std::thread::sleep(Duration::from_millis(50));
        }
        pty.write_all(b"exit\r").unwrap();
        let code = pty.wait();
        pty.close();
        t.join().unwrap();
        assert_eq!(code, 0);
    }

    #[test]
    fn kill_and_close_do_not_hang() {
        let pty = Pty::spawn(&argv("ping -n 30 127.0.0.1"), 80, 24, None, &[]).expect("spawn");
        let mut rd = pty.reader();
        let t = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while matches!(rd.read(&mut buf), Ok(n) if n > 0) {}
        });
        std::thread::sleep(Duration::from_millis(300));
        pty.kill();
        pty.close();
        t.join().unwrap();
        assert!(pty.try_exit_code().is_some());
    }

    /// Closing a tab must also end what ssh started (jump host, proxy command).
    #[test]
    fn kill_and_close_end_grandchildren() {
        let dir = std::env::temp_dir().join(format!("rr-orphan-{}", crate::store::new_id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("child.cmd"), "@echo off\r\necho up>up.txt\r\nping -n 4 127.0.0.1 >nul\r\necho x>late.txt\r\n").unwrap();
        std::fs::write(dir.join("parent.cmd"), "@echo off\r\ncmd /c .\\child.cmd\r\n").unwrap();
        let pty = Pty::spawn(&argv("cmd.exe /d /c .\\parent.cmd"), 80, 24, Some(&dir), &[]).expect("spawn");
        let mut rd = pty.reader();
        let t = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while matches!(rd.read(&mut buf), Ok(n) if n > 0) {}
        });
        let start = Instant::now();
        while !dir.join("up.txt").exists() {
            assert!(start.elapsed() < Duration::from_secs(10), "grandchild did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        pty.kill();
        pty.close();
        t.join().unwrap();
        std::thread::sleep(Duration::from_secs(5));
        let survived = dir.join("late.txt").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!survived, "the grandchild kept running");
    }

    #[test]
    fn ssh_unreachable_exits_255() {
        let Some(ssh) = crate::launch::find_ssh() else { return };
        let line = command_line(&ssh.to_string_lossy(), &["-o".into(), "ConnectTimeout=3".into(), "test@10.255.255.1".into()]);
        let (text, code) = run(&line, 100, 24);
        assert_eq!(code, 255, "screen was: {text:?}");
        assert!(text.to_lowercase().contains("timed out") || text.to_lowercase().contains("unreachable") || text.contains("10.255.255.1"), "screen was: {text:?}");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_arg("abc"), "abc");
        assert_eq!(quote_arg("a b"), "\"a b\"");
        assert_eq!(quote_arg("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_arg("C:\\x y\\"), "\"C:\\x y\\\\\"");
        assert_eq!(quote_arg(""), "\"\"");
    }
}
