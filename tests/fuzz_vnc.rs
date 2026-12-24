//! Random and damaged data from a hostile VNC server: errors are fine, but no
//! panic, no hang and no huge allocation.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::{Cursor, Read, Write};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use proptest::prelude::*;
use rustremote::decode::{check_screen, decode_cursor, decode_hextile, decode_raw, Pix, Zrle, MAX_PIXELS};
use rustremote::net::{self, NetEvent, Shared};
use rustremote::rfb::{self, FixedCredentials};
use rustremote::tuning::{PixelFormat, Quality, Tuning};

/// Remembers the largest allocation each thread has asked for.
struct Watch;

thread_local!(static LARGEST: Cell<usize> = const { Cell::new(0) });

fn note(n: usize) {
    let _ = LARGEST.try_with(|l| l.set(l.get().max(n)));
}

unsafe impl GlobalAlloc for Watch {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note(l.size());
        System.alloc(l)
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note(l.size());
        System.alloc_zeroed(l)
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        System.dealloc(p, l)
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note(n);
        System.realloc(p, l, n)
    }
}

#[global_allocator]
static ALLOC: Watch = Watch;

/// Most any input may make us take at once: one full-size screen.
const SCREEN_BYTES: usize = MAX_PIXELS * 4 + (1 << 20);
/// Most a small rectangle or a handshake may take at once.
const SMALL: usize = 16 << 20;

fn bounded<T>(most: usize, f: impl FnOnce() -> T) -> T {
    LARGEST.with(|l| l.set(0));
    let started = Instant::now();
    let r = f();
    let took = started.elapsed();
    assert!(took < Duration::from_secs(1), "took {took:?}");
    let largest = LARGEST.with(Cell::get);
    assert!(largest <= most, "allocated {largest} bytes at once");
    r
}

fn config() -> ProptestConfig {
    ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() }
}

/// Damage to a valid message: values overwritten with extremes or noise, and
/// the end possibly cut off.
#[derive(Clone, Debug)]
struct Damage {
    edits: Vec<(usize, Vec<u8>)>,
    keep: Option<usize>,
}

impl Damage {
    fn apply(&self, mut data: Vec<u8>) -> Vec<u8> {
        for (at, bytes) in &self.edits {
            if !data.is_empty() {
                let at = at % data.len();
                for (d, b) in data[at..].iter_mut().zip(bytes) {
                    *d = *b;
                }
            }
        }
        if let Some(k) = self.keep {
            data.truncate(k % (data.len() + 1));
        }
        data
    }
}

fn damage() -> impl Strategy<Value = Damage> {
    let value = prop_oneof![
        Just(vec![0]),
        Just(vec![0xff]),
        Just(vec![0xff, 0xff]),
        Just(vec![0xff; 4]),
        Just(vec![0x7f, 0xff, 0xff, 0xff]),
        Just(vec![0x40, 0]),
        proptest::collection::vec(any::<u8>(), 1..5),
    ];
    (proptest::collection::vec((any::<usize>(), value), 0..5), proptest::option::of(any::<usize>()))
        .prop_map(|(edits, keep)| Damage { edits, keep })
}

fn bytes(max: usize) -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..max)
}

fn formats() -> impl Strategy<Value = PixelFormat> {
    prop_oneof![Just(PixelFormat::RGB888), Just(PixelFormat::RGB565), Just(PixelFormat::BGR233)]
}

// ---------- handshake ----------

struct Server {
    says: Cursor<Vec<u8>>,
}

impl Read for Server {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.says.read(buf)
    }
}

