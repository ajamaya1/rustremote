//! Shared VNC client code used by both the `rustvnc` CLI and the `rustremote` GUI.

include!("name.rs");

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
