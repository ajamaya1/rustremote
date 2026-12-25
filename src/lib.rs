//! Shared VNC client code used by both the `rustvnc` CLI and the `rustremote` GUI.

/// The app's name wherever people see it. Folders, the keychain, the registry
/// and file formats keep the name they were made with.
pub const NAME: &str = "RustRemote";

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
pub mod ssh_key;
pub mod sync;
pub mod tailnet;
pub mod tuning;
pub mod pace;
pub mod policy;
pub mod viewer;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quitting_asks_only_with_open_sessions() {
        assert_eq!(quit_question(0), None);
        assert!(quit_question(1).unwrap().1.starts_with("1 session is"));
        assert!(quit_question(3).unwrap().1.starts_with("3 sessions are"));
    }
}