impl Write for Server {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn handshake(data: Vec<u8>, user: &str, password: &str) -> anyhow::Result<rfb::ServerInfo> {
    let mut server = Server { says: Cursor::new(data) };
    let mut creds = FixedCredentials { username: user.into(), password: password.into() };
    bounded(SMALL, || rfb::handshake_io(&mut server, &mut creds, Quality::Auto, true))
}

fn server_init(w: u16, h: u16) -> Vec<u8> {
    let mut m = w.to_be_bytes().to_vec();
    m.extend(h.to_be_bytes());
    m.extend(PixelFormat::RGB888.to_bytes());
    m.extend(4u32.to_be_bytes());
    m.extend(b"test");
    m
}

/// A whole successful handshake for each security type and protocol version.
fn greeting(kind: u8) -> (Vec<u8>, &'static str, &'static str) {
    let ok = 0u32.to_be_bytes();
    let (mut m, user, password) = match kind {
        0 => ([&b"RFB 003.008\n"[..], &[1, 1], &ok].concat(), "", ""),
        1 => ([&b"RFB 003.889\n"[..], &[1, 2], &[7; 16], &ok].concat(), "", "secret"),
        2 => ([&b"RFB 003.003\n"[..], &1u32.to_be_bytes()].concat(), "", ""),
        3 => ([&b"RFB 003.007\n"[..], &[1, 1]].concat(), "", ""),
        _ => {
            // macOS account login with a 1024-bit group.
            let mut m = [&b"RFB 003.889\n"[..], &[2, 30, 2], &[0, 2, 0, 128]].concat();
            m.extend([0xff; 128]); // modulus 2^1024 - 1
            m.extend([0x55; 128]); // server's public value
            m.extend(ok);
            (m, "me", "secret")
        }
    };
    m.extend(server_init(800, 600));
    (m, user, password)
}

#[test]
fn undamaged_handshakes_succeed() {
    for kind in 0..5 {
        let (m, user, password) = greeting(kind);
        let mut server = Server { says: Cursor::new(m) };
        let mut creds = FixedCredentials { username: user.into(), password: password.into() };
        let info = rfb::handshake_io(&mut server, &mut creds, Quality::Auto, true).unwrap();
        assert_eq!((info.width, info.height, info.name.as_str()), (800, 600, "test"), "kind {kind}");
    }
}

#[test]
fn empty_and_oversized_screens_are_refused() {
    for (w, h) in [(0, 0), (0, 600), (800, 0), (16385, 1), (1, 16385), (65535, 65535), (16384, 16384)] {
        let mut m = [&b"RFB 003.008\n"[..], &[1, 1], &[0; 4]].concat();
        m.extend(server_init(w, h));
        assert!(handshake(m, "", "").is_err(), "{w}x{h}");
        assert!(check_screen(w.into(), h.into()).is_err(), "{w}x{h}");
    }
}

#[test]
fn non_ascii_version_is_an_error() {
    assert!(handshake(b"RFB \xc3\xa9\xc3\xa9\xc3\xa9\xc3\xa9".to_vec(), "", "").is_err());
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn damaged_handshake(kind in 0u8..5, d in damage()) {
        let (m, user, password) = greeting(kind);
        let _ = handshake(d.apply(m), user, password);
    }

    #[test]
    fn random_handshake(version in prop_oneof![Just(&b"RFB 003.008\n"[..]), Just(&b"RFB 003.003\n"[..])], tail in bytes(300), user in prop_oneof![Just(""), Just("me")]) {
        let _ = handshake([version, &tail].concat(), user, "pw");
    }

    /// Random messages in the type 33 login.
    #[test]
    fn random_proving_login(first in bytes(600), rest in bytes(100)) {
        let mut m = [&b"RFB 003.889\n"[..], &[1, 33], &(first.len() as u32).to_be_bytes()].concat();
        m.extend(first);
        m.extend(rest);
        prop_assert!(handshake(m, "me", "pw").is_err());
    }
}

// ---------- decoders ----------

fn zlib(data: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(data).unwrap();
    z.flush().unwrap();
    let data = z.get_ref();
    let mut m = (data.len() as u32).to_be_bytes().to_vec();
    m.extend(data);
    m
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn random_decoder_input(data in bytes(2000), w in 0usize..200, h in 0usize..200, pf in formats()) {
        let pix = Pix::new(pf);
        bounded(SMALL, || {
            let _ = decode_raw(&mut data.as_slice(), w, h, &pix);
            let _ = decode_hextile(&mut data.as_slice(), w, h, &pix);
            let _ = decode_cursor(&mut data.as_slice(), 65535, 65535, w, h, &pix);
            let _ = Zrle::new().decode(&mut data.as_slice(), w, h, &pix);
        });
    }

    /// Random tile data inside a valid zlib stream reaches the tile parser.
    #[test]
    fn random_zrle_tiles(tiles in bytes(2000), sub in any::<u8>(), w in 0usize..200, h in 0usize..200, pf in formats()) {
        let pix = Pix::new(pf);
        let msg = zlib(&[&[sub], tiles.as_slice()].concat());
        bounded(SMALL, || { let _ = Zrle::new().decode(&mut msg.as_slice(), w, h, &pix); });
    }

    #[test]
    fn damaged_zlib_stream(tiles in bytes(500), d in damage(), w in 0usize..200, h in 0usize..200) {
        let msg = d.apply(zlib(&tiles));
        bounded(SMALL, || { let _ = Zrle::new().decode(&mut msg.as_slice(), w, h, &Pix::new(PixelFormat::RGB888)); });
    }

    /// Any size a 16-bit field can claim, with little data behind it.
    #[test]
    fn claimed_sizes_cost_little(data in bytes(100), w in any::<u16>(), h in any::<u16>(), pf in formats()) {
        let pix = Pix::new(pf);
        let (w, h) = (w as usize, h as usize);
        // Hextile can fill a tile from one byte, so only its first row of
        // tiles is bought with this much data.
        bounded(SMALL, || {
            if w * h > 0 {
                let _ = decode_raw(&mut data.as_slice(), w, h, &pix);
                let _ = decode_cursor(&mut data.as_slice(), 0, 0, w, h, &pix);
            }
            let _ = Zrle::new().decode(&mut data.as_slice(), w, h, &pix);
        });
    }
}

// ---------- messages after login ----------

const FW: u16 = 64;
const FH: u16 = 48;

fn tuning(pf: PixelFormat) -> Tuning {
    Tuning { pf, ..Quality::Lan.tuning() }
}

fn read(data: Vec<u8>, pf: PixelFormat) -> (anyhow::Result<()>, Arc<Shared>, Vec<NetEvent>) {
    let shared = Arc::new(Shared::detached(FW.into(), FH.into()));
    let (tx, rx) = mpsc::channel();
    let t = tuning(pf);
    let r = bounded(SCREEN_BYTES, || net::read_to_end(&mut data.as_slice(), &shared, &tx, &t, Duration::from_millis(50), None));
    (r, shared, rx.try_iter().collect())
}

fn update(rects: &[Vec<u8>]) -> Vec<u8> {
    let mut m = vec![0, 0];
    m.extend((rects.len() as u16).to_be_bytes());
    m.extend(rects.concat());
    m
}

fn rect(x: u16, y: u16, w: u16, h: u16, enc: i32, body: &[u8]) -> Vec<u8> {
    let mut m: Vec<u8> = [x, y, w, h].iter().flat_map(|v| v.to_be_bytes()).collect();
    m.extend(enc.to_be_bytes());
    m.extend(body);
    m
}

/// One valid message of each kind (RGB888).
fn message() -> impl Strategy<Value = Vec<u8>> {
    let raw = rect(1, 2, 3, 4, rfb::ENC_RAW, &[9; 48]);
    let copy = rect(8, 8, 16, 16, rfb::ENC_COPYRECT, &[0, 0, 0, 0]);
    // Background, foreground and one coloured subrectangle.
    let hextile = rect(0, 0, 16, 16, rfb::ENC_HEXTILE, &[2 | 4 | 8 | 16, 1, 2, 3, 0, 4, 5, 6, 0, 1, 7, 8, 9, 0, 0x11, 0x22]);
    let zrle = rect(0, 0, 64, 48, rfb::ENC_ZRLE, &zlib(&[1, 1, 2, 3]));
    let cursor = rect(1, 1, 8, 2, rfb::ENC_CURSOR, &[[3; 64].as_slice(), &[0xaa, 0x55]].concat());
    let resize = rect(0, 0, 80, 60, rfb::ENC_DESKTOP_SIZE, &[]);
    prop_oneof![
        Just(update(&[raw, copy])),
        Just(update(&[hextile])),
        Just(update(&[zrle])),
        Just(update(&[cursor])),
        Just(update(&[resize])),
        Just(vec![1, 0, 0, 0, 0, 2, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]), // colour map
        Just(vec![2]),                                                        // bell
        Just(vec![3, 0, 0, 0, 0, 0, 0, 2, b'h', b'i']),                       // cut text
    ]
}

#[test]
fn valid_messages_are_accepted() {
    let mut runner = proptest::test_runner::TestRunner::new(config());
    for _ in 0..100 {
        let m = proptest::strategy::ValueTree::current(&message().new_tree(&mut runner).unwrap());
        let e = format!("{:#}", read(m, PixelFormat::RGB888).0.unwrap_err());
        assert!(e.contains("connection closed"), "{e}");
    }
}

#[test]
fn copyrect_outside_the_screen_is_refused() {
    for (x, y, sx) in [(60000u16, 0u16, 0u16), (0, 60000, 0), (0, 0, 60000)] {
        let body = [sx.to_be_bytes(), [0, 0]].concat();
        let (r, shared, _) = read(update(&[rect(x, y, 10, 10, rfb::ENC_COPYRECT, &body)]), PixelFormat::RGB888);
        assert!(format!("{:#}", r.unwrap_err()).contains("outside"));
        assert!(shared.take_damage().iter().all(|d| d.x + d.w <= FW.into() && d.y + d.h <= FH.into()));
    }
}

#[test]
fn empty_desktop_size_is_refused() {
    let (r, shared, _) = read(update(&[rect(0, 0, 0, 0, rfb::ENC_DESKTOP_SIZE, &[])]), PixelFormat::RGB888);
    assert!(format!("{:#}", r.unwrap_err()).contains("unreasonable"));
    assert_eq!(shared.fb.lock().unwrap().width, usize::from(FW));
}

#[test]
fn floods_of_bells_and_text_are_not_all_queued() {
    let mut m = vec![2; 100_000];
    for _ in 0..10_000 {
        m.extend([3, 0, 0, 0, 0, 0, 0, 1, b'x']);
    }
    let (_, _, events) = read(m, PixelFormat::RGB888);
    assert!(!events.is_empty() && events.len() < 200, "{}", events.len());
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn random_messages(data in bytes(1000), kind in 0u8..4, pf in formats()) {
        let _ = read([&[kind], data.as_slice()].concat(), pf);
    }

    #[test]
    fn damaged_messages(messages in proptest::collection::vec(message(), 1..6), d in damage(), pf in formats()) {
        let _ = read(d.apply(messages.concat()), pf);
    }

    #[test]
    fn random_rect_headers(x in any::<u16>(), y in any::<u16>(), w in any::<u16>(), h in any::<u16>(),
                           enc in prop_oneof![Just(0), Just(1), Just(5), Just(16), Just(-223), Just(-239), any::<i32>()],
                           body in bytes(200)) {
        let (_, shared, _) = read(update(&[rect(x, y, w, h, enc, &body)]), PixelFormat::RGB888);
        let (fw, fh) = { let fb = shared.fb.lock().unwrap(); (fb.width, fb.height) };
        for d in shared.take_damage() {
            prop_assert!(d.x + d.w <= fw && d.y + d.h <= fh, "{d:?} on {fw}x{fh}");
        }
    }
}
