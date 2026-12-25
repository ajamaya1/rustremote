//! Forgetting the key (or certificate) a computer proved itself with, so that
//! the next connection asks about it as if it were the first.

use crate::audit;
use crate::launch;
use crate::store::{Protocol, RdpEngine, Session, Settings};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Can a key be remembered for this kind of session, and removed from here?
pub fn can_forget(s: &Session, settings: &Settings) -> bool {
    match s.protocol {
        Protocol::Ssh => true,
        // FreeRDP keeps a list of its own.
        Protocol::Rdp => !cfg!(windows) || settings.rdp_engine != RdpEngine::FreeRdp,
        Protocol::Vnc | Protocol::CloudPc => false,
    }
}

/// Forgets the key of a session's computer. False: none was remembered.
pub fn forget(s: &Session) -> Result<bool> {
    let known = match s.protocol {
        Protocol::Ssh => forget_ssh(s)?,
        Protocol::Rdp => forget_rdp(s)?,
        Protocol::Vnc | Protocol::CloudPc => false,
    };
    if known {
        audit::log("server.forgotten", &format!("session={} protocol={}", s.id, s.protocol.label()));
    }
    Ok(known)
}

/// ssh says itself under which name and in which files it keeps a key, as the
/// user's own ssh settings can change both.
fn forget_ssh(s: &Session) -> Result<bool> {
    let ssh = launch::find_ssh().context("ssh wasn't found on this computer.")?;
    let mut args = launch::ssh_args(s, &launch::ResolvedCreds { username: s.username.trim().into(), domain: String::new(), password: String::new() });
    let kept = Kept::ask(&ssh, &args)?;
    let mut known = kept.forget(&ssh)?;
    // The key that changed may be the jump host's.
    let config = launch::take_config(&mut args, 0);
    for jump in kept.jumps {
        let to = if jump.starts_with("ssh://") { jump } else { format!("ssh://{jump}") };
        let own = config.iter().flat_map(|f| ["-F".to_string(), f.clone()]);
        let args: Vec<String> = own.chain(["--".to_string(), to]).collect();
        known |= Kept::ask(&ssh, &args)?.forget(&ssh)?;
    }
    Ok(known)
}

/// Where ssh keeps the key of one computer.
#[derive(Debug, Default, PartialEq)]
struct Kept {
    name: String,
    files: Vec<PathBuf>,
    jumps: Vec<String>,
}

