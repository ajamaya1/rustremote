//! The iPad's SSH, tested on this computer. Its tests are in src/ssh_core. They
//! run from here, on their own, because they are heavy enough to upset the
//! library's tests that measure time.

use rustremote::NAME;

#[allow(dead_code, unused_imports)] // the iPad app uses the rest
#[path = "../src/ssh_core/mod.rs"]
mod ssh_core;

#[allow(dead_code)]
#[path = "../src/remote/ssh.rs"]
mod remote_ssh;
