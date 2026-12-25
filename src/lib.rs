//! What the `rustvnc` CLI, the `rustremote` desktop app and the iPad app share.
//! Everything here except `viewer` also builds for iOS.

// So that code reads the same here as in the programs.
extern crate self as rustremote;

/// The app's name wherever people see it. Folders, the keychain, the registry
/// and file formats keep the name they were made with.
pub const NAME: &str = "RustRemote";

pub mod audit;
pub mod connect;
pub mod decode;
pub mod ffi;
pub mod harden;
pub mod hp;
pub mod keys;
pub mod login;
pub mod mac_keys;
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
