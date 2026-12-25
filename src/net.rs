//! Background thread that reads server messages and updates the framebuffer.

use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::decode::{check_rect, check_screen, decode_cursor, decode_hextile_into, decode_raw_into, trim, Cursor, Framebuffer, Pix, Zrle};
use crate::pace::{Pace, Pacer};
use crate::rfb::{self, read_i32, read_u16, read_u32, read_u8, skip};
use crate::tuning::Tuning;

/// A message on its way to the server.
pub enum Out {
    /// In the classic protocol (possibly several in one buffer).
    Classic(Vec<u8>),
    /// Already in the form this connection uses.
    Exact(Vec<u8>),
}

impl Out {
    /// What it takes while waiting, counting the upkeep of a tiny message.
    fn cost(&self) -> usize {
        match self {
            Out::Classic(m) | Out::Exact(m) => m.len().saturating_add(64),
        }
    }
}

/// Most that may wait to be sent. Keys and mouse moves never come near this: a
/// server has to stop reading while it keeps us replying.
const MAX_BACKLOG: usize = 16 << 20;
const STALLED: &str = "the server stopped accepting data while still asking for replies, so the session was ended";

/// The way to the writer thread, and what is waiting on it.
struct Writer {
    tx: Sender<Out>,
    backlog: Arc<AtomicUsize>,
}

pub enum NetEvent {
    Bell,
    Clipboard(String),
    Closed(Option<String>),
}

/// A changed screen area, so the UI only copies what changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

impl Rect {
    fn union(self, o: Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let x2 = (self.x + self.w).max(o.x + o.w);
        let y2 = (self.y + self.h).max(o.y + o.h);
        Rect { x, y, w: x2 - x, h: y2 - y }
    }
}

pub struct Shared {
    pub fb: Mutex<Framebuffer>,
    damage: Mutex<Vec<Rect>>,
    /// `Some` once the server sends a cursor shape: we then draw it locally.
    pub cursor: Mutex<Option<Cursor>>,
    pub cursor_changed: AtomicBool,
    /// Messages go to a writer thread, so a stalled network never blocks
    /// the window (or the reader).
    writer: Mutex<Option<Writer>>,
    /// The session was closed because too much was waiting to be sent.
    stalled: AtomicBool,
    outbox: Mutex<Vec<u8>>,
    /// Called when the picture or cursor changed (lets a GUI sleep until needed).
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Set by `close`: the session ends instead of reconnecting.
    closed: AtomicBool,
    /// Connected in live video mode (see `hp`).
    pub live: AtomicBool,
    hidden: AtomicBool,
    /// For live video on an iPad.
    pub stage: crate::hp::Stage,
    /// A handle on the current socket, so `close` can unblock the reader.
    sock: Mutex<Option<TcpStream>>,
    pacer: Mutex<Option<Arc<Pacer>>>,
    /// Pictures received so far, and the link's current round trip.
    pub pictures: AtomicU64,
    pub rtt_us: AtomicU64,
    /// Totals, for the figures in the connection log.
    pub bytes: AtomicU64,
    pub receive_us: AtomicU64,
    /// For tests with a simulated link, whose delay the system can't see.
    #[doc(hidden)]
    pub simulated_rtt_us: AtomicU64,
}

/// Counts what passes through.
struct Counted(TcpStream, Arc<Shared>);
impl Read for Counted {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.bytes.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

/// More separate changes than this are handled as one area.
const MAX_AREAS: usize = 48;
/// Show at least part of a picture that takes longer than this to come in.
const SHOW_PART: Duration = Duration::from_millis(150);

impl Shared {
    pub fn new(width: usize, height: usize, writer: TcpStream) -> Self {
        let s = Self::detached(width, height);
        s.attach(writer);
        s
    }

