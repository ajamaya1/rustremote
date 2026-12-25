//! The control connection of a live session: login, encryption, screen layout,
//! pointer shapes, clipboard, keyboard and mouse.

use std::io::{BufReader, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use flate2::read::{ZlibDecoder, ZlibEncoder};
use flate2::Compression;

use super::auth::{self, Fields};
use super::media;
use super::play::Player;
use super::record::{RecordReader, Records, MAX_BODY};
use super::srtp::u16_at;
use super::MakeDecoder;
use crate::decode::{check_size, Cursor};
use crate::login::{Limit, Timed};
use crate::net::{Flood, NetEvent, Out, Shared};
use crate::rfb::{self, read_u16, read_u32, read_u8, read_vec, skip};

/// The Mac announces its video within this time.
const ANNOUNCED_WITHIN: Duration = Duration::from_secs(4);
const MAX_CURSOR: usize = 1024;
/// Memory for remembered pointer shapes, and how many.
const MAX_CURSOR_CACHE: usize = 32 << 20;
const MAX_SHAPES: usize = 256;
const MAX_CLIPBOARD: usize = 32 << 20;
/// Kinds of content in one clipboard message; a Mac sends a handful.
const MAX_FLAVOURS: usize = 1024;
pub const TEXT: &str = "public.utf8-plain-text";
/// Part of the message when the session should simply start again.
pub const RESIZED: &str = "the Mac's screen changed";

pub const ENC_VIDEO: u32 = 0x3f2;
const ENC_KEYS: u32 = 0x44f;
const ENC_CURSOR: u32 = 0x450;
const ENC_LAYOUT: u32 = 0x451;

/// When to stop waiting for the Mac. Shutting a socket down doesn't always
/// wake the thread that reads from it.
pub struct Watch {
    pub ended: AtomicBool,
    pub(super) shared: OnceLock<Arc<Shared>>,
    pub(super) until: Mutex<Option<Instant>>,
}

struct Patient(TcpStream, Arc<Watch>);
impl Read for Patient {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            if self.1.ended.load(Ordering::Acquire) || self.1.shared.get().is_some_and(|s| s.is_closed()) {
                return Ok(0);
            }
            // Checked even while data keeps coming: a server could send
            // forever without getting anywhere.
            if self.1.until.lock().unwrap().is_some_and(|t| Instant::now() > t) {
                return Err(std::io::Error::new(ErrorKind::TimedOut, "the Mac took too long"));
            }
            match self.0.read(buf) {
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                r => return r,
            }
        }
    }
}

/// A logged-in connection whose encryption is running.
pub struct Connection {
    pub(super) stream: TcpStream,
    reader: BufReader<Patient>,
    watch: Arc<Watch>,
    records: Records,
    bytes_per_pixel: u64,
    pub size: (u16, u16),
    pub name: String,
    pub rtt: Duration,
    /// Which Mac this is, for `super::failed`.
    pub key: String,
    pub make: MakeDecoder,
}

pub fn connect(s: TcpStream, user: &str, password: &str, key: String, make: MakeDecoder) -> Result<Connection> {
    connect_within(s, user, password, key, make, &Limit::new(Default::default()))
}

