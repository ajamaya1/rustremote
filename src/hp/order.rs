//! From video packets to complete pictures.
//!
//! The screen comes as horizontal strips, each a stream of its own whose
//! packets are numbered. All strips share one video decoder, so their
//! pictures also have a common running number (DON) and must be decoded in
//! that order. Packets can arrive swapped or not at all. A short wait repairs
//! the first; after a loss, everything is dropped until the Mac sends a
//! picture that stands on its own.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::srtp::{header_len, u16_at, u32_at};

const START: [u8; 4] = [0, 0, 0, 1];
/// How long a missing packet may take, once later ones are here.
const PACKET_WAIT: Duration = Duration::from_millis(10);
/// How long a missing picture may take, once later ones are here.
const PICTURE_WAIT: Duration = Duration::from_millis(20);
const MAX_PICTURE: usize = 8 << 20;
/// Memory for pieces held back, at each stage of putting pictures together.
const MAX_BUFFERED: usize = 32 << 20;
/// Memory for pictures waiting for the decoder: counting them isn't enough,
/// when each can be as large as the buffers above.
const MAX_QUEUED: usize = 64 << 20;
/// A screen has at most this many strips, each a source of packets.
const MAX_SOURCES: usize = 16;
const REFRESH_EVERY: Duration = Duration::from_secs(1);
const RECOVER_WITHIN: Duration = Duration::from_secs(4);
const START_WITHIN: Duration = Duration::from_secs(5);

/// A picture of one strip, ready to decode.
#[derive(Debug)]
pub struct Unit {
    pub strip: usize,
    pub timestamp: u32,
    pub don: u16,
    /// Stands on its own: decoding can start here.
    pub key: bool,
    /// Goes up after each loss; older pictures are worthless then.
    pub generation: u32,
    /// When its last piece came in.
    pub arrived: Instant,
    pub data: Vec<u8>,
    /// Counts `data` as waiting until the unit is dropped.
    pub _held: Held,
}

/// Bytes of one unit in the count of those waiting for the decoder.
#[derive(Debug, Default)]
pub struct Held(Arc<AtomicUsize>, usize);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(self.1, Ordering::Relaxed);
    }
}

// ---------------------------------------------------------------- packets --

struct Packet {
    data: Vec<u8>,
    at: Instant,
    /// Something before it was lost.
    gap: bool,
}

struct Queue {
    next: u64,
    waiting: BTreeMap<u64, (Vec<u8>, Instant)>,
}

impl Queue {
    fn skip(&mut self, out: &mut Vec<Packet>) {
        self.drain(true, out);
    }
    fn drain(&mut self, mut gap: bool, out: &mut Vec<Packet>) {
        while let Some(e) = self.waiting.first_entry().filter(|e| gap || *e.key() == self.next) {
            let (index, (data, at)) = e.remove_entry();
            out.push(Packet { data, at, gap });
            (self.next, gap) = (index + 1, false);
        }
    }
}

#[derive(Default)]
struct PacketOrder(HashMap<u32, Queue>);

impl PacketOrder {
    fn add(&mut self, source: u32, index: u64, data: &[u8], now: Instant, out: &mut Vec<Packet>) {
        if self.0.len() >= MAX_SOURCES && !self.0.contains_key(&source) {
            return;
        }
        let q = self.0.entry(source).or_insert(Queue { next: index, waiting: BTreeMap::new() });
        if index < q.next {
            return; // too late
        }
        if index == q.next {
            out.push(Packet { data: data.to_vec(), at: now, gap: false });
            q.next += 1;
            q.drain(false, out);
            return;
        }
        q.waiting.insert(index, (data.to_vec(), now));
        // Further back than that, SRTP no longer accepts the missing one.
        while !q.waiting.is_empty() && index >= q.next + 64 {
            q.skip(out);
        }
    }

    fn expire(&mut self, now: Instant, out: &mut Vec<Packet>) {
        for q in self.0.values_mut() {
            while q.waiting.values().any(|(_, at)| now.saturating_duration_since(*at) >= PACKET_WAIT) {
                q.skip(out);
            }
        }
    }
}

