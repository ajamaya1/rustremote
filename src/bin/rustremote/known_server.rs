//! "Forget this server's key": for a server that was set up again. The next
//! connection asks about the new key, as the first one did.
//!
//! Which servers are known stays on each device, and is never synced. A key
//! accepted on one device says nothing about who answers on the network of
//! another; and on a computer the list is ssh's own, shared with other programs.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use crate::launch::{self, ResolvedCreds};
use crate::store::{Protocol, Session};

/// Is there something to forget for this kind of session?
pub fn can_forget(s: &Session) -> bool {
    s.protocol == Protocol::Ssh || s.protocol == Protocol::Rdp && cfg!(not(windows))
}

/// Forgets the server's key. False if it wasn't known. ssh keeps the list as
/// it was beside it, with ".old" at the end.
pub fn forget(s: &Session) -> Result<bool> {
    let known = match s.protocol {
        Protocol::Ssh => forget_ssh(s)?,
        #[cfg(not(windows))]
        Protocol::Rdp => crate::rdp_embed::forget_pc(s)?,
        _ => false,
    };
    if known {
        crate::audit::log("server.forgotten", &format!("session={}", s.id));
    }
    Ok(known)
}

fn forget_ssh(s: &Session) -> Result<bool> {
    let ssh = launch::find_ssh().context(launch::NO_SSH)?;
    let none = ResolvedCreds { username: String::new(), domain: String::new(), password: String::new() };
    launch::validate(s, &none)?;
    // ~/.ssh/config can give the server another name or list: ask ssh. This
    // connects to nothing.
    let mut c = Command::new(&ssh);
    c.arg("-G").args(launch::ssh_args(s, &none)).stdin(Stdio::null());
    launch::no_console(&mut c);
    let out = c.output().context("starting ssh")?;
    if !out.status.success() {
        bail!("ssh can't read its settings: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let (name, lists) = looked_up(&String::from_utf8_lossy(&out.stdout), &s.host);
    let keygen = ssh.with_file_name(if cfg!(windows) { "ssh-keygen.exe" } else { "ssh-keygen" });
    let mut known = false;
    for f in lists.iter().filter(|f| f.is_file()) {
        let run = |what: &str| -> Result<bool> {
            let mut c = Command::new(&keygen);
            c.args([what, &name, "-f"]).arg(f).stdin(Stdio::null());
            launch::no_console(&mut c);
            Ok(c.output().context("starting ssh-keygen")?.status.success())
        };
        if run("-F")? {
            if !run("-R")? || run("-F")? {
                bail!("The list of known servers couldn't be changed: {}", f.display());
            }
            known = true;
        }
    }
    Ok(known)
}

/// From what `ssh -G` says: the server's name in the lists, and your lists.
fn looked_up(out: &str, host: &str) -> (String, Vec<PathBuf>) {
    let value = |key: &str| out.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')).map(str::trim).filter(|v| !v.is_empty());
    let name = match value("hostkeyalias").filter(|a| *a != "none") {
        Some(a) => a.to_string(),
        None => {
            let host = value("hostname").unwrap_or(host).to_lowercase();
            match value("port") {
                None | Some("22") => host,
                Some(p) => format!("[{host}]:{p}"),
            }
        }
    };
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let full = |f: &str| match (f.strip_prefix("~/"), &home) {
        (Some(rest), Some(h)) => h.join(rest),
        _ => PathBuf::from(f),
    };
    let all = value("userknownhostsfile").unwrap_or("");
    // Written without quotes, so a space may be part of a name.
    let lists = if Path::new(all).is_file() { vec![PathBuf::from(all)] } else { all.split_whitespace().map(full).collect() };
    (name, lists)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_name_and_the_lists() {
        let (n, l) = looked_up("host x\nhostname Real.Example\nport 2222\nuserknownhostsfile ~/.ssh/known_hosts /b\n", "x");
        assert_eq!((n.as_str(), l.len()), ("[real.example]:2222", 2));
        assert!(!l[0].starts_with("~") && l[0].ends_with(".ssh/known_hosts"));
        assert_eq!(looked_up("hostname h\nport 22\n", "x"), ("h".into(), vec![]));
        assert_eq!(looked_up("hostname h\nport 23\nhostkeyalias lab\n", "x").0, "lab");
        assert_eq!(looked_up("", "x").0, "x");
    }

    /// With ssh's own programs and a list in a temporary folder.
    #[test]
    fn forgets_one_server_and_keeps_the_others() {
        if launch::find_ssh().is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("rr-known-{}", crate::store::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let list = dir.join("known");
        let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8g";
        std::fs::write(&list, format!("one.example {key}\n[one.example]:2222 {key}\ntwo.example {key}\n")).unwrap();
        let mut s = Session { host: "ONE.example".into(), port: 2222, protocol: Protocol::Ssh, ..Default::default() };
        s.ssh.extra_args = format!("-F none -o UserKnownHostsFile={}", list.to_string_lossy().replace('\\', "/"));
        assert!(can_forget(&s) && forget_ssh(&s).unwrap());
        assert!(!forget_ssh(&s).unwrap(), "no longer known");
        let left = std::fs::read_to_string(&list).unwrap();
        assert_eq!(left.lines().map(|l| l.split(' ').next().unwrap()).collect::<Vec<_>>(), ["one.example", "two.example"]);
        s.host = "never.example".into();
        assert!(!forget_ssh(&s).unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