/// The sequence up to the first encryption keys, all in the clear. Ends when
/// `limit` says so.
pub fn connect_within(stream: TcpStream, user: &str, password: &str, key: String, make: MakeDecoder, limit: &Limit) -> Result<Connection> {
    let mut s = Timed::new(&stream, limit)?;
    let mut version = [0; 12];
    s.read_exact(&mut version).context("reading server protocol version")?;
    ensure!(version == *b"RFB 003.889\n", "this isn't a Mac with live video");
    s.write_all(&version)?;
    let n = read_u8(&mut s)? as usize;
    let types = read_vec(&mut s, n)?;
    ensure!(types.contains(&auth::SECURITY_TYPE), "this Mac doesn't offer the login that live video needs");
    let wrap = auth::login(&mut s, user, password, &|| limit.check())?;

    let sent = Instant::now();
    s.write_all(&[0xc1])?;
    let size = (read_u16(&mut s)?, read_u16(&mut s)?);
    let rtt = sent.elapsed();
    let format = read_vec(&mut s, 16)?;
    ensure!(matches!(format[0], 8 | 16 | 32), "an unknown pixel format");
    check_size(size.0 as usize, size.1 as usize)?;
    let n = read_u32(&mut s)? as usize;
    ensure!(n <= 1 << 16, "server sent an oversized text field");
    // The name follows a block of binary data.
    let name = read_vec(&mut s, n)?;
    let name = name.rsplit(|b| *b == 0).next().unwrap_or_default();
    let name = String::from_utf8_lossy(name).chars().map(|c| if c.is_control() { ' ' } else { c }).collect();

    // What we are, then: please encrypt.
    let mut info = [0u8; 66];
    (info[0], info[3], info[5], info[36]) = (0x21, 62, 1, 0x80 >> 4);
    s.write_all(&info)?;
    s.write_all(&[0x12, 0, 0, 1, 0, 1, 0, 1, 0, 0, 0, 1])?;
    s.write_all(&[0x12, 0, 0, 2, 0, 1, 0, 0])?;
    let until = Mutex::new(Some(Instant::now() + Duration::from_secs(10)));
    let watch = Arc::new(Watch { ended: AtomicBool::new(false), shared: OnceLock::new(), until });
    let mut reader = BufReader::with_capacity(1 << 16, Patient(stream.try_clone()?, watch.clone()));
    let mut head = [0; 4];
    loop {
        reader.read_exact(&mut head)?;
        if head[0] != 0x14 {
            break;
        }
        skip(&mut reader, u16_at(&head, 2) as u64)?;
    }
    let rect = read_vec(&mut reader, 12)?;
    ensure!(head[0] == 0 && u16_at(&head, 2) == 1 && rect[..8] == [0; 8] && rect[8..] == ENC_KEYS.to_be_bytes(), "the Mac didn't start the encryption");
    let mut records = Records::new(&wrap);
    records.install(&read_vec(&mut reader, 36)?)?;
    Ok(Connection { stream, reader, watch, records, bytes_per_pixel: format[0] as u64 / 8, size, name, rtt, key, make })
}

// --------------------------------------------------------------- outgoing --

/// The video can be smaller than the Mac's screen, where the mouse moves.
/// Four 16-bit numbers: size of the video, size of the screen.
#[derive(Clone)]
pub(super) struct Scale(pub(super) Arc<AtomicU64>);
impl Scale {
    fn set(&self, video: (usize, usize), screen: (usize, usize)) {
        let v = [video.0, video.1, screen.0, screen.1].iter().fold(0u64, |a, b| a << 16 | (*b).min(65535) as u64);
        self.0.store(v, Ordering::Relaxed);
    }
    fn screen(&self, x: u16, y: u16) -> [u8; 4] {
        let v = self.0.load(Ordering::Relaxed);
        let part = |i: u32| v >> (16 * i) & 0xffff;
        let map = |n: u16, from: u64, to: u64| if from == 0 || from == to { n } else { (n as u64 * to / from).min(65535) as u16 };
        let (x, y) = (map(x, part(3), part(1)), map(y, part(2), part(0)));
        let mut b = [0; 4];
        b[..2].copy_from_slice(&x.to_be_bytes());
        b[2..].copy_from_slice(&y.to_be_bytes());
        b
    }
}

/// Scrolling by `points` (right and down are negative), at a place.
pub fn scroll(x: u16, y: u16, dx: i32, dy: i32) -> Vec<u8> {
    let mut m = vec![0u8; 58];
    (m[0], m[3], m[5], m[7], m[53]) = (0x17, 54, 1, 0x0b, 2);
    for (axis, points) in [(0, dx), (1, dy)] {
        let points = points.clamp(-30000, 30000);
        // Lines of ten points; even a small step counts as one.
        let lines = if points.abs() < 10 { points.signum() } else { points / 10 };
        m[8 + 2 * axis..][..2].copy_from_slice(&(lines as i16).to_be_bytes());
        m[14 + 4 * axis..][..4].copy_from_slice(&((points as i64 * 65536 / 10) as i32).to_be_bytes());
        m[26 + 4 * axis..][..4].copy_from_slice(&points.to_be_bytes());
    }
    m[54..56].copy_from_slice(&x.to_be_bytes());
    m[56..].copy_from_slice(&y.to_be_bytes());
    m
}

