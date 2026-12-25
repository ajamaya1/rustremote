//! Starts a password manager's own program and reads its answer: no window, no
//! input, a fixed set of environment variables, and it ends when it takes too
//! long or says too much.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use zeroize::Zeroizing;

use super::{Problem, Result, Stop};

pub struct Answer {
    pub ok: bool,
    pub out: Zeroizing<Vec<u8>>,
    /// What it complained about; for choosing a message, not for showing.
    pub err: String,
}

/// What a program needs to find its settings and the person's folders.
/// Everything else stays here: a variable could point it to another server,
/// make it write a log, or hold somebody's token.
const PASSED: &[&str] = if cfg!(windows) {
    &["SystemRoot", "SystemDrive", "windir", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "APPDATA", "LOCALAPPDATA", "ProgramData", "ProgramFiles", "TEMP", "TMP", "USERNAME", "USERDOMAIN", "COMPUTERNAME"]
} else {
    &["HOME", "USER", "LOGNAME", "TMPDIR", "LANG"]
};

fn system_folder() -> (String, String) {
    if cfg!(windows) {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        (format!("{root}\\System32"), format!("{root}\\System32"))
    } else {
        ("/".into(), "/usr/bin:/bin:/usr/sbin:/sbin".into())
    }
}

pub fn command(program: &Path) -> Command {
    let mut c = Command::new(program);
    let (folder, path) = system_folder();
    c.env_clear().envs(PASSED.iter().filter_map(|n| Some((n, std::env::var_os(n)?)))).env("PATH", path).current_dir(folder);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Reads up to `limit` bytes on a thread. Room is set aside first, so that no
/// copies of a password are left behind by growing.
fn reader(mut from: impl Read + Send + 'static, room: usize, limit: usize) -> mpsc::Receiver<Option<Zeroizing<Vec<u8>>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Zeroizing::new(Vec::with_capacity(room));
        let mut part = Zeroizing::new([0u8; 8192]);
        let r = loop {
            match from.read(&mut part[..]) {
                Ok(0) | Err(_) => break Some(out),
                Ok(n) if out.len() + n > limit => break None,
                Ok(n) => out.extend_from_slice(&part[..n]),
            }
        };
        let _ = tx.send(r);
    });
    rx
}

/// Ends the program whatever happens.
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs it to its end. `limit`: the most it may answer, in bytes.
pub fn run(mut c: Command, limit: usize, stop: &Stop) -> Result<Answer> {
    let broken = |_| Problem::Other("The password manager's program couldn't be started.".into());
    let mut p = Running(c.spawn().map_err(broken)?);
    let out = reader(p.0.stdout.take().expect("piped"), limit.min(256 << 10), limit);
    let err = reader(p.0.stderr.take().expect("piped"), 4096, 64 << 10);
    let mut said = None;
    let status = loop {
        stop.check()?;
        if said.is_none() {
            said = out.try_recv().ok();
        }
        if matches!(said, Some(None)) {
            return Err(Problem::Other("The password manager's answer was too long.".into()));
        }
        if let Some(s) = p.0.try_wait().map_err(broken)? {
            break s;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    // A helper it left running could keep the pipe open.
    let rest = |rx: &mpsc::Receiver<_>| rx.recv_timeout(Duration::from_secs(2)).ok().flatten();
    let out = said.flatten().or_else(|| rest(&out)).ok_or_else(|| Problem::Other("The password manager's answer was cut off.".into()))?;
    let err = rest(&err).map(|e: Zeroizing<Vec<u8>>| String::from_utf8_lossy(&e).into_owned()).unwrap_or_default();
    Ok(Answer { ok: status.success(), out, err })
}
