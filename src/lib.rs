//! What the `rustvnc` CLI, the `rustremote` desktop app and the iPad app share.
//! Everything here except `viewer` also builds for iOS.

pub mod connect;
pub mod decode;
pub mod harden;
pub mod hp;
pub mod keys;
pub mod net;
pub mod prompt;
pub mod rfb;
pub mod session;
pub mod tuning;
pub mod pace;
pub mod policy;
#[cfg(not(target_os = "ios"))]
pub mod viewer;
