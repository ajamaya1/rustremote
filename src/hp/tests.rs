//! Whole live sessions against a stand-in for the Mac.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver as Rx, Sender as Tx};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;

use super::record::{RecordReader, Records};
use super::srtp::{self, u16_at, u32_at, TestSender};
use super::*;
use crate::session::{self, Event, Link};
use crate::{connect as net_connect, rfb};

pub(crate) const PASSWORD: &str = "test-only";

/// The stand-in's screen. To measure other sizes: RR_STRIPS=file (as for
/// `measure_decoder`) and RR_SCREEN=3840x2160.
fn screen() -> (u16, u16) {
    let size = std::env::var("RR_SCREEN").unwrap_or("1920x1080".into());
    let (w, h) = size.split_once('x').expect("RR_SCREEN=WxH");
    (w.parse().unwrap(), h.parse().unwrap())
}

/// What the stand-in noticed.
#[derive(Debug, PartialEq)]
pub(crate) enum Seen {
    Message(Vec<u8>),
    Refresh,
    Decoded(u32),
    Classic,
}

pub(crate) struct Mac {
    pub host: &'static str,
    pub port: u16,
    pub seen: Rx<Seen>,
    /// Lose the next video packet.
    lose: Arc<AtomicBool>,
    /// Lose all of them.
    pub mute: Arc<AtomicBool>,
    say: Tx<Vec<u8>>,
}

/// On an address of its own, where there is one: both sides use the same UDP
/// ports. A Mac has only 127.0.0.1; see `serve` for what happens then.
pub(crate) fn mac(video: bool) -> Mac {
    let own = TcpListener::bind("127.0.0.2:0").map(|l| ("127.0.0.2", l));
    let (host, l) = own.unwrap_or_else(|_| ("127.0.0.1", TcpListener::bind(std::env::var("RR_STAND_IN").unwrap_or("127.0.0.1:0".into())).unwrap()));
    let port = l.local_addr().unwrap().port();
    let (tx, seen) = channel();
    let (lose, mute) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (say, what) = channel::<Vec<u8>>();
    let (l2, m2) = (lose.clone(), mute.clone());
    std::thread::spawn(move || {
        let what = Arc::new(Mutex::new(what));
        for s in l.incoming() {
            let (tx, lose, mute, what) = (tx.clone(), l2.clone(), m2.clone(), what.clone());
            std::thread::spawn(move || serve(s.unwrap(), host, video, tx, [lose, mute], what));
        }
    });
    Mac { host, port, seen, lose, mute, say }
}

fn init(s: &mut TcpStream) {
    let mut one = [0];
    s.read_exact(&mut one).unwrap();
    let mut m = [screen().0.to_be_bytes(), screen().1.to_be_bytes()].concat();
    m.extend(crate::tuning::PixelFormat::RGB888.to_bytes());
    m.extend([0, 0, 0, 9, 1, 2, 3, 0, b'm', b'i', b'n', b'i', b'!']);
    s.write_all(&m).unwrap();
}

