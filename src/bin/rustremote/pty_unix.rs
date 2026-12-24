//! Pseudo terminal for macOS (and other Unix systems). Same interface as the
//! Windows version in conpty.rs.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

struct Inner {
    master: OwnedFd,
    /// The program's side, kept open: macOS may drop unread output when the
    /// last user of a terminal closes it.
    _slave: OwnedFd,
    pid: libc::pid_t,
    exit: Mutex<Option<u32>>,
    exited: Condvar,
    closed: AtomicBool,
}

/// A command running inside a pseudo terminal. Cheap to clone (shared handle).
#[derive(Clone)]
pub struct Pty {
    inner: Arc<Inner>,
}

/// Blocking reader for the terminal output; ends (EOF) once the program is
/// gone or the terminal has been closed.
pub struct PtyReader {
    inner: Arc<Inner>,
}

fn check(r: libc::c_int) -> io::Result<libc::c_int> {
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r)
    }
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize { ws_row: rows.max(1), ws_col: cols.max(1), ws_xpixel: 0, ws_ypixel: 0 }
}

/// Opens a new terminal: our side and the program's side.
fn open_pair(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut m, mut s) = (-1, -1);
    let mut ws = winsize(cols, rows);
    let mut tries = 0;
    loop {
        // SAFETY: openpty fills in two descriptors that we own from here on.
        let r = unsafe { check(libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null_mut(), &mut ws)) };
        match r {
            // SAFETY: both were just opened and belong to nobody else.
            Ok(_) => return Ok(unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) }),
            // While another terminal is closing, macOS can return a negative,
            // kernel-internal code that means "try again".
            Err(e) if e.raw_os_error().is_some_and(|c| c < 0) && tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => return Err(e),
        }
    }
}

/// The program followed by its arguments. No shell is involved, so nothing in
/// them can be taken for a command.
pub fn command_line(program: &str, args: &[String]) -> Vec<String> {
    std::iter::once(program.to_string()).chain(args.iter().cloned()).collect()
}

/// macOS kills a new process before it runs if it is forked while another
/// thread is just setting up the system's notification library (which Touch ID
/// and the window toolkit use). So have that finished first.
#[cfg(target_os = "macos")]
fn prepare_fork() {
    extern "C" {
        fn notify_register_check(name: *const libc::c_char, token: *mut libc::c_int) -> u32;
        fn notify_cancel(token: libc::c_int) -> u32;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut token = 0;
        // SAFETY: a constant, terminated name; the token is only used on success.
        unsafe {
            if notify_register_check(c"rustremote.prepare".as_ptr(), &mut token) == 0 {
                notify_cancel(token);
            }
        }
    });
}
#[cfg(not(target_os = "macos"))]
fn prepare_fork() {}

