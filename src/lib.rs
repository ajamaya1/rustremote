//! Shared VNC client code used by both the `rustvnc` CLI and the `rustremote` GUI.

pub mod decode;
pub mod fill;
pub mod harden;
pub mod hp;
pub mod keys;
pub mod login;
pub mod nearby;
pub mod net;
pub mod osc_cap;
pub mod prompt;
pub mod pw;
pub mod rfb;
pub mod session;
pub mod tailnet;
pub mod tuning;
pub mod pace;
pub mod policy;
pub mod viewer;
