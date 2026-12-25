//! The running video: one thread receives and orders the packets and reports
//! back to the Mac, a second one decodes and fills the framebuffer.

use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{sync_channel, Receiver as Rx, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use socket2::{Domain, Socket, Type};

use super::feedback::{self, Reports};
use super::link::Watch;
use super::media::{Answer, Offer};
use super::order::{Need, Receiver, Unit};
use super::srtp::{self, header_len, Opened};
use super::stage::{Frame, Strip, Surface, ALIVE_WITHIN, REST_AFTER};
use super::{MakeDecoder, Picture};
use crate::via;
use crate::decode::check_size;
use crate::net::{Rect, Shared};

const IN_USE_BY: &str = if cfg!(target_os = "macos") {
    "by another live session or by someone who is viewing this Mac's screen"
} else {
    "probably by another live session"
};
const ANSWER_WITHIN: Duration = Duration::from_secs(5);
/// Pieces of one picture are shown together, but none waits longer than this.
const PIECE_WAIT: Duration = Duration::from_millis(17);
/// A picture that takes longer than this to decode means the decoder hangs.
const DECODE_HANG: Duration = Duration::from_secs(3);
const RESTED: &str = "the video was paused while nobody looked at it";
const NO_ANSWER: &str = "the Mac didn't answer any more";
const DECODER_STOPPED: &str = "the video decoder stopped responding";

/// What the threads share.
pub struct Control {
    pub shared: Arc<Shared>,
    tcp: TcpStream,
    watch: Arc<Watch>,
    /// Why the video ended, when it wasn't the connection's end.
    failure: Mutex<Option<String>>,
    stop: AtomicBool,
    answer: Mutex<Option<Answer>>,
    /// The screen size to expect, until the answer tells it.
    pub size: Mutex<(usize, usize)>,
    back: Mutex<Back>,
    socket: UdpSocket,
    /// Generation the decoder failed on, and the one it has shown completely.
    broken: AtomicU32,
    shown: AtomicU32,
    current: AtomicU32,
    /// When the decoder started on its current picture (ms since `epoch`), 0 = idle.
    decoding: std::sync::atomic::AtomicU64,
    epoch: Instant,
}

/// The way back to the Mac's video port.
struct Back {
    srtcp: srtp::Sender,
    to: SocketAddr,
    ssrc: u32,
}

impl Control {
    fn send(&self, message: impl FnOnce(u32) -> Vec<u8>) {
        let mut b = self.back.lock().unwrap();
        let m = message(b.ssrc);
        let p = b.srtcp.protect(&m);
        let _ = self.socket.send_to(&p, b.to);
    }

    /// Ends the connection; the first reason counts.
    pub fn fail(&self, why: impl Into<String>) {
        if !self.stop.load(Ordering::Acquire) {
            self.failure.lock().unwrap().get_or_insert(why.into());
            self.watch.ended.store(true, Ordering::Release);
            let _ = self.tcp.shutdown(std::net::Shutdown::Both);
        }
    }

    pub fn failure(&self) -> Option<String> {
        self.failure.lock().unwrap().clone()
    }

    pub fn answered(&self, a: Answer) {
        self.answer.lock().unwrap().get_or_insert(a);
    }
}

pub struct Player {
    pub control: Arc<Control>,
    threads: Vec<JoinHandle<()>>,
    /// Keeps the sound's port, so that the Mac's packets go nowhere quietly.
    _sound: Option<UdpSocket>,
    /// The way through the Tailscale device inside the iPad app, if there is one.
    _through: Option<via::Datagrams>,
}

fn bind(ip: IpAddr, port: u16) -> Result<UdpSocket> {
    let s = Socket::new(Domain::for_address(SocketAddr::new(ip, port)), Type::DGRAM, None)?;
    let _ = s.set_recv_buffer_size(4 << 20);
    // The Mac sends to the numbers it announced (5900 and 5901), so no other
    // port will do. A Mac holds them itself only while someone watches its
    // screen live, and only on the address they came to; having Screen Sharing
    // turned on doesn't take them.
    s.bind(&SocketAddr::new(ip, port).into()).with_context(|| format!("UDP port {port} is in use on this computer, {IN_USE_BY}"))?;
    s.set_read_timeout(Some(Duration::from_millis(5)))?;
    Ok(s.into())
}

impl Player {
    /// `ports`: those the Mac announced, for sound and video.
    pub fn start(shared: Arc<Shared>, tcp: &TcpStream, watch: Arc<Watch>, ports: (u16, u16), offer: &Offer, size: (usize, usize), make: MakeDecoder) -> Result<Self> {
        let (me, mut mac) = (tcp.local_addr()?.ip(), tcp.peer_addr()?);
        mac.set_port(ports.1);
        let (socket, sound, through) = match via::peer(tcp) {
            // That device drops the sound by itself: nobody asked for it.
            Some(ip) => {
                let socket = bind(me, 0)?;
                let d = via::datagrams(ip, ports.1, ports.1, &socket)?;
                mac = d.to;
                (socket, None, Some(d))
            }
            None => (bind(me, ports.1)?, bind(me, ports.0).ok(), None),
        };
        let control = Arc::new(Control {
            shared,
            tcp: tcp.try_clone()?,
            watch,
            failure: Mutex::new(None),
            stop: AtomicBool::new(false),
            answer: Mutex::new(None),
            size: Mutex::new(size),
            back: Mutex::new(Back { srtcp: srtp::Sender::new(&offer.to_mac), to: mac, ssrc: offer.ssrc }),
            socket,
            broken: AtomicU32::new(0),
            shown: AtomicU32::new(0),
            current: AtomicU32::new(1),
            decoding: Default::default(),
            epoch: Instant::now(),
        });
        let srtp = srtp::Receiver::new(&offer.from_mac);
        let (tx, rx) = sync_channel(64);
        let (c1, c2) = (control.clone(), control.clone());
        let threads = vec![
            std::thread::spawn(move || receive(&c1, srtp, tx)),
            std::thread::spawn(move || {
                if let Err(e) = play(&c2, rx, make) {
                    c2.fail(format!("{e:#}"));
                }
            }),
        ];
        Ok(Self { control, threads, _sound: sound, _through: through })
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.control.stop.store(true, Ordering::Release);
        for t in self.threads.drain(..) {
            // A hanging decoder is left behind rather than waited for.
            if self.control.decoding.load(Ordering::Acquire) != 0 {
                continue;
            }
            let _ = t.join();
        }
    }
}

fn receive(c: &Control, mut srtp: srtp::Receiver, out: std::sync::mpsc::SyncSender<Unit>) {
    let start = Instant::now();
    let mut reports = Reports::new(c.back.lock().unwrap().ssrc, start);
    // A firewall lets in only answers to what went out. So something goes
    // out first, again and again until the video is there.
    let mut punched: Option<Instant> = None;
    let mut punch = |reports: &mut Reports| {
        if punched.is_none_or(|t| t.elapsed() > Duration::from_millis(200)) {
            punched = Some(Instant::now());
            let r = reports.report(Instant::now());
            c.send(|_| r);
        }
    };
    let answer = loop {
        if c.stop.load(Ordering::Acquire) {
            return;
        }
        if let Some(a) = *c.answer.lock().unwrap() {
            break a;
        }
        if start.elapsed() > ANSWER_WITHIN {
            return c.fail("the Mac didn't answer the request for live video");
        }
        punch(&mut reports);
        std::thread::sleep(Duration::from_millis(5));
    };
    if let Some(size) = answer.canvas {
        *c.size.lock().unwrap() = size;
    }
    let mac = c.back.lock().unwrap().to;
    let mut rx = Receiver::new(answer.ssrc, Instant::now(), out);
    let (mut reported, mut rated, mut measured) = (Instant::now(), Instant::now(), start);
    let mut seen = false;
    let stage = &c.shared.stage;
    let mut paused: Option<Instant> = None;
    // Asked for a sign of life, which has to come soon.
    let (mut probes, mut probing) = (stage.probes(), None);
    let mut buf = vec![0u8; 65536];
    while !c.stop.load(Ordering::Acquire) {
        let got = match c.socket.recv_from(&mut buf) {
            Ok((n, from)) if from.ip() == mac.ip() => Some((n, from)),
            Ok(_) => None,
            // Reset: one of our packets found the Mac's port still closed.
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::ConnectionReset | ErrorKind::Interrupted) => None,
            Err(e) => return c.fail(format!("receiving the video failed: {e}")),
        };
        let now = Instant::now();
        let mut packet = None;
        if let Some((n, from)) = got {
            let p = &mut buf[..n];
            let control = n >= 2 && (200..=207).contains(&p[1]);
            let valid = if control {
                let len = srtp.rtcp(p);
                if let Some(len) = len {
                    reports.received(&p[..len], now);
                }
                len.is_some()
            } else {
                match srtp.rtp(p) {
                    Opened::Packet(len, index) => {
                        c.shared.bytes.fetch_add(n as u64, Ordering::Relaxed);
                        if p[1] & 127 == 100 && header_len(&p[..len]).is_some() {
                            reports.packet(&p[..len], index, n, now);
                            packet = Some((index, len));
                        }
                        true
                    }
                    Opened::Repeated => false,
                    Opened::Invalid => false,
                }
            };
            if valid {
                (seen, probing) = (true, None);
                c.back.lock().unwrap().to = from;
            }
        }
        let broken = c.broken.swap(0, Ordering::AcqRel);
        if broken != 0 {
            rx.broken(broken, now);
        }
        let shown = c.shown.swap(0, Ordering::AcqRel);
        if shown != 0 {
            rx.shown(shown);
        }
        // Has the decoder been at one picture for this long?
        let stuck = |limit: Duration| {
            let busy = c.decoding.load(Ordering::Acquire);
            busy != 0 && (now - c.epoch).as_millis() as u64 > busy + limit.as_millis() as u64
        };
        let probed = std::mem::replace(&mut probes, stage.probes()) != probes;
        let need = if stage.is_paused() {
            if now - *paused.get_or_insert(now) > REST_AFTER {
                return c.fail(RESTED);
            }
            probing = None;
            Need::Nothing
        } else {
            if paused.take().is_some() || (probed && seen) {
                rx.again(now);
                probing = Some(now);
                packet = None;
            }
            if probing.is_some_and(|t| now - t > ALIVE_WITHIN) {
                return c.fail(NO_ANSWER);
            }
            rx.step(packet.map(|(index, len)| (index, &buf[..len])), now)
        };
        c.current.store(rx.generation, Ordering::Release);
        match need {
            Need::Nothing => {}
            Need::Refresh => c.send(feedback::refresh),
            // Nothing can be repaired while the decoder hangs: that is the reason then.
            Need::Stop(_) if stuck(DECODE_HANG / 2) => return c.fail(DECODER_STOPPED),
            Need::Stop(why) => return c.fail(why),
        }
        if !seen {
            punch(&mut reports);
        } else if now - reported >= Duration::from_secs(1) {
            reported = now;
            let r = reports.report(now);
            c.send(|_| r);
        }
        if now - rated >= Duration::from_millis(50) {
            rated = now;
            if let Some(r) = reports.rate(now) {
                c.send(|_| r);
            }
        }
        if stuck(DECODE_HANG) {
            return c.fail(DECODER_STOPPED);
        }
        if now - measured >= Duration::from_secs(1) {
            measured = now;
            if let Some(rtt) = crate::connect::link_rtt(&c.tcp) {
                c.shared.rtt_us.store(rtt.as_micros() as u64, Ordering::Relaxed);
            }
        }
    }
}