    /// Without a connection yet.
    pub fn detached(width: usize, height: usize) -> Self {
        Self {
            fb: Mutex::new(Framebuffer::new(width, height)),
            damage: Mutex::new(vec![Rect { x: 0, y: 0, w: width, h: height }]),
            cursor: Mutex::new(None),
            cursor_changed: AtomicBool::new(false),
            writer: Mutex::new(None),
            stalled: AtomicBool::new(false),
            outbox: Mutex::new(Vec::new()),
            wake: Mutex::new(None),
            closed: AtomicBool::new(false),
            live: AtomicBool::new(false),
            hidden: AtomicBool::new(false),
            stage: Default::default(),
            sock: Mutex::new(None),
            pacer: Mutex::new(None),
            pictures: AtomicU64::new(0),
            rtt_us: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            receive_us: AtomicU64::new(0),
            simulated_rtt_us: AtomicU64::new(0),
        }
    }

    /// Point outgoing messages at a (new) connection. The previous writer
    /// thread ends when its channel is dropped.
    pub fn attach(&self, stream: TcpStream) {
        self.attach_with(stream, false, |m| match m {
            Out::Classic(m) | Out::Exact(m) => m,
        });
    }

    /// `wire` turns each message into what goes over the line.
    pub fn attach_with(&self, stream: TcpStream, live: bool, mut wire: impl FnMut(Out) -> Vec<u8> + Send + 'static) {
        *self.sock.lock().unwrap() = stream.try_clone().ok();
        let (tx, rx) = mpsc::channel::<Out>();
        let backlog = Arc::new(AtomicUsize::new(0));
        let waiting = backlog.clone();
        std::thread::spawn(move || {
            let mut stream = stream;
            for msg in rx {
                // The one being sent no longer counts, so that one large
                // clipboard doesn't use up the allowance.
                waiting.fetch_sub(msg.cost(), Ordering::AcqRel);
                if stream.write_all(&wire(msg)).is_err() {
                    break;
                }
            }
        });
        *self.writer.lock().unwrap() = Some(Writer { tx, backlog });
        self.live.store(live, Ordering::Release);
        // Closed in the meantime: `close` didn't see this connection.
        if self.is_closed() {
            self.close();
        }
    }

    /// Send a message (asynchronously, in order).
    pub fn send(&self, msg: &[u8]) {
        self.post(Out::Classic(msg.to_vec()));
    }

    /// Send a message that only this kind of connection understands.
    pub fn send_exact(&self, msg: &[u8]) {
        self.post(Out::Exact(msg.to_vec()));
    }

    /// Hands a message to the writer. Nothing is dropped or reordered: if too
    /// much is already waiting, the whole session ends.
    fn post(&self, msg: Out) {
        {
            let writer = self.writer.lock().unwrap();
            let Some(w) = writer.as_ref() else { return };
            if w.backlog.load(Ordering::Acquire) <= MAX_BACKLOG {
                w.backlog.fetch_add(msg.cost(), Ordering::AcqRel);
                let _ = w.tx.send(msg);
                return;
            }
        }
        self.stalled.store(true, Ordering::Release);
        self.close();
    }

    /// Why the session was closed, if it wasn't the user's doing.
    pub fn close_reason(&self) -> Option<String> {
        self.stalled.load(Ordering::Acquire).then(|| STALLED.to_string())
    }

    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    /// Put text on the server's clipboard. False if it can't take this text.
    pub fn send_clipboard(&self, text: &str) -> bool {
        if self.is_live() {
            crate::hp::set_clipboard(self, text);
            return true;
        }
        // The classic protocol only carries Latin-1.
        let fits = text.chars().all(|c| (c as u32) < 256);
        if fits {
            self.send(&rfb::cut_text(text));
        }
        fits
    }

    pub fn set_cursor(&self, c: Cursor) {
        let mut now = self.cursor.lock().unwrap();
        // Macs can send the same shape with every picture.
        if now.as_ref() == Some(&c) {
            return;
        }
        *now = Some(c);
        drop(now);
        self.cursor_changed.store(true, Ordering::Release);
        self.wake();
    }

    /// Keyboard or mouse input: send it, and expect the screen to change.
    pub fn input(&self, msg: &[u8]) {
        self.send(msg);
        if let Some(p) = self.pacer.lock().unwrap().as_ref() {
            p.active();
        }
    }