/// Splits classic VNC messages and adapts them: other button numbers, and
/// nothing the live mode has no use for.
fn translate(mut b: &[u8], scale: &Scale, each: &mut impl FnMut(&[u8])) {
    while !b.is_empty() {
        let len = match b[0] {
            3 => 10,
            4 => 8,
            5 => 6,
            6 if b.len() >= 8 => 8 + u32::from_be_bytes([b[4], b[5], b[6], b[7]]) as usize,
            0x17 => 58,
            _ => return,
        };
        if b.len() < len {
            return;
        }
        let (m, rest) = b.split_at(len);
        b = rest;
        match m[0] {
            4 => each(m),
            5 => {
                // Left, middle, right become left, right, middle.
                let buttons = m[1] & 1 | (m[1] & 2) << 1 | (m[1] & 4) >> 1;
                each(&[&[5, buttons][..], &scale.screen(u16_at(m, 2), u16_at(m, 4))].concat());
            }
            0x17 => each(&[&m[..54], &scale.screen(u16_at(m, 54), u16_at(m, 56))].concat()),
            _ => {}
        }
    }
}

/// A clipboard message with one text.
pub fn clipboard(text: &str) -> Vec<u8> {
    let mut list = 1u32.to_be_bytes().to_vec();
    let blob = |list: &mut Vec<u8>, b: &[u8]| {
        list.extend((b.len() as u32).to_be_bytes());
        list.extend(b);
    };
    blob(&mut list, TEXT.as_bytes());
    list.extend([0; 8]);
    blob(&mut list, text.as_bytes());
    let mut packed = Vec::new();
    ZlibEncoder::new(&list[..], Compression::default()).read_to_end(&mut packed).expect("memory");
    let mut m = vec![0x1f, 0, 0, 0, 0, 0, 0, 0];
    m.extend((list.len() as u32).to_be_bytes());
    m.extend((packed.len() as u32).to_be_bytes());
    m.extend(packed);
    m
}

/// Tell the Mac whether to report changes of its clipboard.
fn watch_clipboard(on: bool) -> [u8; 8] {
    [0x15, 0, 0, if on { 1 } else { 2 }, 0, 0, 0, 0]
}

// --------------------------------------------------------------- incoming --

/// The flavours in a clipboard message: name and content.
pub(super) fn flavours(list: &[u8]) -> Result<Vec<(String, &[u8])>> {
    let mut f = Fields(list);
    let mut out = Vec::new();
    while !f.0.is_empty() {
        for _ in 0..f.u32()? {
            let n = f.u32()? as usize;
            let name = String::from_utf8_lossy(f.take(n)?).into_owned();
            f.u32()?;
            for _ in 0..f.u32()?.saturating_mul(2) {
                let n = f.u32()? as usize;
                f.take(n)?;
            }
            let n = f.u32()? as usize;
            ensure!(out.len() < MAX_FLAVOURS, "a damaged clipboard message");
            out.push((name, f.take(n)?));
        }
    }
    Ok(out)
}

pub(super) struct Layout {
    pub(super) size: (usize, usize),
    pub(super) displays: usize,
}

pub(super) fn layout(b: &[u8]) -> Option<Layout> {
    if b.len() < 10 || u16_at(b, 0) != 5 {
        return None;
    }
    let [lw, lh, w, h] = [2, 4, 6, 8].map(|i| u16_at(b, i));
    if [lw, lh, w, h].contains(&0) || lw == 65535 || lh == 65535 {
        return None; // another form, without a screen size
    }
    let mut ids: Vec<&[u8]> = b.get(20..).unwrap_or_default().as_chunks::<56>().0.iter().filter(|d| d[20..24] != d[24..28]).map(|d| &d[16..20]).collect();
    ids.sort_unstable();
    ids.dedup();
    Some(Layout { size: (w as usize, h as usize), displays: ids.len().max(1) })
}

pub(super) fn cursor(hot: (usize, usize), w: usize, h: usize, packed: &[u8]) -> Result<Cursor> {
    ensure!(w <= MAX_CURSOR && h <= MAX_CURSOR, "server sent an unreasonable cursor size");
    let mut d = vec![0; w * h * 5];
    ZlibDecoder::new(packed).read_exact(&mut d).context("a damaged pointer shape")?;
    let (colours, alpha) = d.split_at(w * h * 4);
    Ok(Cursor {
        w,
        h,
        hot_x: hot.0,
        hot_y: hot.1,
        pixels: colours.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes([p[0], p[1], p[2], 0])).collect(),
        mask: alpha.iter().map(|a| *a >= 128).collect(),
    })
}

/// Pointer shapes the Mac may refer to again by number.
#[derive(Default)]
struct Shapes {
    by_id: std::collections::HashMap<u32, Cursor>,
    bytes: usize,
}