/// A decoded strip, waiting for the rest of its picture.
struct Piece {
    strip: usize,
    image: Image,
}

enum Image {
    /// Copied and turned into colours, for the framebuffer.
    Colours(Vec<u32>),
    /// As the decoder made it.
    Surface(Surface),
}

/// The screen as it is being put together.
#[derive(Default)]
struct Canvas {
    w: usize,
    h: usize,
    /// Height of a strip, and how many the screen has.
    strip: usize,
    count: usize,
    pieces: Vec<Piece>,
    spare: Vec<Vec<u32>>,
    /// What each strip shows, when the app draws them itself.
    surfaces: Vec<Option<Surface>>,
    /// When the newest piece came in.
    arrived: Option<Instant>,
    timestamp: Option<u32>,
    /// Strips of the current picture, as bits.
    seen: u32,
    /// The whole screen was shown at least once.
    ready: bool,
    /// The last picture had every strip, so this one probably will too.
    moving: bool,
    due: Option<Instant>,
    counted: Option<u32>,
}

impl Canvas {
    fn all(&self) -> u32 {
        (1 << self.count) - 1
    }

    /// Put the waiting pieces on the screen.
    fn show(&mut self, shared: &Shared) {
        self.due = None;
        if self.pieces.is_empty() {
            return;
        }
        let mut areas = Vec::new();
        self.surfaces.resize(self.count, None);
        for p in self.pieces.drain(..) {
            let y = p.strip * self.strip;
            let h = self.strip.min(self.h - y);
            areas.push(Rect { x: 0, y, w: self.w, h });
            match p.image {
                Image::Surface(s) => self.surfaces[p.strip] = Some(s),
                Image::Colours(pixels) => {
                    let mut fb = shared.fb.lock().unwrap();
                    if (fb.width, fb.height) != (self.w, self.h) {
                        fb.resize(self.w, self.h);
                    }
                    fb.blit(0, y, self.w, h, &pixels);
                    drop(fb);
                    self.spare.push(pixels);
                }
            }
        }
        // Complete from the first time on, see `ready`.
        let strips: Vec<Strip> = self.surfaces.iter().enumerate().filter_map(|(i, s)| Some(Strip { y: i * self.strip, h: self.strip.min(self.h - i * self.strip), surface: s.clone()? })).collect();
        if let Some(arrived) = self.arrived.filter(|_| strips.len() == self.count) {
            shared.stage.show(Frame { w: self.w, h: self.h, strips, arrived });
        }
        if self.counted != self.timestamp {
            self.counted = self.timestamp;
            shared.pictures.fetch_add(1, Ordering::Relaxed);
        }
        shared.damage(&mut areas);
    }