// --------------------------------------------------------------- NAL units --

struct Nal {
    source: u32,
    timestamp: u32,
    don: u16,
    /// With a start code in front.
    data: Vec<u8>,
    /// The last one of its picture.
    last: bool,
    at: Instant,
}

impl Nal {
    fn kind(&self) -> u8 {
        self.data[4] >> 1 & 63
    }
    fn key(&self) -> bool {
        (16..=21).contains(&self.kind())
    }
    fn idr(&self) -> bool {
        matches!(self.kind(), 19 | 20)
    }
    /// Memory it takes, so that many tiny ones count too.
    fn size(&self) -> usize {
        self.data.len() + std::mem::size_of::<Self>()
    }
}

/// Reassembles units split over several packets (RFC 7798, with DONL).
#[derive(Default)]
struct Depacketizer(HashMap<u32, (u16, Vec<u8>)>);

impl Depacketizer {
    /// False when something is missing or damaged.
    fn push(&mut self, p: &Packet, out: &mut Vec<Nal>) -> bool {
        let Some(h) = header_len(&p.data) else { return false };
        let (source, timestamp, marker) = (u32_at(&p.data, 8), u32_at(&p.data, 4), p.data[1] & 0x80 != 0);
        let mut body = &p.data[h..];
        if p.data[0] & 0x20 != 0 {
            let pad = *p.data.last().unwrap() as usize;
            body = &body[..body.len().saturating_sub(pad)];
        }
        let open = self.0.remove(&source);
        let mut whole = open.is_none();
        if body.is_empty() {
            // A packet without video. It doesn't belong inside a split unit.
            return whole;
        }
        if body.len() < 4 {
            return false;
        }
        let mut emit = |don, data: Vec<u8>, last| out.push(Nal { source, timestamp, don, data, last, at: p.at });
        match body[0] >> 1 & 63 {
            48 => {
                let don = u16_at(body, 2);
                body = &body[4..];
                while !body.is_empty() {
                    let size = if body.len() >= 2 { u16_at(body, 0) as usize } else { 0 };
                    if size < 2 || 2 + size > body.len() {
                        return false;
                    }
                    let (unit, rest) = body[2..].split_at(size);
                    body = rest;
                    emit(don, [&START, unit].concat(), marker && rest.is_empty());
                }
                whole
            }
            49 => {
                if body.len() < 6 {
                    return false;
                }
                let (fu, don) = (body[2], u16_at(body, 3));
                let mut unit = if fu & 0x80 != 0 {
                    [&START[..], &[body[0] & 0x81 | (fu & 63) << 1, body[1]]].concat()
                } else {
                    whole = true;
                    match open {
                        Some((d, unit)) if d == don && !p.gap => unit,
                        _ => return false,
                    }
                };
                let others: usize = self.0.values().map(|(_, u)| u.len()).sum();
                if unit.len() + body.len() > MAX_PICTURE || others + unit.len() + body.len() > MAX_BUFFERED {
                    return false;
                }
                unit.extend(&body[5..]);
                if fu & 0x40 != 0 {
                    emit(don, unit, marker);
                } else {
                    self.0.insert(source, (don, unit));
                }
                whole
            }
            _ => {
                emit(u16_at(body, 2), [&START, &body[..2], &body[4..]].concat(), marker);
                whole
            }
        }
    }
}

// ---------------------------------------------------------------- pictures --

/// Puts the pictures of all strips into their common order.
struct PictureOrder {
    waiting: BTreeMap<i64, Vec<Nal>>,
    /// Arrived before the first picture that stands on its own.
    early: VecDeque<Nal>,
    waiting_bytes: usize,
    early_bytes: usize,
    /// Number of the picture being passed on; -1 before the first.
    current: i64,
    complete: bool,
    /// Where to start, when it has to be a full restart.
    idr_only: bool,
    source: Option<u32>,
    skipped: bool,
}

