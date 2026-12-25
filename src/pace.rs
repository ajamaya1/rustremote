//! When to ask the server for the next picture.
//!
//! VNC servers only send a picture when asked, and merge requests that arrive
//! before they have something to send. Asking again only once a picture has
//! arrived therefore limits the frame rate to one per round trip: a slide show
//! on a distant link. So requests go out on a steady clock, however many are
//! still travelling. The clock slows down when pictures take longer to arrive
//! than to ask for, which keeps them from queueing up and getting old, and it
//! stops when nothing changes on the screen.
//!
//! On a nearby link the clock would only get in the way: there, the time a
//! picture takes is mostly the server making it. So the next one is requested
//! the moment the current one starts to arrive. The server then always has
//! work, and never more than one picture is waiting.

use std::net::TcpStream;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::net::Shared;
use crate::rfb;

/// Even the worst link gets a request this often while the screen changes.
const SLOWEST: Duration = Duration::from_secs(1);
/// Keep asking this long (plus the round trip) after the last change or input.
const LINGER: Duration = Duration::from_millis(500);
/// A picture that follows the previous one this closely had been waiting.
const WAITING: Duration = Duration::from_millis(1);

/// Round trips below this count as nearby ...
const NEAR: Duration = Duration::from_millis(15);
/// ... unless pictures take this long (in seconds), as on poor Wi-Fi.
const NEAR_TRANSFER: f64 = 0.05;
/// Shortest time between requests on a nearby link.
const NEAR_INTERVAL: Duration = Duration::from_millis(8);

pub struct Pace {
    /// Time between requests on a link that keeps up.
    target: Duration,
    rtt: Duration,
    /// Recent time a picture needs to come in, in seconds.
    transfer: f64,
    /// Above 1 while pictures queue up, to let the queue drain.
    strain: f64,
    in_a_row: u32,
    last_request: Instant,
    active_until: Instant,
    /// A picture arrived and nothing was requested since. The server must
    /// always have a request, or the next change would never be sent.
    owed: bool,
    hidden: bool,
}

impl Pace {
    /// `now`: when the first request was sent.
    pub fn new(target: Duration, rtt: Duration, now: Instant) -> Self {
        Self { target, rtt, transfer: 0.0, strain: 1.0, in_a_row: 0, last_request: now, active_until: now + LINGER + rtt * 2, owed: false, hidden: false }
    }

    fn near(&self) -> bool {
        self.rtt < NEAR && self.transfer < NEAR_TRANSFER && self.target < Duration::from_millis(20)
    }

    /// The round trip as the system currently measures it.
    pub fn measured(&mut self, rtt: Duration) {
        self.rtt = rtt;
    }

    /// The first byte of a picture is here.
    pub fn arriving(&mut self) {
        self.owed = true;
    }

    pub fn interval(&self) -> Duration {
        if self.hidden {
            return SLOWEST;
        }
        if self.near() {
            return NEAR_INTERVAL;
        }
        Duration::from_secs_f64(self.transfer * 1.15 * self.strain).clamp(self.target, SLOWEST)
    }

    /// When the next request is due; `None`: not until something happens.
    pub fn due(&self, now: Instant) -> Option<Instant> {
        (self.owed || (!self.near() && now < self.active_until)).then(|| self.last_request + self.interval())
    }

    pub fn requested(&mut self, now: Instant) {
        // A timer that fires a little late must not push back all later ones.
        let due = self.last_request + self.interval();
        self.last_request = if now < due + self.interval() { due.min(now) } else { now };
        self.owed = false;
    }

    /// The user typed or moved the mouse: the screen will probably change.
    pub fn active(&mut self, now: Instant) {
        self.active_until = self.active_until.max(now + LINGER + self.rtt * 2);
    }

    /// A picture came in. `waited`: how long the line was quiet before it;
    /// `transfer`: from its first to its last byte, including unpacking.
    pub fn picture(&mut self, waited: Duration, transfer: Duration, changed: bool, now: Instant) {
        if !changed {
            return;
        }
        self.active(now);
        // Go easy on one big picture among small ones, but recover fast.
        let t = transfer.as_secs_f64();
        self.transfer += (t - self.transfer) * if t > self.transfer { 0.3 } else { 0.5 };
        if waited < WAITING {
            self.in_a_row = self.in_a_row.saturating_add(1);
            if self.in_a_row >= 5 {
                self.strain = (self.strain * 1.1).min(2.0);
            }
        } else {
            self.in_a_row = 0;
            self.strain = (self.strain * 0.7).max(1.0);
        }
    }
}

struct State {
    pace: Pace,
    size: (u16, u16),
    stop: bool,
}

/// Sends the requests from a thread of its own, so that neither a slow picture
/// nor a busy window delays them.
pub struct Pacer {
    state: Mutex<State>,
    wake: Condvar,
}

impl Pacer {
    pub fn start(pace: Pace, size: (u16, u16), shared: Arc<Shared>, stream: Option<TcpStream>) -> Arc<Self> {
        let p = Arc::new(Self { state: Mutex::new(State { pace, size, stop: false }), wake: Condvar::new() });
        let me = p.clone();
        std::thread::spawn(move || me.run(&shared, stream));
        p
    }