    /// Nobody is looking: save the bandwidth for the tab that is in front.
    pub fn set_hidden(&self, hidden: bool) {
        self.hidden.store(hidden, Ordering::Release);
        if let Some(p) = self.pacer.lock().unwrap().as_ref() {
            p.set_hidden(hidden);
        }
    }

    /// Hand over changed areas. Kept apart, so that a blinking cursor and a
    /// clock in opposite corners don't redraw the whole screen.
    pub fn damage(&self, areas: &mut Vec<Rect>) {
        if areas.is_empty() {
            return;
        }
        {
            let mut d = self.damage.lock().unwrap();
            d.append(areas);
            if d.len() > MAX_AREAS {
                let all = d.drain(..).reduce(Rect::union);
                d.extend(all);
            }
        }
        // Live video keeps coming, but nobody needs to draw it.
        if !self.hidden.load(Ordering::Acquire) {
            self.wake();
        }
    }

    /// Register a callback fired (from the network thread) when there is something new to draw.
    pub fn set_wake(&self, f: Arc<dyn Fn() + Send + Sync>) {
        *self.wake.lock().unwrap() = Some(f);
    }

    pub fn wake(&self) {
        let f = self.wake.lock().unwrap().clone();
        if let Some(f) = f {
            f();
        }
    }

    /// End the session for good: no reconnect, sockets are shut down.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
        if let Some(s) = self.sock.lock().unwrap().take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        *self.writer.lock().unwrap() = None;
    }