impl Pty {
    /// Starts `argv` in a new pseudo terminal of `cols` x `rows`.
    pub fn spawn(argv: &[String], cols: u16, rows: u16, cwd: Option<&Path>, env: &[(&str, &str)]) -> io::Result<Pty> {
        let (program, args) = argv.split_first().ok_or_else(|| io::Error::other("nothing to run"))?;
        let (master, slave) = open_pair(cols, rows)?;
        for fd in [&master, &slave] {
            // SAFETY: plain fcntl on descriptors we own. Other programs we start must not inherit them.
            check(unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
        }
        let mut cmd = Command::new(program);
        cmd.args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::from(slave.try_clone()?))
            .stdout(Stdio::from(slave.try_clone()?))
            .stderr(Stdio::from(slave.try_clone()?));
        if let Some(d) = cwd {
            cmd.current_dir(d);
        }
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                // Undo what this app may have inherited, e.g. an ignored Ctrl+C.
                for sig in [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM, libc::SIGTSTP, libc::SIGTTIN, libc::SIGTTOU, libc::SIGCHLD] {
                    libc::signal(sig, libc::SIG_DFL);
                }
                let mut none: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut none);
                libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
                check(libc::setsid())?;
                check(libc::ioctl(0, libc::TIOCSCTTY as _, 0))?;
                Ok(())
            });
        }
        prepare_fork();
        let mut child = cmd.spawn()?;
        drop(cmd); // closes our copies of the program's side
        let pid = child.id() as libc::pid_t;
        let inner = Arc::new(Inner { master, _slave: slave, pid, exit: Mutex::new(None), exited: Condvar::new(), closed: AtomicBool::new(false) });
        let i2 = inner.clone();
        std::thread::spawn(move || {
            // Wait without collecting the process, so `kill` (which holds the
            // same lock) can never hit an unrelated process with a reused id.
            // SAFETY: waitid writes only to `info`.
            unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                while libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) != 0
                    && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                {}
            }
            let mut g = i2.exit.lock().unwrap_or_else(|e| e.into_inner());
            let code = match child.wait() {
                Ok(st) => st.code().map(|c| c as u32).unwrap_or_else(|| 128 + st.signal().unwrap_or(0) as u32),
                Err(_) => u32::MAX,
            };
            *g = Some(code);
            i2.exited.notify_all();
        });
        Ok(Pty { inner })
    }

    pub fn reader(&self) -> PtyReader {
        PtyReader { inner: self.inner.clone() }
    }

    /// Sends bytes to the program's input.
    pub fn write_all(&self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            if self.inner.closed.load(Ordering::Acquire) {
                return Err(io::Error::other("terminal closed"));
            }
            // Wait for room first: a program that stopped reading must not block us for good.
            let mut p = libc::pollfd { fd: self.inner.master.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
            // SAFETY: one valid pollfd; the write stays inside `data`.
            let n = unsafe {
                if libc::poll(&mut p, 1, 200) <= 0 {
                    continue;
                }
                libc::write(p.fd, data.as_ptr().cast(), data.len().min(512))
            };
            if n > 0 {
                data = &data[n as usize..];
            } else {
                let e = io::Error::last_os_error();
                if n == 0 || !matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let ws = winsize(cols, rows);
        // SAFETY: TIOCSWINSZ reads one winsize.
        check(unsafe { libc::ioctl(self.inner.master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) }).map(|_| ())
    }

    /// Exit code if the process has ended.
    #[allow(dead_code)]
    pub fn try_exit_code(&self) -> Option<u32> {
        *self.inner.exit.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Blocks until the process ends; returns its exit code (128 + signal if it was killed).
    pub fn wait(&self) -> u32 {
        let mut g = self.inner.exit.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(c) = *g {
                return c;
            }
            g = self.inner.exited.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub fn kill(&self) {
        let g = self.inner.exit.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            // SAFETY: the process is ours and not collected yet (we hold the lock).
            // It leads its own session, so the negative id reaches its children.
            unsafe {
                // SIGKILL too: a helper that ignores the hang-up (a proxy
                // command) would otherwise stay behind, unlike on Windows.
                libc::kill(-self.inner.pid, libc::SIGHUP);
                libc::kill(-self.inner.pid, libc::SIGKILL);
                libc::kill(self.inner.pid, libc::SIGKILL);
            }
        }
    }

    /// Ends the output stream once what is already there has been read.
    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
    }
}

impl io::Read for PtyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let closed = self.inner.closed.load(Ordering::Acquire);
            let mut p = libc::pollfd { fd: self.inner.master.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd; the read stays inside `buf`.
            let n = unsafe {
                match libc::poll(&mut p, 1, if closed { 0 } else { 100 }) {
                    0 if closed => return Ok(0),
                    0 => continue,
                    _ => libc::read(p.fd, buf.as_mut_ptr().cast(), buf.len()),
                }
            };
            if n > 0 {
                return Ok(n as usize);
            }
            // Nothing there, or an error. That is the end only once the program
            // has ended: macOS also reports it while the program is starting.
            if closed {
                return Ok(0);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{Duration, Instant};

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    fn collect(pty: &Pty) -> Arc<Mutex<Vec<u8>>> {
        let out = Arc::new(Mutex::new(Vec::new()));
        let (o2, mut rd) = (out.clone(), pty.reader());
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = rd.read(&mut buf) {
                if n == 0 {
                    break;
                }
                o2.lock().unwrap().extend_from_slice(&buf[..n]);
            }
        });
        out
    }
    fn text(o: &Mutex<Vec<u8>>) -> String {
        String::from_utf8_lossy(&o.lock().unwrap()).into_owned()
    }
    fn until(o: &Mutex<Vec<u8>>, want: &str) {
        let t = Instant::now();
        while !text(o).contains(want) {
            assert!(t.elapsed() < Duration::from_secs(10), "no {want:?} in {:?}", text(o));
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn output_exit_code_and_real_terminal() {
        let p = Pty::spawn(&argv(&["/bin/sh", "-c", "tty; stty size; echo \"[$X]\"; exit 7"]), 91, 33, None, &[("X", "a b")]).unwrap();
        let o = collect(&p);
        assert_eq!(p.wait(), 7);
        until(&o, "[a b]");
        let t = text(&o);
        assert!(t.contains("/dev/tty") && t.contains("33 91"), "{t:?}");
        assert_eq!(p.try_exit_code(), Some(7));
    }

    #[test]
    fn input_resize_and_ctrl_c() {
        let p = Pty::spawn(&argv(&["/bin/sh"]), 80, 24, None, &[("PS1", "$ ")]).unwrap();
        let o = collect(&p);
        p.resize(100, 30).unwrap();
        p.write_all(b"stty size\r").unwrap();
        until(&o, "30 100");
        p.write_all(b"sleep 30\r").unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        let t = Instant::now();
        p.write_all(b"\x03").unwrap();
        // The interrupt throws away typed-ahead input: wait for the prompt.
        while text(&o).matches("$ ").count() < 3 {
            assert!(t.elapsed() < Duration::from_secs(5), "Ctrl+C interrupts: {:?}", text(&o));
            std::thread::sleep(Duration::from_millis(20));
        }
        p.write_all(b"echo back$((1+1))\r").unwrap();
        until(&o, "back2");
        p.write_all(b"exit 3\r").unwrap();
        assert_eq!(p.wait(), 3);
    }

    #[test]
    fn kill_ends_children_and_close_never_hangs() {
        let p = Pty::spawn(&argv(&["/bin/sh", "-c", "sleep 60 & echo up; wait"]), 80, 24, None, &[]).unwrap();
        let o = collect(&p);
        until(&o, "up");
        let mut rd = p.reader();
        p.kill();
        assert!(p.wait() > 128);
        p.kill(); // harmless afterwards
        p.close();
        let t = Instant::now();
        let mut buf = [0u8; 64];
        while matches!(rd.read(&mut buf), Ok(n) if n > 0) {}
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn kill_and_close_end_grandchildren() {
        let dir = std::env::temp_dir().join(format!("rr-orphan-{}", crate::store::new_id()));
        std::fs::create_dir(&dir).unwrap();
        // The grandchild ignores the hang-up, as some proxy commands do.
        let script = "sh -c \"trap '' HUP; echo up > up.txt; sleep 3; echo x > late.txt\" & wait";
        let p = Pty::spawn(&argv(&["/bin/sh", "-c", script]), 80, 24, Some(&dir), &[]).unwrap();
        let _o = collect(&p);
        let t = Instant::now();
        while !dir.join("up.txt").exists() {
            assert!(t.elapsed() < Duration::from_secs(10), "grandchild did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        p.kill();
        p.close();
        std::thread::sleep(Duration::from_secs(5));
        let survived = dir.join("late.txt").exists();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!survived, "the grandchild kept running");
    }

    #[test]
    fn output_of_short_programs_is_complete() {
        let mut lost = Vec::new();
        for i in 0..60u64 {
            let p = Pty::spawn(&argv(&["/bin/echo", "short"]), 80, 24, None, &[]).unwrap();
            let p2 = p.clone();
            let w = std::thread::spawn(move || {
                p2.wait();
                p2.close();
            });
            std::thread::sleep(Duration::from_millis(i % 4 * 10));
            let mut out = Vec::new();
            p.reader().read_to_end(&mut out).unwrap();
            w.join().unwrap();
            if !String::from_utf8_lossy(&out).contains("short") {
                lost.push(i % 4 * 10);
            }
        }
        assert!(lost.is_empty(), "{} of 60 lost, read after ms: {lost:?}", lost.len());
    }

    #[test]
    fn missing_program_is_an_error() {
        assert!(Pty::spawn(&argv(&["/no/such/program"]), 80, 24, None, &[]).is_err());
    }
}