impl PictureOrder {
    fn new() -> Self {
        Self { waiting: BTreeMap::new(), early: VecDeque::new(), waiting_bytes: 0, early_bytes: 0, current: -1, complete: true, idr_only: false, source: None, skipped: false }
    }

    fn restart(&mut self, source: Option<u32>, idr_only: bool) {
        *self = Self { source, idr_only, ..Self::new() };
    }

    fn add(&mut self, unit: Nal, out: &mut Vec<Nal>) {
        if self.current >= 0 {
            return self.place(unit, out);
        }
        let first = if self.idr_only { unit.idr() } else { unit.key() } && self.source.is_none_or(|s| s == unit.source);
        if !first {
            self.early_bytes += unit.size();
            self.early.push_back(unit);
            while self.early.len() > 4096 || self.early_bytes > MAX_BUFFERED {
                let Some(old) = self.early.pop_front() else { break };
                self.early_bytes -= old.size();
            }
            return;
        }
        self.current = unit.don as i64 + 0xffff;
        let don = unit.don;
        self.early_bytes = 0;
        // Its own parameter sets came before it.
        let (own, rest): (Vec<Nal>, Vec<Nal>) = self.early.drain(..).partition(|n| n.don == don);
        for n in own.into_iter().chain([unit]).chain(rest) {
            self.place(n, out);
        }
    }

    fn place(&mut self, unit: Nal, out: &mut Vec<Nal>) {
        let don = self.current + unit.don.wrapping_sub(self.current as u16) as i16 as i64;
        if don < self.current || (don == self.current && self.complete) {
            return; // too late
        }
        if don == self.current {
            self.complete |= unit.last;
            out.push(unit);
        } else {
            self.waiting_bytes += unit.size();
            self.waiting.entry(don).or_default().push(unit);
        }
        self.drain(out);
        while self.waiting.len() > 32 || self.waiting_bytes > MAX_BUFFERED {
            self.skip(out);
        }
    }

    fn drain(&mut self, out: &mut Vec<Nal>) {
        while self.complete {
            let Some(units) = self.waiting.remove(&(self.current + 1)) else { return };
            self.current += 1;
            self.waiting_bytes -= units.iter().map(Nal::size).sum::<usize>();
            self.complete = units.iter().any(|u| u.last);
            out.extend(units);
        }
    }

    /// Give up on what is missing. Units before it are useless from here on.
    fn skip(&mut self, out: &mut Vec<Nal>) {
        let Some(first) = self.waiting.keys().next() else { return };
        out.clear();
        (self.current, self.complete, self.skipped) = (first - 1, true, true);
        self.drain(out);
    }

    fn expire(&mut self, now: Instant, out: &mut Vec<Nal>) {
        while self.waiting.values().any(|u| now.saturating_duration_since(u[0].at) > PICTURE_WAIT) {
            self.skip(out);
        }
    }
}

// ---------------------------------------------------------------- receiver --

#[derive(Default)]
struct Assembly {
    units: Vec<Nal>,
    /// Memory the units take.
    bytes: usize,
    /// Parameter sets (types 32, 33, 34): those seen last.
    sets: [Vec<u8>; 3],
}

/// What the caller should do after a step.
#[derive(Debug, PartialEq)]
pub enum Need {
    Nothing,
    /// Ask the Mac for a picture that stands on its own.
    Refresh,
    Stop(&'static str),
}

pub struct Receiver {
    packets: PacketOrder,
    split: Depacketizer,
    order: PictureOrder,
    assembly: Assembly,
    base: Option<u32>,
    out: SyncSender<Unit>,
    /// Bytes of the pictures the decoder hasn't taken and dropped yet.
    queued: Arc<AtomicUsize>,
    pub generation: u32,
    /// Waiting for a picture that stands on its own, and its number once seen.
    waiting: Option<Option<u16>>,
    started: Instant,
    arrived: bool,
    /// The whole screen was on display at least once.
    shown: bool,
    recovering: Option<Instant>,
    asked: Option<Instant>,
    pub losses: u32,
}

impl Receiver {
    pub fn new(base: Option<u32>, now: Instant, out: SyncSender<Unit>) -> Self {
        let mut order = PictureOrder::new();
        order.restart(base, false);
        Self {
            packets: PacketOrder::default(),
            split: Depacketizer::default(),
            order,
            assembly: Assembly::default(),
            base,
            out,
            queued: Arc::default(),
            generation: 1,
            waiting: Some(None),
            started: now,
            arrived: false,
            shown: false,
            recovering: None,
            asked: None,
            losses: 0,
        }
    }