impl Shapes {
    fn size(c: &Cursor) -> usize {
        c.pixels.len() * 4 + c.mask.len()
    }

    fn insert(&mut self, id: u32, c: Cursor) {
        if let Some(old) = self.by_id.remove(&id) {
            self.bytes -= Self::size(&old);
        }
        if self.by_id.len() >= MAX_SHAPES || self.bytes + Self::size(&c) > MAX_CURSOR_CACHE {
            self.by_id.clear();
            self.bytes = 0;
        }
        self.bytes += Self::size(&c);
        self.by_id.insert(id, c);
    }
}

fn blob16<R: Read>(r: &mut R) -> Result<Vec<u8>> {
    let n = read_u16(r)? as usize;
    Ok(read_vec(r, n)?)
}

/// Runs the session until it ends. `Ok` never happens before that.
pub fn run(c: Connection, shared: &Arc<Shared>, tx: &Sender<NetEvent>) -> Result<()> {
    let Connection { stream, reader, watch, records, bytes_per_pixel, size, rtt, make, .. } = c;
    let records = Arc::new(Mutex::new(records));
    let scale = Scale(Arc::default());
    let (seal, map) = (records.clone(), scale.clone());
    shared.attach_with(stream.try_clone()?, true, move |message| {
        // One message per record; only big clipboards need more than one.
        let mut wire = Vec::new();
        let mut records = seal.lock().unwrap();
        let mut put = |m: &[u8]| m.chunks(MAX_BODY).for_each(|part| records.seal(part, &mut wire));
        match message {
            Out::Exact(m) => put(&m),
            Out::Classic(m) => translate(&m, &map, &mut put),
        }
        wire
    });
    shared.rtt_us.store(rtt.as_micros() as u64, Ordering::Relaxed);
    let _ = watch.shared.set(shared.clone());
    let mut player: Option<Player> = None;
    let r = serve(&mut RecordReader::new(reader, records.clone()), &stream, &records, shared, tx, &scale, &mut player, &watch, (size, bytes_per_pixel, make));
    shared.live.store(false, Ordering::Release);
    // Why the video stopped says more than the closed connection after it.
    match player.as_ref().and_then(|p| p.control.failure()) {
        Some(why) => bail!(why),
        None => r,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn serve<R: Read>(
    r: &mut R,
    stream: &TcpStream,
    records: &Mutex<Records>,
    shared: &Arc<Shared>,
    tx: &Sender<NetEvent>,
    scale: &Scale,
    player: &mut Option<Player>,
    watch: &Arc<Watch>,
    (first, bytes_per_pixel, make): ((u16, u16), u64, MakeDecoder),
) -> Result<()> {
    let mut screen = (first.0 as usize, first.1 as usize);
    let mut known = false;
    let mut shapes = Shapes::default();
    let mut flood = Flood::new(2 * MAX_CLIPBOARD as u64);
    let started = Instant::now();

    let mut encodings = vec![2u8, 0];
    let list = [ENC_VIDEO, 1, 6, 0, 0x44d, ENC_KEYS, ENC_CURSOR, ENC_LAYOUT, 0x453, 0x455, 0x456];
    encodings.extend((list.len() as u16).to_be_bytes());
    encodings.extend(list.iter().flat_map(|e| e.to_be_bytes()));
    shared.send_exact(&encodings);
    let everything = |(w, h): (usize, usize)| {
        let mut push = [9u8, 0, 0, 1, 255, 255, 255, 255, 0, 0, 0, 0, 0, 0, 0, 0];
        push[12..14].copy_from_slice(&(w as u16).to_be_bytes());
        push[14..].copy_from_slice(&(h as u16).to_be_bytes());
        shared.send_exact(&rfb::update_request(false, 0, 0, w as u16, h as u16));
        shared.send_exact(&push);
    };
    everything(screen);
    shared.send_exact(&watch_clipboard(true));

    loop {
        // A quiet screen is normal, but not before the video was announced.
        *watch.until.lock().unwrap() = player.is_none().then_some(started + ANNOUNCED_WITHIN);
        let kind = read_u8(r);
        if player.is_none() && started.elapsed() > ANNOUNCED_WITHIN {
            bail!("the Mac didn't offer live video");
        }
        let kind = kind.context("connection closed")?;
        match kind {
            0 => {
                skip(r, 1)?;
                let mut rearmed = false;
                for _ in 0..read_u16(r)? {
                    let [x, y, w, h] = [read_u16(r)?, read_u16(r)?, read_u16(r)?, read_u16(r)?].map(usize::from);
                    match read_u32(r)? {
                        0xffff_ff20 => break, // the last one
                        // Pictures in the old way: the video replaces them.
                        0 => skip(r, (w * h) as u64 * bytes_per_pixel)?,
                        1 => skip(r, 4)?,
                        6 | 16 | 0x3f3 => {
                            let n = read_u32(r)?;
                            skip(r, n as u64)?;
                        }
                        ENC_KEYS => {
                            let b = read_vec(r, 36)?;
                            records.lock().unwrap().install(&b)?;
                        }
                        ENC_CURSOR => {
                            let (id, n) = (read_u32(r)?, read_u32(r)? as usize);
                            ensure!(n <= 8 << 20, "server sent an unreasonable cursor size");
                            if n > 0 {
                                let packed = read_vec(r, n)?;
                                shapes.insert(id, cursor((x, y), w, h, &packed)?);
                            }
                            if let Some(c) = shapes.by_id.get(&id) {
                                shared.set_cursor(c.clone());
                            }
                        }
                        ENC_LAYOUT => {
                            if let Some(l) = layout(&blob16(r)?) {
                                ensure!(l.displays == 1, "live video works with one screen, and this Mac has {}", l.displays);
                                check_size(l.size.0, l.size.1)?;
                                if known && l.size != screen {
                                    bail!("{RESIZED}");
                                }
                                (screen, known) = (l.size, true);
                                if let Some(p) = player {
                                    let video = *p.control.size.lock().unwrap();
                                    scale.set(video, screen);
                                }
                            }
                            everything(screen);
                            rearmed = true;
                        }
                        ENC_VIDEO => {
                            let b = blob16(r)?;
                            match (b.len() >= 4).then(|| u16_at(&b, 2)) {
                                Some(1) if player.is_none() => {
                                    let ports = if b.len() >= 16 { (u16_at(&b, 8), u16_at(&b, 14)) } else { (0, 0) };
                                    ensure!(ports.0 != 0 && ports.1 != 0, "the Mac can't send live video right now");
                                    let offer = media::offer();
                                    *player = Some(Player::start(shared.clone(), stream, watch.clone(), ports, &offer, screen, make)?);
                                    // Announced in time: no more deadline.
                                    *watch.until.lock().unwrap() = None;
                                    shared.send_exact(&offer.message);
                                }
                                Some(2) => {
                                    if let Some(p) = player {
                                        let a = media::answer(&b);
                                        scale.set(a.canvas.unwrap_or(screen), screen);
                                        p.control.answered(a);
                                    }
                                }
                                _ => {}
                            }
                        }
                        0x453 | 0x455 | 0x456 => {
                            blob16(r)?;
                        }
                        other => bail!("server sent unsupported encoding {other:#x}"),
                    }
                }
                if player.is_none() && !rearmed {
                    shared.send_exact(&rfb::update_request(true, 0, 0, screen.0 as u16, screen.1 as u16));
                }
            }
            2 => {
                if flood.bell() {
                    let _ = tx.send(NetEvent::Bell);
                }
            }
            3 => {
                skip(r, 3)?;
                let n = read_u32(r)?;
                skip(r, n as u64)?;
            }
            0x14 => {
                skip(r, 1)?;
                let b = blob16(r)?;
                // The Mac's clipboard changed: which kinds of content does it have?
                if b.len() >= 4 && u16_at(&b, 2) == 2 {
                    shared.send_exact(&[0x0b, 1, 0, 0, 0, 0, 0, 1]);
                }
            }
            0x1f => {
                let h = read_vec(r, 15)?;
                let [size, n] = [7, 11].map(|i| u32::from_be_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]) as usize);
                if n > MAX_CLIPBOARD || size > MAX_CLIPBOARD {
                    skip(r, n as u64)?;
                    continue;
                }
                let packed = read_vec(r, n)?;
                let mut list = Vec::new();
                let read = ZlibDecoder::new(&packed[..]).take(size as u64).read_to_end(&mut list);
                let Ok(found) = read.map_err(Into::into).and_then(|_| flavours(&list)) else { continue };
                let Some((_, text)) = found.iter().find(|(name, _)| name == TEXT) else { continue };
                if h[1] & 1 == 1 {
                    shared.send_exact(&[0x0b, 0, 0, 0, 0, 0, 0, 0]);
                } else if flood.clipboard(text.len() as u64) {
                    let _ = tx.send(NetEvent::Clipboard(String::from_utf8_lossy(text).into_owned()));
                }
            }
            0x1e | 0x20 | 0x22 => bail!("unexpected server message type {kind:#x}"),
            other => bail!("unknown server message type {other:#x}"),
        }
    }
}

