//! What the iPad app needs on top of the desktop programs: it draws the
//! decoder's own pictures instead of copies of them, and it stops the video
//! while nobody looks or the app is in the background.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// After this long without anyone looking, the Mac no longer has to send
/// video: the connection ends, and comes back when it is looked at.
pub(super) const REST_AFTER: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 30 });
/// After a pause or a change of network the Mac has to answer within this.
pub(super) const ALIVE_WITHIN: Duration = Duration::from_millis(2500);

/// A picture still in the memory of Apple's decoder (a CVPixelBuffer). It
/// isn't reused while someone holds on to it.
#[cfg(target_vendor = "apple")]
pub use super::videotoolbox::Surface;
/// Only Apple's decoder has them.
#[cfg(not(target_vendor = "apple"))]
#[derive(Clone)]
pub enum Surface {}

#[cfg(not(target_vendor = "apple"))]
impl Surface {
    pub fn as_ptr(&self) -> *const std::ffi::c_void {
        match *self {}
    }
}

/// A part of the screen, as wide as the screen.
#[derive(Clone)]
pub struct Strip {
    pub y: usize,
    /// Rows to show; the surface can have more.
    pub h: usize,
    pub surface: Surface,
}

/// The whole screen: strips from top to bottom.
#[derive(Clone)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub strips: Vec<Strip>,
    /// When the last piece of it came in from the network.
    pub arrived: Instant,
}

#[derive(Default)]
pub struct Stage {
    direct: AtomicBool,
    /// The newest picture, and whether it was taken already.
    frame: Mutex<(Option<Frame>, bool)>,
    paused: Mutex<bool>,
    changed: Condvar,
    probes: AtomicU32,
    /// Why the app ended the current connection, to start a new one.
    restart: Mutex<Option<&'static str>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Stage {
    /// The app takes the pictures with `take`, not from the framebuffer.
    /// Works only with Apple's decoder.
    pub fn set_direct(&self) {
        self.direct.store(cfg!(target_vendor = "apple"), Ordering::Release);
    }

    pub fn is_direct(&self) -> bool {
        self.direct.load(Ordering::Acquire)
    }

    pub(super) fn show(&self, f: Frame) {
        *lock(&self.frame) = (Some(f), false);
    }

    /// The newest picture, once.
    pub fn take(&self) -> Option<Frame> {
        let mut f = lock(&self.frame);
        if std::mem::replace(&mut f.1, true) {
            return None;
        }
        f.0.clone()
    }

    /// For a new view: `take` gives the same picture again.
    pub fn again(&self) {
        lock(&self.frame).1 = false;
    }

    pub(super) fn clear(&self) {
        *lock(&self.frame) = (None, true);
    }

    /// Nobody looks: nothing is decoded, and a lost connection stays lost
    /// until someone does.
    pub fn pause(&self, on: bool) {
        *lock(&self.paused) = on;
        self.changed.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        *lock(&self.paused)
    }

    /// The network may have changed: see whether the Mac still answers, and
    /// try again now if the connection is already lost.
    pub fn probe(&self) {
        let _g = lock(&self.paused);
        self.probes.fetch_add(1, Ordering::AcqRel);
        self.changed.notify_all();
    }

    pub(super) fn probes(&self) -> u32 {
        self.probes.load(Ordering::Acquire)
    }

    pub fn set_restart(&self, why: &'static str) {
        *lock(&self.restart) = Some(why);
    }

    pub fn take_restart(&self) -> Option<&'static str> {
        lock(&self.restart).take()
    }

    /// Returns when it isn't paused, or `closed` says so (checked now and then).
    pub fn wait_while_paused(&self, closed: impl Fn() -> bool) {
        let mut p = lock(&self.paused);
        while *p && !closed() {
            p = self.changed.wait_timeout(p, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Waits before the next try, but not once the network has changed.
    pub fn nap(&self, time: Duration) {
        let before = self.probes();
        let p = lock(&self.paused);
        drop(self.changed.wait_timeout_while(p, time, |_| self.probes() == before));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_ends_when_someone_looks_or_the_network_changes() {
        let s = Stage::default();
        s.wait_while_paused(|| false);
        s.pause(true);
        s.wait_while_paused(|| true); // closed meanwhile
        let start = Instant::now();
        std::thread::scope(|t| {
            t.spawn(|| {
                std::thread::sleep(Duration::from_millis(50));
                s.pause(false);
                std::thread::sleep(Duration::from_millis(50));
                s.probe();
            });
            s.wait_while_paused(|| false);
            assert!(!s.is_paused());
            s.nap(Duration::from_secs(60));
        });
        assert!(start.elapsed() < Duration::from_secs(30));
        assert_eq!((s.probes(), s.take_restart()), (1, None));
        s.set_restart("a reason");
        assert_eq!((s.take_restart(), s.take_restart()), (Some("a reason"), None));
        assert!(s.take().is_none());
    }
}
