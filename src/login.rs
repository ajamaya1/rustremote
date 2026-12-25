//! Whether anybody still wants a login that is under way.

use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Result;

use crate::rfb::Credentials;

/// Set to end a login, wherever it is.
pub type Stop = Arc<AtomicBool>;

pub struct Limit {
    stop: Stop,
}

impl Limit {
    pub fn new(stop: Stop) -> Self {
        Self { stop }
    }

    /// An error once the login should end.
    pub fn check(&self) -> io::Result<()> {
        if self.stop.load(Ordering::Acquire) {
            return Err(io::Error::new(ErrorKind::ConnectionAborted, "closed"));
        }
        Ok(())
    }
}

/// Credentials that also pass on when to stop.
pub struct Limited<'a> {
    pub inner: &'a mut dyn Credentials,
    pub limit: &'a Limit,
}

impl Credentials for Limited<'_> {
    fn mac_username(&mut self, vnc_password_offered: bool) -> Result<Option<String>> {
        self.inner.mac_username(vnc_password_offered)
    }
    fn password(&mut self, prompt: &str) -> Result<String> {
        self.inner.password(prompt)
    }
    fn expects_password(&self) -> bool {
        self.inner.expects_password()
    }
    fn expects_account(&self) -> bool {
        self.inner.expects_account()
    }
    fn check(&self) -> io::Result<()> {
        self.limit.check()
    }
}