/// Put `text` on the Mac's clipboard, without hearing back about it.
pub fn set_clipboard(shared: &Shared, text: &str) {
    shared.send_exact(&watch_clipboard(false));
    shared.send_exact(&clipboard(text));
    shared.send_exact(&watch_clipboard(true));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_adapted_for_the_mac() {
        let scale = Scale(Arc::default());
        scale.set((1000, 500), (2000, 1000));
        let mut all = rfb::pointer_event(4, 10, 20); // right button
        all.extend(rfb::pointer_event(2, 10, 20));
        all.extend(rfb::pointer_event(1 | 8, 0, 0));
        all.extend(rfb::update_request(true, 0, 0, 9, 9));
        all.extend(rfb::key_event(true, 0x61));
        all.extend(scroll(10, 20, 0, -30));
        all.extend([5, 0]); // cut off
        let mut got: Vec<Vec<u8>> = Vec::new();
        translate(&all, &scale, &mut |m| got.push(m.to_vec()));
        assert_eq!(got.len(), 5);
        assert_eq!(got[0], [5, 2, 0, 20, 0, 40]);
        assert_eq!((got[1][1], got[2][1]), (4, 1));
        assert_eq!(got[3], rfb::key_event(true, 0x61));
        assert_eq!((got[4].len(), &got[4][10..12], &got[4][54..]), (58, &(-3i16).to_be_bytes()[..], &[0u8, 20, 0, 40][..]));
    }

    #[test]
    fn remembered_pointer_shapes_stay_small() {
        let n = MAX_CURSOR * MAX_CURSOR;
        let big = Cursor { w: MAX_CURSOR, h: MAX_CURSOR, hot_x: 0, hot_y: 0, pixels: vec![0; n], mask: vec![true; n] };
        let mut shapes = Shapes::default();
        for id in 0..40 {
            shapes.insert(id, big.clone());
            shapes.insert(id, big.clone()); // again under the same number
            assert!(shapes.bytes <= MAX_CURSOR_CACHE);
            assert_eq!(shapes.bytes, shapes.by_id.len() * Shapes::size(&big));
            assert!(shapes.by_id.contains_key(&id));
        }
    }

    #[test]
    fn a_deadline_holds_while_data_keeps_coming() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let mut server = l.accept().unwrap().0;
        server.write_all(&[0x14; 4096]).unwrap();
        let until = Mutex::new(Some(Instant::now() + Duration::from_secs(60)));
        let watch = Arc::new(Watch { ended: AtomicBool::new(false), shared: OnceLock::new(), until });
        let mut r = Patient(s, watch.clone());
        let mut b = [0; 4];
        r.read_exact(&mut b).unwrap();
        *watch.until.lock().unwrap() = Some(Instant::now() - Duration::from_millis(1));
        // More is waiting, but time is up.
        assert_eq!(r.read(&mut b).unwrap_err().kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn clipboard_text_survives() {
        let m = clipboard("Grüße 👋");
        let mut list = Vec::new();
        ZlibDecoder::new(&m[16..]).read_to_end(&mut list).unwrap();
        assert_eq!(flavours(&list).unwrap(), [(TEXT.to_string(), "Grüße 👋".as_bytes())]);
        for i in 0..list.len() {
            let _ = flavours(&list[..i]);
            let mut bad = list.clone();
            bad[i] = 0xff;
            let _ = flavours(&bad);
        }
    }

    #[test]
    fn layouts_tell_size_and_screens() {
        let mut b = vec![0, 5, 4, 0, 3, 0, 8, 0, 6, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0];
        assert_eq!(layout(&b).map(|l| (l.size, l.displays)), Some(((2048, 1536), 1)));
        for id in [1, 2] {
            let mut d = [0u8; 56];
            (d[19], d[25]) = (id, 100);
            b.extend(d);
            assert_eq!(layout(&b).unwrap().displays, id as usize);
        }
        assert!(layout(&[0, 5, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]).is_none());
    }
}