    /// Returns true when the screen became complete.
    fn add(&mut self, unit: &Unit, picture: &Picture, shared: &Shared) -> bool {
        if self.timestamp != Some(unit.timestamp) {
            if self.ready {
                self.show(shared);
            }
            self.moving = self.seen == self.all();
            (self.timestamp, self.seen) = (Some(unit.timestamp), 0);
        }
        if unit.strip >= self.count {
            return false; // below the screen's edge
        }
        self.seen |= 1 << unit.strip;
        self.arrived = self.arrived.max(Some(unit.arrived));
        let image = match picture.surface().filter(|_| shared.stage.is_direct()) {
            Some(s) => Image::Surface(s),
            None => {
                let mut pixels = self.spare.pop().unwrap_or_default();
                pixels.resize(self.w * self.strip, 0);
                let rows = self.strip.min(self.h - unit.strip * self.strip);
                for (y, row) in pixels.chunks_exact_mut(self.w).take(rows).enumerate() {
                    picture.row(y, row);
                }
                Image::Colours(pixels)
            }
        };
        self.pieces.retain(|p| p.strip != unit.strip);
        self.pieces.push(Piece { strip: unit.strip, image });
        if !self.ready {
            self.ready = self.pieces.len() == self.count;
            if self.ready {
                self.show(shared);
            }
            return self.ready;
        }
        if !self.moving || self.seen == self.all() {
            self.show(shared);
        } else {
            self.due.get_or_insert_with(|| Instant::now() + PIECE_WAIT);
        }
        false
    }
}

