//! What the `rustvnc` CLI, the `rustremote` desktop app and the iPad app share.
//! Everything here except `viewer` also builds for iOS.

// So that code reads the same here as in the programs.
extern crate self as rustremote;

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

/// The question before quitting cuts off open sessions, as a title and a text.
/// None: just quit.
pub fn quit_question(open: usize) -> Option<(String, String)> {
    let text = match open {
        0 => return None,
        1 => "1 session is open. Quitting ends it.".into(),
        n => format!("{n} sessions are open. Quitting ends them."),
    };
    Some((format!("Quit {NAME}?"), text))
}

pub mod audit;
pub mod connect;
pub mod decode;
pub mod ffi;
pub mod harden;
pub mod hp;
pub mod keys;
pub mod login;
#[cfg(target_os = "macos")]
pub mod mac_menu;
pub mod nearby;
pub mod net;
pub mod osc_cap;
pub mod passkey;
pub mod prompt;
#[cfg(not(windows))]
pub mod rdp_core;
pub mod remote;
pub mod rfb;
pub mod secrets;
pub mod session;
pub mod store;
pub mod tailnet;
pub mod tuning;
#[cfg(target_os = "ios")] // tested by tests/ssh.rs
pub mod ssh_core;
pub mod pace;
pub mod policy;
#[cfg(not(target_os = "ios"))]
pub mod viewer;
pub mod unlock;
pub mod vault;
pub mod winsec;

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

    #[test]
    fn quitting_asks_only_with_open_sessions() {
        assert_eq!(quit_question(0), None);
        assert!(quit_question(1).unwrap().1.starts_with("1 session is"));
        assert!(quit_question(3).unwrap().1.starts_with("3 sessions are"));
    }
}
