//! What the Mac wants to hear while it sends video: how many packets got
//! through (RFC 3550 receiver reports), how fast the line is, which pictures
//! were decoded, and when a fresh start is needed. It tunes the quality and
//! the data rate by these.

use std::collections::{BTreeMap, HashMap};
use std::time::Instant;

use super::srtp::{u16_at, u32_at};

/// The video's clock.
const CLOCK: f64 = 24000.0;
/// The fastest rate the offered format uses.
const MAX_KBPS: f64 = 60000.0;

/// A fresh start, please.
pub fn refresh(ssrc: u32) -> Vec<u8> {
    [[0x80, 192, 0, 1], ssrc.to_be_bytes()].concat()
}

/// This picture was decoded.
pub fn decoded(ssrc: u32, don: u16) -> Vec<u8> {
    [[0x80, 0xcc, 0, 3], ssrc.to_be_bytes(), [0, 0, 0, 5], (don as u32).to_be_bytes()].concat()
}

struct Source {
    first: u64,
    highest: u64,
    received: u64,
    /// Expected and received at the last report.
    before: (u64, u64),
    jitter: f64,
    transit: f64,
    /// Middle of the Mac's last clock report, and when it came.
    clock: Option<(u32, f64)>,
}

struct Train {
    timestamp: u32,
    last: u64,
    count: u32,
    started: f64,
    bytes: u64,
}

pub struct Reports {
    ssrc: u32,
    epoch: Instant,
    sources: BTreeMap<u32, Source>,
    // Line speed, from how far apart packets sent together arrive.
    trains: HashMap<u32, Train>,
    received: u64,
    bytes: u64,
    last: f64,
    /// The newest picture's clock, when it came, and how many packets before.
    echo: (u32, f64, u64),
    queue: f64,
    delivered: f64,
    capacity: f64,
    stable: bool,
}

impl Reports {
    pub fn new(ssrc: u32, now: Instant) -> Self {
        Self {
            ssrc,
            epoch: now,
            sources: BTreeMap::new(),
            trains: HashMap::new(),
            received: 0,
            bytes: 0,
            last: 0.0,
            echo: (0, 0.0, 0),
            queue: 0.0,
            delivered: 1.0,
            capacity: 0.0,
            stable: false,
        }
    }

    fn time(&self, now: Instant) -> f64 {
        now.saturating_duration_since(self.epoch).as_secs_f64()
    }

    /// A decrypted video packet; `wire`: its size on the line.
    pub fn packet(&mut self, p: &[u8], index: u64, wire: usize, now: Instant) {
        let (source, timestamp, t) = (u32_at(p, 8), u32_at(p, 4), self.time(now));
        if self.sources.len() >= 31 && !self.sources.contains_key(&source) {
            return;
        }
        let transit = t * CLOCK - timestamp as f64;
        let s = self.sources.entry(source).or_insert(Source { first: index, highest: index, received: 0, before: (0, 0), jitter: 0.0, transit, clock: None });
        s.received += 1;
        s.highest = s.highest.max(index);
        s.first = s.first.min(index);
        let d = (transit - s.transit).abs();
        // A clock that wraps around isn't jitter.
        if d < 1e9 {
            s.jitter += (d - s.jitter) / 16.0;
        }
        s.transit = transit;
        self.speed(source, timestamp, index, t, wire as u64, p[1] & 0x80 != 0);
    }

    fn speed(&mut self, source: u32, timestamp: u32, index: u64, t: f64, wire: u64, marker: bool) {
        // After a pause, timing says nothing about the line any more.
        let fresh = self.received == 0 || t - self.last >= 1.0;
        self.last = t;
        let advance = timestamp.wrapping_sub(self.echo.0) as i32;
        if fresh || advance > 0 {
            if fresh {
                (self.queue, self.delivered) = (0.0, 1.0);
                self.trains.clear();
            } else {
                let (sent, arrived) = (advance as f64 / CLOCK, t - self.echo.1);
                self.queue = (self.queue + arrived - sent).max(0.0);
                if self.queue <= sent {
                    self.delivered = 1.0;
                } else if arrived > sent {
                    self.delivered = self.delivered.min(sent / arrived);
                }
            }
            self.echo = (timestamp, t, self.received);
        }
        self.received += 1;
        self.bytes += wire;
        if timestamp != self.echo.0 {
            return;
        }
        let bytes = self.bytes;
        let start = Train { timestamp, last: index, count: 0, started: t, bytes };
        let train = self.trains.entry(source).or_insert(Train { count: 0, ..start });
        if train.count > 0 && train.timestamp == timestamp && index <= train.last {
            return;
        }
        if train.count == 0 || train.timestamp != timestamp || index != train.last + 1 {
            *train = start;
        }
        train.count += 1;
        train.last = index;
        if !marker || train.count < 4 || t <= train.started {
            return;
        }
        let sample = ((bytes - train.bytes) as f64 * 8.0 / 1000.0 / (t - train.started)).min(MAX_KBPS);
        self.stable = self.capacity > 0.0 && (sample / 8.0) as u32 == (self.capacity / 8.0) as u32;
        // Slower: at once. Faster: step by step.
        self.capacity = if self.capacity == 0.0 || sample <= self.capacity + 8.0 { sample } else { self.capacity + (sample - self.capacity) / 4.0 };
    }