    /// The decoder failed on a picture of this generation.
    pub fn broken(&mut self, generation: u32, now: Instant) {
        if generation == self.generation && self.recovering.is_none() {
            self.lose(now);
        }
    }

    /// The whole screen is on display.
    pub fn shown(&mut self, generation: u32) {
        if generation == self.generation {
            self.shown = true;
            (self.recovering, self.asked) = (None, None);
        }
    }

    /// After a pause: forget what was before, and ask for a fresh start.
    pub fn again(&mut self, now: Instant) {
        (self.packets, self.split) = Default::default();
        (self.recovering, self.asked, self.started) = (None, None, now);
        self.lose(now);
    }

    fn lose(&mut self, now: Instant) {
        self.order.restart(self.base, true);
        self.reset(now);
    }

    fn reset(&mut self, now: Instant) {
        if self.waiting.is_none() || self.recovering.is_none() {
            self.generation += 1;
            self.losses += 1;
        }
        self.recovering.get_or_insert(now);
        self.waiting = Some(None);
        self.assembly.units.clear();
    }

    /// Takes a decrypted packet, if there is one, and keeps the clocks going.
    pub fn step(&mut self, packet: Option<(u64, &[u8])>, now: Instant) -> Need {
        let mut packets = Vec::new();
        if let Some((index, p)) = packet.filter(|(_, p)| p.len() >= 12) {
            let source = u32_at(p, 8);
            if self.base.is_none_or(|b| source.wrapping_sub(b) < 16) {
                self.arrived = true;
                self.packets.add(source, index, p, now, &mut packets);
            }
        }
        self.packets.expire(now, &mut packets);
        let (mut units, mut ordered) = (Vec::new(), Vec::new());
        for p in packets {
            if !self.split.push(&p, &mut units) || p.gap {
                self.lose(now);
            }
            for unit in units.drain(..) {
                if let Some(set) = unit.kind().checked_sub(32).filter(|k| *k < 3) {
                    self.assembly.sets[set as usize] = unit.data.clone();
                }
                self.order.add(unit, &mut ordered);
                self.publish(&mut ordered, now);
            }
        }
        self.order.expire(now, &mut ordered);
        self.publish(&mut ordered, now);
        self.deadlines(now)
    }

    fn deadlines(&mut self, now: Instant) -> Need {
        let since = |t: Instant| now.saturating_duration_since(t);
        if !self.shown && self.recovering.is_none() && since(self.started) > START_WITHIN {
            if !self.arrived {
                return Need::Stop("no video arrived (a firewall may block UDP)");
            }
            self.lose(now);
        }
        let Some(start) = self.recovering else { return Need::Nothing };
        if since(start) > RECOVER_WITHIN {
            return Need::Stop("the video couldn't be repaired after a loss");
        }
        if self.asked.is_some_and(|t| since(t) < REFRESH_EVERY) {
            return Need::Nothing;
        }
        self.asked = Some(now);
        Need::Refresh
    }