fn play(c: &Control, units: Rx<Unit>, make: MakeDecoder) -> Result<()> {
    let mut decoder = make()?;
    let (mut picture, mut canvas) = (Picture::default(), Canvas::default());
    let mut generation = 0;
    let mut resting = false;
    loop {
        let rest = c.shared.stage.is_paused();
        if rest && !resting {
            // Gives the memory back, and an iPad in the background may not
            // use its decoder anyway.
            decoder.reset()?;
            (picture, canvas) = (Picture::default(), Canvas { counted: canvas.counted, ..Canvas::default() });
            c.shared.stage.clear();
        }
        resting = rest;
        let wait = canvas.due.map_or(Duration::from_millis(100), |t| t.saturating_duration_since(Instant::now()));
        let unit = match units.recv_timeout(wait) {
            Ok(u) => u,
            Err(RecvTimeoutError::Timeout) => {
                if canvas.due.is_some() {
                    canvas.moving = false;
                    canvas.show(&c.shared);
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        if c.stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if resting || unit.generation != c.current.load(Ordering::Acquire) {
            continue;
        }
        if unit.generation != generation {
            if !unit.key {
                continue;
            }
            if generation != 0 {
                decoder.reset()?;
            }
            generation = unit.generation;
            canvas = Canvas { counted: canvas.counted, ..Canvas::default() };
        }
        let started = Instant::now();
        c.decoding.store((started - c.epoch).as_millis().max(1) as u64, Ordering::Release);
        let decoded = decoder.decode(&unit.data, &mut picture);
        c.decoding.store(0, Ordering::Release);
        if let Err(e) = decoded {
            eprintln!("Live video: {e:#}");
            c.broken.store(generation, Ordering::Release);
            continue;
        }
        c.send(|ssrc| feedback::decoded(ssrc, unit.don));
        if canvas.w == 0 {
            let (w, h) = *c.size.lock().unwrap();
            anyhow::ensure!(w > 0 && h > 0 && picture.h >= 16, "the Mac didn't tell its screen size");
            let h = (h as f64 * picture.w as f64 / w as f64).round() as usize;
            check_size(picture.w, h)?;
            (canvas.w, canvas.h, canvas.strip, canvas.count) = (picture.w, h, picture.h, h.div_ceil(picture.h));
            anyhow::ensure!((1..=16).contains(&canvas.count), "an unexpected video layout");
        }
        anyhow::ensure!((picture.w, picture.h) == (canvas.w, canvas.strip), "the size of the video changed");
        if canvas.add(&unit, &picture, &c.shared) {
            c.shown.store(generation, Ordering::Release);
        }
        c.shared.receive_us.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_in_use_is_explained() {
        let me = IpAddr::from([127, 0, 0, 1]);
        let other = UdpSocket::bind((me, 0)).unwrap();
        let port = other.local_addr().unwrap().port();
        let why = format!("{:#}", bind(me, port).unwrap_err());
        assert!(why.contains(&format!("UDP port {port} is in use")) && why.contains("another live session"), "{why}");
    }

    #[test]
    fn pieces_of_a_moving_picture_appear_together() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let shared = Shared::new(4, 64, TcpStream::connect(l.local_addr().unwrap()).unwrap());
        shared.take_damage();
        let mut p = Picture::default();
        p.set(4, 16, 4, 16, &[128; 192]);
        let mut c = Canvas { w: 4, h: 60, strip: 16, count: 4, ..Canvas::default() };
        let mut add = |strip, timestamp| {
            let done = c.add(&Unit { strip, timestamp, don: 0, key: false, generation: 1, arrived: Instant::now(), data: vec![], _held: Default::default() }, &p, &shared);
            (done, shared.take_damage().iter().map(|r| r.h).sum::<usize>())
        };
        // Nothing until the screen is complete, and the last strip is cut.
        assert_eq!([add(0, 0), add(1, 0), add(2, 0), add(3, 0)], [(false, 0), (false, 0), (false, 0), (true, 60)]);
        // Everything moves: wait for all of it.
        assert_eq!([add(0, 1), add(1, 1), add(3, 1), add(2, 1)], [(false, 0), (false, 0), (false, 0), (false, 60)]);
        // The next picture has only two; they go out with the one after.
        assert_eq!([add(0, 2), add(1, 2), add(1, 3)], [(false, 0), (false, 0), (false, 32 + 16)]);
        // Small changes: at once.
        assert_eq!([add(2, 4), add(3, 4)], [(false, 16), (false, 12)]);
        assert_eq!(shared.pictures.load(Ordering::Relaxed), 5);
        let fb = shared.fb.lock().unwrap();
        assert_eq!((fb.width, fb.height, fb.pixels[4 * 59]), (4, 60, 0x808080));
    }
}