fn serve(mut s: TcpStream, host: &str, video: bool, tx: Tx<Seen>, losses: [Arc<AtomicBool>; 2], what: Arc<Mutex<Rx<Vec<u8>>>>) {
    s.write_all(b"RFB 003.889\n").unwrap();
    let mut version = [0; 12];
    s.read_exact(&mut version).unwrap();
    s.write_all(&[2, 30, 33]).unwrap();
    if version != *b"RFB 003.889\n" {
        // Classic: accept whatever comes.
        let mut m = [0; 256];
        s.read_exact(&mut m[..1]).unwrap();
        let mut dh = vec![0, 2, 0, 128];
        dh.extend([0xff; 128]);
        dh.extend([0x55; 128]);
        s.write_all(&dh).unwrap();
        s.read_exact(&mut m).unwrap();
        s.write_all(&[0; 4]).unwrap();
        init(&mut s);
        tx.send(Seen::Classic).unwrap();
        let _ = std::io::copy(&mut s, &mut std::io::sink());
        return;
    }
    let Ok(wrap) = auth::server::accept(&mut s, PASSWORD) else { return };
    init(&mut s);
    let mut info = [0; 66 + 12 + 8];
    s.read_exact(&mut info).unwrap();
    assert_eq!((info[0], info[66], info[78]), (0x21, 0x12, 0x12));
    // Any 36 bytes are a valid key message.
    let keys: Vec<u8> = (0..36).map(|i| i as u8 * 7).collect();
    s.write_all(&[0x14, 0, 0, 2, 9, 9, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 0x4f]).unwrap();
    s.write_all(&keys).unwrap();
    let mut records = Records::new(&wrap);
    records.install(&keys).unwrap();
    let records = Arc::new(Mutex::new(records));
    let (out, sealer) = (Arc::new(Mutex::new(s.try_clone().unwrap())), records.clone());
    let send = Arc::new(move |m: &[u8]| {
        let mut wire = Vec::new();
        let mut r = sealer.lock().unwrap();
        // In small pieces: messages may span records.
        m.chunks(700).for_each(|c| r.seal(c, &mut wire));
        let _ = out.lock().unwrap().write_all(&wire);
    });
    let say = send.clone();
    std::thread::spawn(move || {
        while let Ok(m) = what.lock().unwrap().recv() {
            say(&m);
        }
    });

    let bind = || [(); 2].map(|_| UdpSocket::bind((host, 0)).unwrap());
    let sockets = bind();
    // On one address the viewer needs ports of its own. It learns the real
    // one from the first video packet.
    let theirs = if host == "127.0.0.1" { Some(bind()) } else { None };
    let [sound, picture] = [0, 1].map(|i| theirs.as_ref().unwrap_or(&sockets)[i].local_addr().unwrap().port());
    drop(theirs);
    let mut r = RecordReader::new(s.try_clone().unwrap(), records);
    let rect = |x: u16, y: u16, w: u16, h: u16, e: u32, b: &[u8]| [&[x, y, w, h].map(u16::to_be_bytes).concat()[..], &e.to_be_bytes(), b].concat();
    let blob = |b: &[u8]| [&(b.len() as u16).to_be_bytes()[..], b].concat();
    let update = |rects: &[Vec<u8>]| [&[0, 0][..], &(rects.len() as u16).to_be_bytes(), &rects.concat()].concat();
    let mut socket = Some(sockets);
    let mut started = false;
    loop {
        let mut m = vec![0; 1];
        if r.read_exact(&mut m).is_err() {
            return;
        }
        let rest = match m[0] {
            2 | 0x1c => 3,
            3 => 9,
            4 | 0x0b | 0x15 => 7,
            5 => 5,
            9 => 15,
            0x17 => 57,
            0x1f => 15,
            other => panic!("the viewer sent {other:#x}"),
        };
        m.resize(1 + rest, 0);
        r.read_exact(&mut m[1..]).unwrap();
        let more = match m[0] {
            2 => 4 * u16_at(&m, 2) as usize,
            0x1c => u16_at(&m, 2) as usize,
            0x1f => u32_at(&m, 12) as usize,
            _ => 0,
        };
        let at = m.len();
        m.resize(at + more, 0);
        r.read_exact(&mut m[at..]).unwrap();
        match m[0] {
            3 if !started => {
                started = true;
                let (sw, sh) = screen();
                let layout = [5, sw, sh, sw, sh].map(u16::to_be_bytes).concat();
                let mut ports = vec![0, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                ports[8..10].copy_from_slice(&sound.to_be_bytes());
                ports[14..16].copy_from_slice(&picture.to_be_bytes());
                // Also an old-style picture, which must be passed over.
                let old = [&900u32.to_be_bytes()[..], &[7; 900]].concat();
                send(&update(&[rect(0, 0, sw, sh, 0x451, &blob(&layout)), rect(7, 7, 24, 24, 0x450, &pointer_shape()), rect(0, 0, 64, 64, 6, &old), rect(0, 0, 0, 0, 0x3f2, &blob(&ports))]));
            }
            0x1c => {
                let (theirs, ours) = media::server::read_offer(&m);
                send(&update(&[rect(0, 0, 0, 0, 0x3f2, &blob(&media::server::answer_message(5000, screen().0 as u64, screen().1 as u64)))]));
                let [_sound, socket] = socket.take().expect("one offer");
                if video {
                    let (tx, losses) = (tx.clone(), losses.clone());
                    std::thread::spawn(move || stream(socket, picture, theirs, ours, tx, losses));
                }
            }
            _ => {
                let _ = tx.send(Seen::Message(m));
            }
        }
    }
}

/// An orange ring with the number 1, as a Mac sends its pointer: colours,
/// then opacity, packed.
fn pointer_shape() -> Vec<u8> {
    let inside = |i: usize| (36..=121).contains(&((i % 24) as i32 - 12).pow(2).wrapping_add((i as i32 / 24 - 12).pow(2)));
    let mut d: Vec<u8> = (0..24 * 24).flat_map(|_| [0x20, 0x80, 0xf0, 0]).collect();
    d.extend((0..24 * 24).map(|i| if inside(i) { 255 } else { 0 }));
    let mut packed = Vec::new();
    flate2::read::ZlibEncoder::new(&d[..], flate2::Compression::default()).read_to_end(&mut packed).unwrap();
    [&1u32.to_be_bytes()[..], &(packed.len() as u32).to_be_bytes(), &packed].concat()
}

/// The video thread of the stand-in: 60 pictures a second of four strips.
fn stream(socket: UdpSocket, port: u16, theirs: [u8; srtp::KEY], ours: [u8; srtp::KEY], tx: Tx<Seen>, [lose, mute]: [Arc<AtomicBool>; 2]) {
    let (seal, mut open) = (TestSender::new(&ours), srtp::Receiver::new(&theirs));
    let strips = match std::env::var_os("RR_STRIPS") {
        Some(f) => decoder_tests::split(std::fs::read(f).unwrap().leak()),
        None => decoder_tests::strips(),
    };
    let mut p = order::server::Packetizer { base: 5000, seq: [65000; 16], don: 65000 };
    let mut rolled = [0u32; 16];
    socket.set_nonblocking(true).unwrap();
    let (mut frame, mut clock, mut next) = (0, 1000u32, Instant::now());
    let mut buf = [0; 2000];
    loop {
        while let Ok((n, _)) = socket.recv_from(&mut buf) {
            let n = open.rtcp(&mut buf[..n]).expect("valid feedback");
            let seen = match buf[1] {
                192 => {
                    frame = 0; // begins with a picture that stands on its own
                    Seen::Refresh
                }
                0xcc if n == 16 => Seen::Decoded(u32_at(&buf, 12)),
                _ => continue,
            };
            if tx.send(seen).is_err() {
                return;
            }
        }
        for strip in 0..4 {
            for packet in p.picture(strip, clock, strips[(frame * 4 + strip) % strips.len()]) {
                let seq = u16_at(&packet, 2);
                if seq == 0 {
                    rolled[strip] += 1;
                }
                if lose.swap(false, Ordering::AcqRel) || mute.load(Ordering::Acquire) {
                    continue;
                }
                let _ = socket.send_to(&seal.protect(&packet, rolled[strip]), ("127.0.0.1", port));
            }
        }
        (frame, clock) = (frame + 1, clock + 400);
        next += Duration::from_micros(16667);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}

/// A stand-in to connect the app's tests to: prints its port.
#[test]
#[ignore]
fn stand_in() {
    let mac = mac(true);
    println!("host={} port={}", mac.host, mac.port);
    // RR_STAY: for trying the iPad app in the simulator, until it is stopped.
    std::thread::sleep(Duration::from_secs(if std::env::var_os("RR_STAY").is_some() { 86_400 } else { 60 }));
}

/// Grey pictures, where there is no real decoder.
struct Grey;
impl Decoder for Grey {
    fn name(&self) -> String {
        "test".into()
    }
    fn decode(&mut self, _: &[u8], out: &mut Picture) -> Result<()> {
        out.set(1920, 272, 1920, 272, &vec![128; 1920 * 272 * 3]);
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        Ok(())
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(20), "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Not a test: a whole session at other sizes (see `screen`).
#[test]
#[ignore]
fn measure_live() {
    let mac = mac(true);
    let (w, h) = screen();
    let s = net_connect::connect(mac.host, mac.port).unwrap();
    let c = connect(s, "someone", PASSWORD, "speed".into(), decoder).unwrap();
    let (_, tuning) = crate::tuning::Quality::Lan.resolve(c.rtt);
    let info = rfb::ServerInfo { width: w, height: h, name: c.name.clone(), rtt: c.rtt, quality: crate::tuning::Quality::Lan, tuning, live: true, note: None };
    let sess = session::start(Link::Live(Box::new(c)), info, None).unwrap();
    let sh = sess.shared.clone();
    until("the first picture", || sh.pictures.load(Ordering::Relaxed) > 0);
    let now = || [&sh.pictures, &sh.receive_us, &sh.bytes].map(|a| a.load(Ordering::Relaxed)).map(|n| n as f64);
    let (a, t) = (now(), Instant::now());
    std::thread::sleep(Duration::from_secs(5));
    let (b, t) = (now(), t.elapsed().as_secs_f64());
    let refreshes = mac.seen.try_iter().filter(|s| *s == Seen::Refresh).count();
    println!("{w}x{h}: {:.1} pictures a second, {:.2} ms each, {:.0} Mbit/s, {refreshes} fresh starts", (b[0] - a[0]) / t, (b[1] - a[1]) / 1e3 / (b[0] - a[0]), (b[2] - a[2]) * 8e-6 / t);
}

// Too much for a build without optimization; the release scripts run it with.
#[test]
#[cfg_attr(debug_assertions, ignore = "needs --release")]
fn a_live_session_works_and_survives_a_loss() {
    let mac = mac(true);
    let real = decoder().is_ok();
    let make: MakeDecoder = if real { decoder } else { || Ok(Box::new(Grey)) };
    let s = net_connect::connect(mac.host, mac.port).unwrap();
    let c = connect(s, "someone", PASSWORD, "works".into(), make).unwrap();
    assert_eq!((c.size, c.name.as_str()), (screen(), "mini!"));
    let (_, tuning) = crate::tuning::Quality::Lan.resolve(c.rtt);
    let info = rfb::ServerInfo { width: 1920, height: 1080, name: c.name.clone(), rtt: c.rtt, quality: crate::tuning::Quality::Lan, tuning, live: true, note: None };
    let began = Instant::now();
    let sess = session::start(Link::Live(Box::new(c)), info, None).unwrap();
    let sh = sess.shared.clone();
    let pictures = || sh.pictures.load(Ordering::Relaxed);
    until("the first picture", || pictures() > 0);
    println!("first picture after {:?}", began.elapsed());
    assert!(sh.is_live());

    // The right colours, at 60 pictures a second and without a hitch. Other
    // programs can keep the computer busy, so there are a few tries.
    let mut seen: Vec<Seen> = Vec::new();
    let smooth = (0..10).any(|_| {
        mac.seen.try_iter().for_each(drop);
        let (n, us, t) = (pictures(), sh.receive_us.load(Ordering::Relaxed), Instant::now());
        std::thread::sleep(Duration::from_secs(1));
        let (n, us) = (pictures() - n, sh.receive_us.load(Ordering::Relaxed) - us);
        let fps = n as f64 / t.elapsed().as_secs_f64();
        println!("{fps:.0} pictures a second, {:.2} ms each", us as f64 / 1e3 / n.max(1) as f64);
        seen = mac.seen.try_iter().collect();
        fps > 45.0 && !seen.contains(&Seen::Refresh)
    });
    assert!(smooth, "too slow, or pictures got lost");
    if real {
        let fb = sh.fb.lock().unwrap();
        assert_eq!((fb.width, fb.height), (1920, 1080));
        for (y, want) in [(100, 0xff0000u32), (372, 0x00ff00), (644, 0x0000ff), (1079, 0xffffff)] {
            let got = fb.pixels[y * 1920 + 1500];
            assert!((0..3).all(|i| ((got >> (8 * i)) as u8).abs_diff((want >> (8 * i)) as u8) <= 8), "row {y}: {got:06x}");
        }
    }

    // A packet goes missing: a fresh start is asked for, and it goes on.
    assert!(seen.iter().any(|s| matches!(s, Seen::Decoded(_))));
    mac.lose.store(true, Ordering::Release);
    until("the repair", || {
        seen.extend(mac.seen.try_iter());
        seen.contains(&Seen::Refresh)
    });
    let n = pictures();
    until("pictures after the repair", || pictures() > n + 30);

    // Mouse, keyboard and clipboard, in both directions.
    sh.input(&rfb::pointer_event(4, 30, 40));
    sh.input(&rfb::key_event(true, 0x61));
    assert!(sh.send_clipboard("Grüße 👋"));
    let mut clip = [&[0x1f, 0, 1, 0][..], &super::link::clipboard("from the Mac")[4..]].concat();
    mac.say.send(vec![0x14, 0, 0, 4, 0, 0, 0, 2]).unwrap();
    for want in [vec![5, 2, 0, 30, 0, 40], vec![4, 1, 0, 0, 0, 0, 0, 0x61], super::link::clipboard("Grüße 👋"), vec![0x0b, 1, 0, 0, 0, 0, 0, 1]] {
        until("a message", || {
            seen.extend(mac.seen.try_iter());
            seen.contains(&Seen::Message(want.clone()))
        });
    }
    mac.say.send(clip.clone()).unwrap(); // the list of kinds
    until("a request for the text", || {
        seen.extend(mac.seen.try_iter());
        seen.contains(&Seen::Message(vec![0x0b, 0, 0, 0, 0, 0, 0, 0]))
    });
    clip[2] = 0;
    mac.say.send(clip).unwrap();
    match sess.events.recv_timeout(Duration::from_secs(5)) {
        Ok(Event::Clipboard(t)) => assert_eq!(t, "from the Mac"),
        _ => panic!("no clipboard"),
    }
    sh.close();
    assert!(matches!(sess.events.recv_timeout(Duration::from_secs(5)), Ok(Event::Closed(None))));
}

#[test]
fn without_video_it_keeps_trying_live() {
    let mac = mac(false);
    let connector = session::connector(mac.host.into(), mac.port, "someone".into(), PASSWORD.into(), crate::tuning::Quality::Auto, false, true);
    if decoder().is_err() {
        return assert!(connector().is_err());
    }
    let (link, info) = connector().unwrap();
    assert!(info.live);
    let sess = session::start(link, info, Some(connector.clone())).unwrap();
    let Ok(Event::Reconnecting(why)) = sess.events.recv_timeout(Duration::from_secs(15)) else { panic!() };
    assert!(why.contains("no video arrived"), "{why}");
    let Ok(Event::Reconnected(how)) = sess.events.recv_timeout(Duration::from_secs(5)) else { panic!() };
    assert!(how.starts_with("Live video"), "{how}");
    assert!(mac.seen.try_iter().all(|s| s != Seen::Classic));
    sess.shared.close();
}

#[test]
fn live_needs_the_right_login() {
    let mac = mac(false);
    for (user, password, want) in [("someone", "other", REJECTED), ("", PASSWORD, session::NEEDS_USER)] {
        let connector = session::connector(mac.host.into(), mac.port, user.into(), password.into(), crate::tuning::Quality::Auto, false, true);
        let e = format!("{:#}", connector().err().unwrap());
        assert!(decoder().is_err() || e.contains(want), "{e}");
    }
    assert!(mac.seen.try_iter().all(|s| s != Seen::Classic));
}

/// A session as the iPad has it, and its pictures counted.
#[test]
fn the_video_stops_while_nobody_looks() {
    let mac = mac(true);
    let connector: session::Connector = {
        let (host, port) = (mac.host, mac.port);
        Arc::new(move || {
            let c = connect(net_connect::connect(host, port)?, "someone", PASSWORD, "pauses".into(), || Ok(Box::new(Grey)))?;
            let (quality, tuning) = crate::tuning::Quality::Lan.resolve(c.rtt);
            let info = rfb::ServerInfo { width: c.size.0, height: c.size.1, name: c.name.clone(), rtt: c.rtt, quality, tuning, live: true, note: None };
            Ok((Link::Live(Box::new(c)), info))
        })
    };
    let (link, info) = connector().unwrap();
    let sess = session::start_with(link, info, Some(connector), true).unwrap();
    let sh = sess.shared.clone();
    let pictures = || sh.pictures.load(Ordering::Relaxed);
    let refreshed = || mac.seen.try_iter().any(|s| s == Seen::Refresh);
    until("the first picture", || pictures() > 0);

    // A short pause: the same connection goes on, from a fresh start.
    sh.stage.pause(true);
    std::thread::sleep(Duration::from_millis(500));
    let n = pictures();
    mac.seen.try_iter().for_each(drop);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(pictures(), n);
    assert!(!refreshed(), "asked for pictures that nobody sees");
    sh.stage.pause(false);
    until("a fresh start", refreshed);
    until("pictures after the pause", || pictures() > n + 5);
    assert!(sess.events.try_recv().is_err(), "the connection was lost");

    // Another network, same address: a sign of life is asked for.
    sh.network_changed();
    until("a sign of life", refreshed);
    let n = pictures();
    until("pictures after that", || pictures() > n + 5);
    assert!(sess.events.try_recv().is_err(), "the connection was lost");

    // The Mac is out of reach now: noticed soon, not after minutes.
    mac.mute.store(true, Ordering::Release);
    sh.network_changed();
    let Ok(Event::Reconnecting(why)) = sess.events.recv_timeout(Duration::from_secs(10)) else { panic!() };
    assert!(why.contains("didn't answer"), "{why}");
    mac.mute.store(false, Ordering::Release);
    assert!(matches!(sess.events.recv_timeout(Duration::from_secs(20)), Ok(Event::Reconnected(_))));
    let n = pictures();
    until("pictures after the new start", || pictures() > n + 5);

    // A long pause ends the connection. It isn't started again until someone looks.
    sh.stage.pause(true);
    std::thread::sleep(super::stage::REST_AFTER + Duration::from_secs(2));
    assert!(sess.events.try_recv().is_err());
    sh.stage.pause(false);
    let Ok(Event::Reconnecting(why)) = sess.events.recv_timeout(Duration::from_secs(5)) else { panic!() };
    assert!(why.contains("nobody looked"), "{why}");
    assert!(matches!(sess.events.recv_timeout(Duration::from_secs(20)), Ok(Event::Reconnected(_))));
    let n = pictures();
    until("pictures after the long pause", || pictures() > n + 5);
    sh.close();
}

/// When `Hangs` stopped returning.
static HUNG: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Grey pictures, then a decoder that never returns.
struct Hangs(u32);
impl Decoder for Hangs {
    fn name(&self) -> String {
        "test".into()
    }
    fn decode(&mut self, d: &[u8], out: &mut Picture) -> Result<()> {
        self.0 += 1;
        if self.0 > 40 {
            HUNG.get_or_init(Instant::now);
            std::thread::sleep(Duration::from_secs(30));
        }
        Grey.decode(d, out)
    }
    fn reset(&mut self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn a_hanging_decoder_ends_the_session_quickly() {
    let mac = mac(true);
    let s = net_connect::connect(mac.host, mac.port).unwrap();
    let c = connect(s, "someone", PASSWORD, "hangs".into(), || Ok(Box::new(Hangs(0)))).unwrap();
    let (_, tuning) = crate::tuning::Quality::Lan.resolve(c.rtt);
    let info = rfb::ServerInfo { width: 1920, height: 1080, name: c.name.clone(), rtt: c.rtt, quality: crate::tuning::Quality::Lan, tuning, live: true, note: None };
    let sess = session::start(Link::Live(Box::new(c)), info, None).unwrap();
    // Counted from the hang: a busy computer may need long to get that far.
    let why = match sess.events.recv_timeout(Duration::from_secs(60)) {
        Ok(Event::Closed(Some(why))) => why,
        _ => panic!("still running"),
    };
    let took = HUNG.get().unwrap_or_else(|| panic!("ended before the hang: {why}")).elapsed();
    assert!(why.contains("decoder stopped"), "{why}");
    assert!(took < Duration::from_secs(10), "took {took:?}");
    println!("ended after {took:?}");
}