    fn publish(&mut self, ordered: &mut Vec<Nal>, now: Instant) {
        if std::mem::take(&mut self.order.skipped) {
            // What is left follows the gap, and may hold a fresh start.
            self.reset(now);
        }
        for unit in ordered.drain(..) {
            if let Some(start) = self.waiting {
                if start != Some(unit.don) {
                    let fresh = if self.recovering.is_some() { unit.idr() } else { unit.key() };
                    if !fresh || self.base.is_some_and(|b| b != unit.source) {
                        continue;
                    }
                    self.base.get_or_insert(unit.source);
                    self.waiting = Some(Some(unit.don));
                }
            }
            let units = &mut self.assembly.units;
            if units.first().is_some_and(|u| u.don != unit.don) {
                return self.lose(now); // the previous picture never ended
            }
            let last = unit.last;
            if units.is_empty() {
                self.assembly.bytes = 0;
            }
            self.assembly.bytes += unit.size();
            units.push(unit);
            if self.assembly.bytes > MAX_BUFFERED || last && !self.finish() {
                return self.lose(now);
            }
        }
    }

    /// Hands the complete picture to the decoder.
    fn finish(&mut self) -> bool {
        let units = std::mem::take(&mut self.assembly.units);
        let (first, base) = (&units[0], self.base.unwrap_or(units[0].source));
        let strip = first.source.wrapping_sub(base) as usize;
        let key = units.iter().any(Nal::key);
        if strip >= 16 {
            return false;
        }
        let mut data = Vec::with_capacity(units.iter().map(|u| u.data.len()).sum::<usize>() + 256);
        // Repeats after a loss may come without their parameter sets.
        if key && !units.iter().any(|u| u.kind() == 33) {
            self.assembly.sets.iter().for_each(|s| data.extend(s));
        }
        units.iter().for_each(|u| data.extend(&u.data));
        let arrived = units.iter().map(|u| u.at).max().unwrap_or(first.at);
        let queued = self.queued.fetch_add(data.len(), Ordering::Relaxed);
        let held = Held(self.queued.clone(), data.len());
        if queued + data.len() > MAX_QUEUED {
            return false; // the decoder is too far behind
        }
        let unit = Unit { strip, timestamp: first.timestamp, don: first.don, key, generation: self.generation, arrived, data, _held: held };
        match self.out.try_send(unit) {
            Ok(()) => {
                self.waiting = None;
                true
            }
            Err(TrySendError::Full(_)) => false,
            Err(TrySendError::Disconnected(_)) => true, // ending anyway
        }
    }
}

/// The Mac's side, for tests.
#[cfg(test)]
pub mod server {
    use super::*;

    /// Splits a picture (Annex B) into video packets.
    pub struct Packetizer {
        pub base: u32,
        pub seq: [u16; 16],
        pub don: u16,
    }

