//! Shared VNC client code used by both the `rustvnc` CLI and the `rustremote` GUI.

pub mod decode;
pub mod harden;
pub mod hp;
pub mod keys;
pub mod net;
pub mod prompt;
pub mod rfb;
pub mod session;
pub mod tuning;
#[cfg(target_os = "ios")] // tested by tests/ssh.rs
pub mod ssh_core;
pub mod pace;
pub mod policy;
pub mod viewer;
