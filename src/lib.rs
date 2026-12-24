//! Shared VNC client code used by both the `rustvnc` CLI and the `rustremote` GUI.

pub mod decode;
pub mod harden;
pub mod hp;
pub mod keys;
#[cfg(target_os = "macos")]
pub mod mac_menu;
pub mod net;
pub mod prompt;
pub mod rfb;
pub mod session;
pub mod tuning;
pub mod pace;
pub mod policy;
pub mod viewer;
