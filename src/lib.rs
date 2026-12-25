//! Shared VNC client code used by both the `rustvnc` CLI and the `rustremote` GUI.

/// The app's name wherever people see it. Folders, the keychain, the registry
/// and file formats keep the name they were made with.
pub const NAME: &str = "RustRemote";

/// A connection that was stopped for safety, with the reason. Trying again
/// won't change it, so a session doesn't.
#[derive(Debug)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Was it stopped for safety, also when the reason came through a stream?
pub fn refused(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<Refused>() || c.downcast_ref::<std::io::Error>().and_then(|e| e.get_ref()).is_some_and(|e| e.is::<Refused>()))
}

pub mod decode;
pub mod harden;
pub mod hp;
pub mod keys;
pub mod login;
#[cfg(target_os = "macos")]
pub mod mac_menu;
pub mod nearby;
pub mod net;
pub mod osc_cap;
pub mod prompt;
pub mod rfb;
pub mod session;
pub mod tailnet;
pub mod tuning;
pub mod pace;
pub mod policy;
pub mod viewer;

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;

    #[test]
    fn a_stop_for_safety_is_known_however_it_arrives() {
        let stop = || Refused("stopped".into());
        assert!(refused(&anyhow::Error::from(stop()).context("could not connect")));
        let read: std::io::Result<()> = Err(std::io::Error::new(std::io::ErrorKind::InvalidData, stop()));
        assert!(refused(&read.context("reading the answer").unwrap_err()));
        assert!(!refused(&anyhow::anyhow!("the line dropped")));
    }
}