    /// The device's network changed. If its own address of this connection is
    /// gone, a new connection starts at once, not when the old one times out.
    pub fn network_changed(&self) {
        let sock = self.sock.lock().unwrap();
        if let Some((s, at)) = sock.as_ref().and_then(|s| Some((s, s.local_addr().ok()?))) {
            let mut at = at;
            at.set_port(0);
            if std::net::UdpSocket::bind(at).is_err() {
                self.stage.set_restart("the network changed");
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        drop(sock);
        self.stage.probe();
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn damage_all(&self) {
        let (w, h) = {
            let fb = self.fb.lock().unwrap();
            (fb.width, fb.height)
        };
        *self.damage.lock().unwrap() = vec![Rect { x: 0, y: 0, w, h }];
        self.wake();
    }

    pub fn take_damage(&self) -> Vec<Rect> {
        std::mem::take(&mut *self.damage.lock().unwrap())
    }

    /// Queue a message; everything queued in one frame goes out in a single
    /// packet via `flush` (fewer packets = less overhead on slow links).
    pub fn queue(&self, msg: &[u8]) {
        if let Ok(mut o) = self.outbox.lock() {
            o.extend_from_slice(msg);
        }
    }

    pub fn flush(&self) {
        let data = match self.outbox.lock() {
            Ok(mut o) if !o.is_empty() => std::mem::take(&mut *o),
            _ => return,
        };
        self.input(&data);
    }

    pub fn clear_outbox(&self) {
        if let Ok(mut o) = self.outbox.lock() {
            o.clear();
        }
    }
}

/// Largest clipboard text accepted from the server.
const MAX_CLIPBOARD: u64 = 8 << 20;
/// Events are queued until the window takes them, so a server that floods
/// them must not be able to fill memory. Per `FLOOD_WINDOW`:
const FLOOD_WINDOW: Duration = Duration::from_secs(1);
const MAX_BELLS: u32 = 10;
const MAX_CLIPS: u32 = 20;
const MAX_CLIP_BYTES: u64 = 2 * MAX_CLIPBOARD;

/// What has been passed on in the current window of time.
pub(crate) struct Flood {
    max_bytes: u64,
    since: Instant,
    bells: u32,
    clips: u32,
    clip_bytes: u64,
}

impl Flood {
    /// `max_bytes` of clipboard text at most.
    pub(crate) fn new(max_bytes: u64) -> Self {
        Self { max_bytes, since: Instant::now(), bells: 0, clips: 0, clip_bytes: 0 }
    }

    fn renew(&mut self) {
        if self.since.elapsed() >= FLOOD_WINDOW {
            *self = Self::new(self.max_bytes);
        }
    }

    pub(crate) fn bell(&mut self) -> bool {
        self.renew();
        self.bells = self.bells.saturating_add(1);
        self.bells <= MAX_BELLS
    }

    pub(crate) fn clipboard(&mut self, len: u64) -> bool {
        self.renew();
        self.clips = self.clips.saturating_add(1);
        self.clip_bytes = self.clip_bytes.saturating_add(len);
        self.clips <= MAX_CLIPS && self.clip_bytes <= self.max_bytes
    }
}

pub fn spawn_reader(stream: TcpStream, shared: Arc<Shared>, tx: Sender<NetEvent>, tuning: Tuning, rtt: Duration) {
    std::thread::spawn(move || {
        let link = stream.try_clone().ok();
        let mut r = BufReader::with_capacity(1 << 17, Counted(stream, shared.clone()));
        let res = read_to_end(&mut r, &shared, &tx, &tuning, rtt, link);
        let _ = tx.send(NetEvent::Closed(res.err().map(|e| crate::session::why(&e))));
    });
}

/// Handles server messages until the stream fails or ends. Public so it can be
/// tested with made-up data.
#[doc(hidden)]
pub fn read_to_end<R: Read>(r: &mut R, shared: &Arc<Shared>, tx: &Sender<NetEvent>, tuning: &Tuning, rtt: Duration, link: Option<TcpStream>) -> Result<()> {
    let res = reader_loop(r, shared, tx, tuning, rtt, link);
    if let Some(p) = shared.pacer.lock().unwrap().take() {
        p.stop();
    }
    res
}

fn reader_loop<R: Read>(r: &mut R, shared: &Arc<Shared>, tx: &Sender<NetEvent>, tuning: &Tuning, rtt: Duration, link: Option<TcpStream>) -> Result<()> {
    let pix = Pix::new(tuning.pf);
    let mut zrle = Zrle::new();
    let mut px = Vec::new();
    let (mut fbw, mut fbh) = {
        let fb = shared.fb.lock().unwrap();
        (fb.width as u16, fb.height as u16)
    };

    // Ask for the whole screen; from then on the pacer asks for changes.
    shared.rtt_us.store(rtt.as_micros() as u64, Ordering::Relaxed);
    shared.send(&rfb::update_request(false, 0, 0, fbw, fbh));
    let pacer = Pacer::start(Pace::new(tuning.min_frame, rtt, Instant::now()), (fbw, fbh), shared.clone(), link);
    *shared.pacer.lock().unwrap() = Some(pacer.clone());
    let mut areas = Vec::new();
    let mut flood = Flood::new(MAX_CLIP_BYTES);

    loop {
        let quiet = Instant::now();
        let msg = read_u8(r).context("connection closed")?;
        let started = Instant::now();
        match msg {
            0 => {
                pacer.arriving();
                let _pad = read_u8(r)?;
                let n = read_u16(r)?;
                let mut full_refresh = false;
                let mut shown = started;
                for _ in 0..n {
                    // Stop working through a long update nobody wants.
                    if shared.is_closed() {
                        bail!("closed");
                    }
                    let x = read_u16(r)? as usize;
                    let y = read_u16(r)? as usize;
                    let w = read_u16(r)? as usize;
                    let h = read_u16(r)? as usize;
                    let enc = read_i32(r)?;
                    if matches!(enc, rfb::ENC_RAW | rfb::ENC_HEXTILE | rfb::ENC_ZRLE | rfb::ENC_COPYRECT) {
                        check_rect(x, y, w, h, fbw as usize, fbh as usize)?;
                    }
                    let mut damaged = true;
                    let decoded = match enc {
                        rfb::ENC_RAW => decode_raw_into(r, w, h, &pix, &mut px).map(|_| true)?,
                        rfb::ENC_HEXTILE => decode_hextile_into(r, w, h, &pix, &mut px).map(|_| true)?,
                        rfb::ENC_ZRLE => zrle.decode_into(r, w, h, &pix, &mut px).map(|_| true)?,
                        rfb::ENC_COPYRECT => {
                            let sx = read_u16(r)? as usize;
                            let sy = read_u16(r)? as usize;
                            check_rect(sx, sy, w, h, fbw as usize, fbh as usize)?;
                            shared.fb.lock().unwrap().copy_rect(sx, sy, x, y, w, h);
                            false
                        }
                        rfb::ENC_CURSOR => {
                            // x/y carry the hotspot for this pseudo-encoding.
                            let c = decode_cursor(r, x, y, w, h, &pix)?;
                            shared.set_cursor(c);
                            continue;
                        }
                        rfb::ENC_DESKTOP_SIZE => {
                            check_screen(w, h)?;
                            areas.clear();
                            shared.fb.lock().unwrap().resize(w, h);
                            fbw = w as u16;
                            fbh = h as u16;
                            full_refresh = true;
                            shared.damage_all();
                            damaged = false;
                            false
                        }
                        other => bail!("server sent unsupported encoding {other}"),
                    };
                    if decoded {
                        shared.fb.lock().unwrap().blit(x, y, w, h, &px);
                        trim(&mut px);
                    }
                    if damaged {
                        areas.push(Rect { x, y, w, h });
                    }
                    if shown.elapsed() > SHOW_PART {
                        shared.damage(&mut areas);
                        shown = Instant::now();
                    }
                }
                // Counted first: the window may draw it at once.
                if n > 0 {
                    shared.pictures.fetch_add(1, Ordering::Relaxed);
                    shared.receive_us.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
                }
                // All at once, so the window never shows half a picture.
                shared.damage(&mut areas);
                if full_refresh {
                    pacer.resized((fbw, fbh));
                    shared.send(&rfb::update_request(false, 0, 0, fbw, fbh));
                }
                pacer.picture(started - quiet, started.elapsed(), n > 0);
            }
            1 => {
                // SetColourMapEntries: not used with true colour, skip it.
                let _pad = read_u8(r)?;
                let _first = read_u16(r)?;
                let count = read_u16(r)?;
                skip(r, count as u64 * 6)?;
            }
            2 => {
                if flood.bell() {
                    let _ = tx.send(NetEvent::Bell);
                }
            }
            3 => {
                skip(r, 3)?;
                let len = read_u32(r)? as u64;
                if len > MAX_CLIPBOARD || !flood.clipboard(len) {
                    skip(r, len)?; // ignore it, keep the session
                    continue;
                }
                let mut bytes = Vec::new();
                r.take(len).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != len {
                    bail!("connection closed");
                }
                // Latin-1 -> String
                let text: String = bytes.iter().map(|&b| b as char).collect();
                let _ = tx.send(NetEvent::Clipboard(text));
            }
            other => bail!("unknown server message type {other}"),
        }
    }
}

#[cfg(test)]
mod backlog_tests {
    use super::*;
    use std::net::TcpListener;

    fn pair() -> (Shared, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (Shared::new(4, 4, ours), l.accept().unwrap().0)
    }

    #[test]
    fn a_server_that_never_reads_cannot_grow_the_queue_without_end() {
        let (shared, _theirs) = pair();
        let msg = [0u8; 1024];
        // Far more than the allowance and any socket buffer together.
        for _ in 0..(8 * MAX_BACKLOG / msg.len()) {
            shared.send(&msg);
            if shared.is_closed() {
                break;
            }
        }
        assert!(shared.is_closed());
        assert_eq!(shared.close_reason().as_deref(), Some(STALLED));
    }

    #[test]
    fn a_slow_server_still_gets_everything_in_order() {
        let (shared, mut theirs) = pair();
        // One paste larger than the allowance, then input behind it.
        let paste = vec![7u8; MAX_BACKLOG + 1];
        shared.send(&paste);
        std::thread::sleep(Duration::from_millis(100));
        for i in 0..10_000u32 {
            shared.send(&i.to_be_bytes());
        }
        let mut got = vec![0; paste.len() + 40_000];
        theirs.read_exact(&mut got).unwrap();
        assert!(got[..paste.len()] == paste[..]);
        for (i, m) in got[paste.len()..].as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(*m, (i as u32).to_be_bytes());
        }
        assert!(!shared.is_closed() && shared.close_reason().is_none());
    }
}
