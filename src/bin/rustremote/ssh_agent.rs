//! Hands a key from the vault to ssh without writing it to disk: a private ssh
//! agent for one session, which ssh asks for signatures. The key stays in this
//! process and is gone when the session ends.
//!
//! Only this user can reach the agent, and it only signs logins with the
//! session's user name (`rustremote::ssh_key::Offer`). It is never the one
//! passed on to a server ("Forward ssh-agent"): that stays your own.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use rustremote::ssh_key::{Offer, Refused, MAX_MESSAGE};
use zeroize::Zeroizing;

use crate::secrets;
use crate::store::Session;

pub struct Agent {
    /// The pipe or socket, as this system names it.
    at: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        sys::wake(&self.at);
    }
}

impl Agent {
    pub fn start(offer: Offer) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let at = sys::listen(Arc::new(offer), stop.clone()).context("The key in the vault couldn't be handed to ssh")?;
        Ok(Self { at, stop })
    }

    /// Has the ssh with these arguments use this agent's key, and no others.
    /// For ssh the first value of an option counts, so they go in front.
    pub fn fit(&self, args: &mut Vec<String>) {
        let own = std::env::var("SSH_AUTH_SOCK").ok().filter(|p| !p.is_empty()).or_else(|| cfg!(windows).then(|| "//./pipe/openssh-ssh-agent".into()));
        let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
        let forward = args[..end].iter().any(|a| a == "-A");
        let mut n = 0;
        args.retain(|a| {
            n += 1;
            n > end || a != "-A"
        });
        let options = [
            format!("IdentityAgent={}", sys::option(&self.at.to_string_lossy())),
            "IdentityFile=none".into(),
            "IdentitiesOnly=no".into(),
            format!("ForwardAgent={}", own.filter(|_| forward).map_or("no".into(), |p| sys::option(&p))),
        ];
        args.splice(0..0, options.into_iter().flat_map(|o| ["-o".to_string(), o]));
    }
}

/// The agent for a session with a key in the vault. A key file named in the
/// session comes first.
pub fn for_session(s: &Session, user: &str) -> Result<Option<Agent>> {
    if !s.ssh.identity_file.trim().is_empty() {
        return Ok(None);
    }
    let Some(key) = secrets::ssh_key_for(s).and_then(|k| secrets::get(&k)).map(Zeroizing::new) else { return Ok(None) };
    let offer = Offer::new(&key, user, s.ssh.legacy_algorithms).map_err(|e| match e {
        Refused::Locked => anyhow!("The SSH key in the vault still has a passphrase. Remove it from the session or login, then add it again."),
        e => anyhow!("The SSH key in the vault can't be used. {e}"),
    })?;
    Agent::start(offer).map(Some)
}

fn serve(mut s: impl Read + Write, offer: &Offer, stop: &AtomicBool) {
    loop {
        let mut len = [0; 4];
        if s.read_exact(&mut len).is_err() {
            return;
        }
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 || len > MAX_MESSAGE {
            return;
        }
        let mut message = vec![0; len];
        if s.read_exact(&mut message).is_err() || stop.load(Ordering::SeqCst) {
            return;
        }
        let answer = offer.answer(&message);
        let mut all = (answer.len() as u32).to_be_bytes().to_vec();
        all.extend(answer);
        if s.write_all(&all).and_then(|()| s.flush()).is_err() {
            return;
        }
    }
}

#[cfg(windows)]
mod sys {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{GetLastError, LocalFree, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};

    use super::{serve, Offer};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// ssh takes `\` for the start of something else.
    pub fn option(path: &str) -> String {
        path.replace('\\', "/")
    }

    /// A place for one caller. Only this user (and Windows itself) can call.
    fn place(name: &str, first: bool) -> io::Result<File> {
        let sid = crate::winsec::user_sid().ok_or_else(|| io::Error::other("no user"))?;
        let sddl = wide(&format!("D:P(A;;GA;;;SY)(A;;GA;;;{sid})"));
        // SAFETY: terminated strings; `sd` is freed after its last use; the
        // handle is checked and has one owner.
        unsafe {
            let mut sd = std::ptr::null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), 1, &mut sd, std::ptr::null_mut()) == 0 {
                return Err(io::Error::last_os_error());
            }
            let sa = SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd, bInheritHandle: 0 };
            let open = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
            let h = CreateNamedPipeW(wide(name).as_ptr(), open, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 8, 4096, 4096, 0, &sa);
            let e = io::Error::last_os_error();
            LocalFree(sd.cast());
            if h == INVALID_HANDLE_VALUE { Err(e) } else { Ok(File::from_raw_handle(h as _)) }
        }
    }

    pub fn listen(offer: Arc<Offer>, stop: Arc<AtomicBool>) -> io::Result<PathBuf> {
        let name = format!(r"\\.\pipe\rustremote-{}{}", crate::store::new_id(), crate::store::new_id());
        let mut next = place(&name, true)?;
        let at = PathBuf::from(&name);
        std::thread::spawn(move || loop {
            // SAFETY: an open pipe, used by this thread only.
            let called = unsafe { ConnectNamedPipe(next.as_raw_handle() as _, std::ptr::null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED };
            if stop.load(Ordering::SeqCst) {
                return;
            }
            // The next place before this caller is served: there is always one.
            let fresh = loop {
                match place(&name, false) {
                    Ok(p) => break p,
                    // All taken: wait until a caller leaves.
                    Err(_) if !stop.load(Ordering::SeqCst) => std::thread::sleep(Duration::from_millis(100)),
                    Err(_) => return,
                }
            };
            let caller = std::mem::replace(&mut next, fresh);
            if called {
                let (offer, stop) = (offer.clone(), stop.clone());
                std::thread::spawn(move || serve(caller, &offer, &stop));
            }
        });
        Ok(at)
    }

    pub fn wake(at: &Path) {
        let _ = File::options().read(true).write(true).open(at);
    }
}

#[cfg(not(windows))]
mod sys {
    use std::io;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use super::{serve, Offer};

    pub fn option(path: &str) -> String {
        if path.contains(' ') { format!("\"{path}\"") } else { path.to_string() }
    }

    pub fn listen(offer: Arc<Offer>, stop: Arc<AtomicBool>) -> io::Result<PathBuf> {
        // A folder only this user can enter.
        let dir = crate::launch::ssh_temp_dir();
        std::fs::create_dir_all(&dir)?;
        if !crate::winsec::make_private(&dir) {
            return Err(io::Error::other("the temporary folder can't be made private"));
        }
        let at = dir.join(format!("ssh-{}.sock", crate::store::new_id()));
        let l = UnixListener::bind(&at)?;
        std::thread::spawn(move || {
            for c in l.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(c) = c else { continue };
                let (offer, stop) = (offer.clone(), stop.clone());
                std::thread::spawn(move || serve(c, &offer, &stop));
            }
        });
        Ok(at)
    }

    pub fn wake(at: &Path) {
        let _ = UnixStream::connect(at);
        let _ = std::fs::remove_file(at);
    }
}

#[cfg(test)]
#[path = "ssh_agent_tests.rs"]
mod tests;