    fn run(&self, shared: &Shared, stream: Option<TcpStream>) {
        let mut measured: Option<Instant> = None;
        loop {
            if measured.is_none_or(|t| t.elapsed() > Duration::from_secs(1)) {
                measured = Some(Instant::now());
                if let Some(rtt) = stream.as_ref().and_then(crate::connect::link_rtt) {
                    let simulated = shared.simulated_rtt_us.load(Ordering::Relaxed);
                    let rtt = if simulated > 0 { Duration::from_micros(simulated) } else { rtt };
                    shared.rtt_us.store(rtt.as_micros() as u64, Ordering::Relaxed);
                    self.state.lock().unwrap().pace.measured(rtt);
                }
            }
            let mut st = self.state.lock().unwrap();
            if st.stop {
                return;
            }
            let now = Instant::now();
            match st.pace.due(now) {
                None => drop(self.wake.wait(st).unwrap()),
                // `sleep` is accurate to a millisecond; waiting on a lock is
                // only accurate to 16 ms on Windows, which would halve 60 fps.
                Some(t) if t > now => {
                    drop(st);
                    std::thread::sleep((t - now).min(Duration::from_millis(50)));
                }
                Some(_) => {
                    st.pace.requested(now);
                    let (w, h) = st.size;
                    drop(st);
                    shared.send(&rfb::update_request(true, 0, 0, w, h));
                }
            }
        }
    }

    pub fn active(&self) {
        self.state.lock().unwrap().pace.active(Instant::now());
        self.wake.notify_one();
    }

    pub fn arriving(&self) {
        self.state.lock().unwrap().pace.arriving();
        self.wake.notify_one();
    }

    pub fn picture(&self, waited: Duration, transfer: Duration, changed: bool) {
        self.state.lock().unwrap().pace.picture(waited, transfer, changed, Instant::now());
        self.wake.notify_one();
    }

    pub fn set_hidden(&self, hidden: bool) {
        let mut st = self.state.lock().unwrap();
        if st.pace.hidden != hidden {
            st.pace.hidden = hidden;
            st.pace.active(Instant::now());
            self.wake.notify_one();
        }
    }

    pub fn resized(&self, size: (u16, u16)) {
        self.state.lock().unwrap().size = size;
    }

    pub fn stop(&self) {
        self.state.lock().unwrap().stop = true;
        self.wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn slows_down_for_big_pictures_and_recovers() {
        let t0 = Instant::now();
        let mut p = Pace::new(16 * MS, 100 * MS, t0);
        assert_eq!(p.interval(), 16 * MS);
        for _ in 0..20 {
            p.picture(5 * MS, 100 * MS, true, t0);
        }
        assert!((110..125).contains(&p.interval().as_millis()), "{:?}", p.interval());
        for _ in 0..20 {
            p.picture(Duration::ZERO, 100 * MS, true, t0);
        }
        assert!(p.interval() > 200 * MS, "queued pictures: ask less often");
        for _ in 0..20 {
            p.picture(50 * MS, MS, true, t0);
        }
        assert_eq!(p.interval(), 16 * MS);
        for _ in 0..50 {
            p.picture(Duration::ZERO, 90_000 * MS, true, t0);
        }
        assert_eq!(p.interval(), SLOWEST);
    }

    #[test]
    fn nearby_asks_as_soon_as_a_picture_starts() {
        let t0 = Instant::now();
        let mut p = Pace::new(16 * MS, MS, t0);
        assert_eq!(p.due(t0), None, "one request is enough");
        for _ in 0..20 {
            p.picture(Duration::ZERO, 20 * MS, true, t0);
        }
        p.arriving();
        assert_eq!(p.due(t0), Some(t0 + 8 * MS), "a slow server doesn't slow the requests");
        p.requested(t0 + 20 * MS);
        assert_eq!(p.due(t0 + 20 * MS), None);
        p.measured(100 * MS);
        assert!(p.due(t0 + 20 * MS).is_some(), "the link got longer: back to the clock");
    }

    #[test]
    fn late_timers_dont_add_up() {
        let t0 = Instant::now();
        let mut p = Pace::new(16 * MS, 100 * MS, t0);
        for i in 1..=10 {
            p.requested(t0 + 16 * i * MS + 5 * MS);
        }
        assert_eq!(p.due(t0), Some(t0 + 16 * 11 * MS));
        p.requested(t0 + 400 * MS);
        assert_eq!(p.due(t0), Some(t0 + 416 * MS), "no burst after a pause");
    }

    #[test]
    fn rests_when_idle_but_always_leaves_one_request() {
        let t0 = Instant::now();
        let mut p = Pace::new(16 * MS, 100 * MS, t0);
        assert_eq!(p.due(t0), Some(t0 + 16 * MS));
        let later = t0 + 5000 * MS;
        assert_eq!(p.due(later), None);
        p.arriving();
        p.picture(5000 * MS, MS, false, later);
        assert!(p.due(later).is_some(), "an empty answer uses up the request");
        p.requested(later);
        assert_eq!(p.due(later), None, "and doesn't count as activity");
        p.active(later);
        assert!(p.due(later + 600 * MS).is_some() && p.due(later + 800 * MS).is_none());
    }
}