    /// A decrypted report from the Mac: remember its clock.
    pub fn received(&mut self, mut p: &[u8], now: Instant) {
        let t = self.time(now);
        while p.len() >= 4 {
            let n = 4 * (u16_at(p, 2) as usize + 1);
            if p[0] >> 6 != 2 || n > p.len() {
                return;
            }
            if p[1] == 200 && n >= 28 {
                if let Some(s) = self.sources.get_mut(&u32_at(p, 4)) {
                    s.clock = Some((u32_at(p, 10), t));
                }
            }
            p = &p[n..];
        }
    }

    /// The report that goes out once a second.
    pub fn report(&mut self, now: Instant) -> Vec<u8> {
        let t = self.time(now);
        let mut p = vec![0x80 | self.sources.len() as u8, 201];
        p.extend((1 + 6 * self.sources.len() as u16).to_be_bytes());
        p.extend(self.ssrc.to_be_bytes());
        for (id, s) in &mut self.sources {
            let expected = s.highest - s.first + 1;
            let (e, r) = (expected - s.before.0.min(expected), s.received - s.before.1);
            s.before = (expected, s.received);
            let lost = if e > r { ((e - r) * 256 / e).min(255) } else { 0 };
            let total = (expected as i64 - s.received as i64).clamp(-0x800000, 0x7fffff) as i32;
            p.extend(id.to_be_bytes());
            p.push(lost as u8);
            p.extend(&total.to_be_bytes()[1..]);
            p.extend((s.highest as u32).to_be_bytes());
            p.extend((s.jitter as u32).to_be_bytes());
            let (clock, at) = s.clock.unwrap_or((0, t));
            p.extend(clock.to_be_bytes());
            p.extend((((t - at) * 65536.0) as u32).to_be_bytes());
        }
        // Every report names its sender.
        p.extend([0x81, 202, 0, 4]);
        p.extend(self.ssrc.to_be_bytes());
        p.extend([1, 10]);
        p.extend(b"rustremote");
        p
    }

    /// The line speed report that goes out 20 times a second.
    pub fn rate(&self, now: Instant) -> Option<Vec<u8>> {
        if self.received == 0 {
            return None;
        }
        let t = self.time(now);
        let rate = (self.capacity * self.delivered / 8.0) as u16 * 8;
        let mut p = [[0x80, 0xcc, 0, 7], self.ssrc.to_be_bytes(), *b"RCTL", [0x85, 0, 0, 4]].concat();
        p.extend(((self.echo.0 >> 8) as u16).to_be_bytes());
        p.extend([0; 4]);
        p.extend((((t - self.echo.1) * 1000.0).clamp(0.0, 65535.0) as u16).to_be_bytes());
        p.extend(((t * 1024.0) as u64 as u16).to_be_bytes());
        p.extend(((self.queue * 8192.0).round().min(65535.0) as u16).to_be_bytes());
        p.extend((self.echo.2 as u16 & 0xfff).to_be_bytes());
        p.extend((rate | (self.stable && self.delivered == 1.0 && rate > 0) as u16).to_be_bytes());
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn packet(timestamp: u32, marker: bool) -> Vec<u8> {
        [&[0x80, 100 | (marker as u8) << 7, 0, 0][..], &timestamp.to_be_bytes(), &[0, 0, 0, 7]].concat()
    }

    #[test]
    fn reports_tell_what_was_lost() {
        let t = Instant::now();
        let mut r = Reports::new(5, t);
        assert!(r.rate(t).is_none());
        for i in (0..100).filter(|i| i % 4 != 1) {
            r.packet(&packet(0, false), 1000 + i, 1200, t);
        }
        let p = r.report(t);
        assert_eq!((p[0], p[1], u16_at(&p, 2)), (0x81, 201, 7));
        assert_eq!((u32_at(&p, 8), p[12], u32_at(&p, 12) & 0xffffff, u32_at(&p, 16)), (7, 64, 25, 1099));
        assert_eq!(p.len(), 32 + 4 * (u16_at(&p, 34) as usize + 1));
        assert_eq!(r.report(t)[12], 0, "nothing new was lost");
    }

    #[test]
    fn the_line_speed_is_measured() {
        let t = Instant::now();
        let mut r = Reports::new(5, t);
        // 1250 bytes every 0.5 ms are 20 Mbit/s.
        for i in 0..20u64 {
            r.packet(&packet(400, i == 19), i, 1250, t + Duration::from_micros(500 * i));
        }
        let p = r.rate(t + Duration::from_millis(30)).unwrap();
        assert_eq!(p.len(), 32);
        assert!((19900..=20000).contains(&u16_at(&p, 30)), "{}", u16_at(&p, 30));
        assert_eq!(u16_at(&p, 22), 30);
    }

    #[test]
    fn short_messages() {
        assert_eq!(refresh(9), [0x80, 192, 0, 1, 0, 0, 0, 9]);
        assert_eq!(decoded(9, 300)[12..], [0, 0, 1, 44]);
    }
}