impl Kept {
    fn ask(ssh: &Path, args: &[String]) -> Result<Self> {
        // "-G" only prints the settings; nothing is connected.
        let out = quiet(ssh).arg("-G").args(args).output().context("ssh didn't start.")?;
        if !out.status.success() {
            bail!("ssh doesn't accept this session's settings: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(Self::read(&String::from_utf8_lossy(&out.stdout)))
    }

    fn read(settings: &str) -> Self {
        let get = |key: &str| settings.lines().find_map(|l| l.trim().split_once(' ').filter(|(k, _)| k.eq_ignore_ascii_case(key))).map(|(_, v)| v.trim());
        let host = get("hostname").unwrap_or_default().to_lowercase();
        let name = match (get("hostkeyalias").filter(|a| *a != "none"), get("port").unwrap_or("22")) {
            (Some(alias), _) => alias.to_lowercase(),
            (None, "22") => host,
            (None, port) => format!("[{host}]:{port}"),
        };
        let jumps = get("proxyjump").filter(|j| *j != "none").map(|j| j.split(',').map(|j| j.trim().to_string()).collect()).unwrap_or_default();
        Self { name, files: files(get("userknownhostsfile").unwrap_or_default()), jumps }
    }

    fn forget(&self, ssh: &Path) -> Result<bool> {
        if self.name.is_empty() || self.name.starts_with('-') {
            bail!("The host name isn't valid.");
        }
        let keygen = ssh.with_file_name(if cfg!(windows) { "ssh-keygen.exe" } else { "ssh-keygen" });
        let mut known = false;
        for f in &self.files {
            if !quiet(&keygen).arg("-F").arg(&self.name).arg("-f").arg(f).output().context("ssh-keygen didn't start.")?.status.success() {
                continue; // not in this file
            }
            let out = quiet(&keygen).arg("-R").arg(&self.name).arg("-f").arg(f).output()?;
            if !out.status.success() {
                bail!("The key couldn't be removed from {}: {}", f.display(), String::from_utf8_lossy(&out.stderr).trim());
            }
            known = true;
        }
        Ok(known)
    }
}

fn quiet(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    launch::no_console(&mut c);
    c.stdin(Stdio::null());
    c
}

/// The files of a list without quotes, in which a name may have spaces. Only
/// those that exist.
fn files(list: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut name = String::new();
    for word in list.split(' ') {
        if !name.is_empty() {
            name.push(' ');
        }
        name.push_str(word);
        let path = match (name.strip_prefix("~/"), home()) {
            (Some(rest), Some(home)) => home.join(rest),
            _ => PathBuf::from(&name),
        };
        if path.is_file() {
            found.push(path);
            name.clear();
        } else if name.ends_with("known_hosts") {
            name.clear(); // the usual one, which isn't there yet
        }
    }
    found
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

#[cfg(not(windows))]
fn forget_rdp(s: &Session) -> Result<bool> {
    crate::rdp_embed::forget_certificate(&crate::store::data_dir(), s.host.trim(), s.port)
}

/// Microsoft's Remote Desktop keeps it in the registry, for the whole account.
#[cfg(windows)]
fn forget_rdp(s: &Session) -> Result<bool> {
    let host = s.host.trim();
    let mut known = false;
    for name in [host.to_string(), format!("{host}:{}", s.port)] {
        known |= forget_value(&format!("Software\\Microsoft\\Terminal Server Client\\Servers\\{name}"), "CertHash")?;
    }
    Ok(known)
}

/// Removes a value of the user's registry. False: it wasn't there.
#[cfg(windows)]
fn forget_value(key: &str, value: &str) -> Result<bool> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, HKEY_CURRENT_USER};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, value) = (wide(key), wide(value));
    // SAFETY: both texts end with a zero and live during the call.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) } {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        e => bail!("Windows didn't let the key be removed: {}", std::io::Error::from_raw_os_error(e as i32)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_ssh_uses() {
        let read = |t: &str| Kept::read(t).name;
        assert_eq!(read("hostname Box.example.com\nport 22\nproxyjump none"), "box.example.com");
        assert_eq!(read("hostname fe80::1\nport 2222"), "[fe80::1]:2222");
        assert_eq!(read("hostname box\nport 2222\nhostkeyalias Lab"), "lab");
        assert_eq!(Kept::read("hostname b\nproxyjump me@a:2222,c").jumps, ["me@a:2222", "c"]);
    }

    /// With the real ssh, in a file of its own.
    #[test]
    fn only_this_computers_key_is_forgotten() {
        if launch::find_ssh().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rr-known-{}", crate::store::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("known_hosts");
        const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";
        std::fs::write(&file, format!("box.example.com {KEY}\n[box.example.com]:2222 {KEY}\nother.example.com {KEY}\n")).unwrap();
        let mut s = Session { protocol: Protocol::Ssh, host: "Box.example.com".into(), port: 2222, ..Default::default() };
        s.ssh.extra_args = format!("-F none -o UserKnownHostsFile={}", file.display().to_string().replace('\\', "/"));
        assert!(forget_ssh(&s).unwrap());
        let left = std::fs::read_to_string(&file).unwrap();
        assert!(!left.contains(":2222") && left.contains("box.example.com ") && left.contains("other.example.com"), "{left}");
        assert!(!forget_ssh(&s).unwrap(), "it is gone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_list_of_files_with_spaces() {
        let dir = std::env::temp_dir().join(format!("rr known {}", crate::store::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a b"), dir.join("known_hosts"));
        std::fs::write(&a, "").unwrap();
        assert_eq!(files(&format!("{} {}", b.display(), a.display())), std::slice::from_ref(&a));
        std::fs::write(&b, "").unwrap();
        assert_eq!(files(&format!("{} {}", b.display(), a.display())), [b, a]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_value_that_is_not_there_is_no_error() {
        assert!(!forget_value(&format!("Software\\rustremote-test-{}", crate::store::new_id()), "CertHash").unwrap());
    }
}