    impl Packetizer {
        pub fn picture(&mut self, strip: usize, timestamp: u32, data: &[u8]) -> Vec<Vec<u8>> {
            let starts: Vec<usize> = data.windows(4).enumerate().filter(|(_, w)| *w == START).map(|(i, _)| i).collect();
            let nals: Vec<&[u8]> = starts.iter().enumerate().map(|(i, s)| &data[s + 4..*starts.get(i + 1).unwrap_or(&data.len())]).collect();
            let don = self.don.to_be_bytes();
            self.don = self.don.wrapping_add(1);
            let mut bodies: Vec<Vec<u8>> = Vec::new();
            let (sets, slices): (Vec<&[u8]>, Vec<&[u8]>) = nals.iter().partition(|n| (32..35).contains(&(n[0] >> 1)));
            if !sets.is_empty() {
                let mut b = vec![48 << 1, 1, don[0], don[1]];
                for s in sets {
                    b.extend((s.len() as u16).to_be_bytes());
                    b.extend(s);
                }
                bodies.push(b);
            }
            for n in slices {
                if n.len() < 1200 {
                    bodies.push([&n[..2], &don, &n[2..]].concat());
                    continue;
                }
                let parts = n[2..].chunks(1100).count();
                for (i, part) in n[2..].chunks(1100).enumerate() {
                    let edge = ((i == 0) as u8 * 0x80) | ((i == parts - 1) as u8 * 0x40);
                    bodies.push([&[n[0] & 0x81 | 49 << 1, n[1], edge | n[0] >> 1 & 63], &don[..], part].concat());
                }
            }
            let count = bodies.len();
            bodies
                .into_iter()
                .enumerate()
                .map(|(i, b)| {
                    let seq = &mut self.seq[strip];
                    let head = [&[0x80, 100 | ((i == count - 1) as u8) << 7][..], &seq.to_be_bytes(), &timestamp.to_be_bytes(), &(self.base + strip as u32).to_be_bytes()].concat();
                    *seq = seq.wrapping_add(1);
                    [head, b].concat()
                })
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{sync_channel, Receiver as Rx};

    fn nal(kind: u8, n: usize) -> Vec<u8> {
        [&START[..], &[kind << 1, 1], &vec![0xAB; n]].concat()
    }
    fn key(n: usize) -> Vec<u8> {
        [nal(32, 20), nal(33, 30), nal(34, 10), nal(20, n)].concat()
    }

    struct Bench {
        mac: server::Packetizer,
        rx: Receiver,
        units: Rx<Unit>,
        now: Instant,
    }
    impl Bench {
        fn new() -> Self {
            let (tx, units) = sync_channel(64);
            let now = Instant::now();
            Self { mac: server::Packetizer { base: 1000, seq: [65530; 16], don: 65533 }, rx: Receiver::new(None, now, tx), units, now }
        }
        /// Packets for `n` frames of four strips.
        fn frames(&mut self, first_key: bool, n: usize) -> Vec<Vec<u8>> {
            (0..n).flat_map(|f| (0..4).map(move |s| (f, s))).collect::<Vec<_>>().into_iter().flat_map(|(f, s)| {
                let data = if first_key && f + s == 0 { key(3000) } else { nal(1, 400 * (s + 1) * 3) };
                self.mac.picture(s, f as u32 * 400, &data)
            }).collect()
        }
        fn feed(&mut self, packets: &[Vec<u8>]) -> Vec<Need> {
            packets.iter().map(|p| self.one(p)).filter(|n| *n != Need::Nothing).collect()
        }
        fn one(&mut self, p: &[u8]) -> Need {
            let seq = u16_at(p, 2);
            self.rx.step(Some((if seq < 60000 { seq as u64 + 65536 } else { seq as u64 }, p)), self.now)
        }
        fn wait(&mut self, ms: u64) -> Need {
            self.now += Duration::from_millis(ms);
            self.rx.step(None, self.now)
        }
        fn got(&mut self) -> Vec<(usize, u16)> {
            self.units.try_iter().filter(|u| u.generation == self.rx.generation).map(|u| (u.strip, u.don)).collect()
        }
    }

    #[test]
    fn swapped_packets_dont_matter() {
        let mut b = Bench::new();
        let start = b.frames(true, 1);
        assert!(b.feed(&start).is_empty());
        let mut p = b.frames(false, 2);
        for i in (0..p.len() - 1).step_by(2) {
            p.swap(i, i + 1);
        }
        assert!(b.feed(&p).is_empty());
        let want: Vec<(usize, u16)> = (0..12).map(|i| (i % 4, 65533u16.wrapping_add(i as u16))).collect();
        assert_eq!(b.got(), want);
        assert_eq!(b.rx.losses, 0);
    }

    #[test]
    fn a_picture_is_put_back_together_exactly() {
        let mut b = Bench::new();
        let data = key(5000);
        let p = b.mac.picture(0, 0, &data);
        b.feed(&p);
        assert!(b.units.try_recv().unwrap().data == data);
    }

    #[test]
    fn a_loss_is_repaired_by_a_fresh_start() {
        let mut b = Bench::new();
        let mut p = b.frames(true, 4);
        b.feed(&p.split_off(0)[..12]);
        b.rx.shown(1);
        b.got();
        // One packet of the base strip goes missing.
        let mut p = b.frames(false, 4);
        p.remove(1);
        let mut needs = b.feed(&p);
        needs.push(b.wait(15));
        needs.push(b.wait(15));
        assert_eq!(needs.iter().filter(|n| **n == Need::Refresh).count(), 1, "{needs:?}");
        assert_eq!(b.rx.generation, 2);
        assert!(b.got().is_empty(), "nothing that depends on the lost picture");
        // The fresh start comes without parameter sets.
        let p = b.mac.picture(0, 9, &nal(20, 2000));
        b.feed(&p);
        let u = b.units.try_iter().last().unwrap();
        assert!(u.key && u.generation == 2 && u.data == key(2000));
        b.rx.shown(2);
        assert_eq!(b.wait(1500), Need::Nothing);
        let p = b.frames(false, 1);
        assert!(b.feed(&p).is_empty());
        assert_eq!(b.got().len(), 4);
    }

    #[test]
    fn gives_up_in_time() {
        let mut b = Bench::new();
        assert_eq!(b.wait(4900), Need::Nothing);
        assert!(matches!(b.wait(200), Need::Stop(_)), "nothing came");
        let mut b = Bench::new();
        let p = b.frames(false, 1);
        b.feed(&p);
        assert_eq!(b.wait(5100), Need::Refresh);
        assert_eq!(b.wait(500), Need::Nothing);
        assert_eq!(b.wait(600), Need::Refresh);
        assert!(matches!(b.wait(3000), Need::Stop(_)), "no fresh start came");
    }

    #[test]
    fn a_slow_decoder_starts_over_instead_of_lagging() {
        let mut b = Bench::new();
        let p = b.frames(true, 20);
        assert!(b.feed(&p).contains(&Need::Refresh));
        assert!(b.rx.generation > 1);
    }

    /// A large piece of one picture that never ends.
    fn endless(seq: u16, don: u16) -> Vec<u8> {
        let mut p = [&[0x80, 100][..], &seq.to_be_bytes(), &[0, 0, 0, 0, 0, 0, 3, 0xe8]].concat();
        p.extend([20 << 1, 1]);
        p.extend(don.to_be_bytes());
        p.resize(60_000, 0xAB);
        p
    }

    #[test]
    fn a_picture_that_never_ends_is_dropped() {
        let mut b = Bench::new();
        let mut most = 0;
        for i in 0..1500u16 {
            b.one(&endless(i, 5));
            most = most.max(b.rx.assembly.units.iter().map(Nal::size).sum());
        }
        assert!(most > MAX_BUFFERED / 2 && most <= MAX_BUFFERED, "{most}");
        assert!(b.rx.losses > 0);
    }

    #[test]
    fn pieces_held_back_stay_small() {
        let mut order = PictureOrder::new();
        let mut out = Vec::new();
        let piece = |don, kind: u8| Nal { source: 0, timestamp: 0, don, data: [&nal(kind, 0)[..], &vec![0; 1 << 20]].concat(), last: false, at: Instant::now() };
        // Before the start.
        for _ in 0..100 {
            order.add(piece(1, 1), &mut out);
            assert!(order.early_bytes <= MAX_BUFFERED);
        }
        order.add(piece(10, 20), &mut out);
        // Waiting for the start to be completed.
        for _ in 0..100 {
            out.clear();
            order.add(piece(12, 1), &mut out);
            assert!(order.waiting_bytes <= MAX_BUFFERED);
        }
        assert!(order.skipped);
    }

    #[test]
    fn endless_new_sources_are_ignored() {
        let mut packets = PacketOrder::default();
        for source in 0..1000 {
            packets.add(source, 1, &[0; 12], Instant::now(), &mut Vec::new());
        }
        assert_eq!(packets.0.len(), MAX_SOURCES);
    }

    #[test]
    fn junk_is_harmless() {
        let mut b = Bench::new();
        for i in 0..3000u32 {
            let mut p = vec![0x80, 100, 0xff, i as u8, 0, 0, 0, 0, 0, 0, 3, 0xe8];
            p.extend((0..i % 23).map(|j| (i.wrapping_mul(2654435761) >> (j % 24)) as u8));
            b.rx.step(Some((65280 + i as u64, &p)), b.now);
        }
    }
}
