//! Random and damaged input for everything that reads what a server or the
//! network sends: nothing may panic, hang or take unreasonable memory.

use std::io::{Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use proptest::collection::vec;
use proptest::prelude::*;

use super::feedback::Reports;
use super::link::{self, Watch};
use super::order::{self, Receiver};
use super::record::{RecordReader, Records};
use super::srtp::{self, header_len, Opened, TestSender};
use super::{auth, media};
use crate::net::Shared;

fn bytes(n: usize) -> impl Strategy<Value = Vec<u8>> {
    vec(any::<u8>(), 0..n)
}

/// One way of damaging a message.
#[derive(Debug, Clone)]
enum Damage {
    Set(usize, u8),
    Huge(usize, usize),
    Cut(usize),
    Insert(usize, Vec<u8>),
    Remove(usize, usize),
}

fn damage() -> impl Strategy<Value = Vec<Damage>> {
    let one = prop_oneof![
        (any::<usize>(), any::<u8>()).prop_map(|(a, b)| Damage::Set(a, b)),
        (any::<usize>(), 1..9usize).prop_map(|(a, n)| Damage::Huge(a, n)),
        any::<usize>().prop_map(Damage::Cut),
        (any::<usize>(), bytes(16)).prop_map(|(a, b)| Damage::Insert(a, b)),
        (any::<usize>(), 1..32usize).prop_map(|(a, n)| Damage::Remove(a, n)),
    ];
    vec(one, 0..6)
}

fn apply(mut m: Vec<u8>, damage: &[Damage]) -> Vec<u8> {
    for d in damage {
        let len = m.len();
        let at = |a: &usize| if len == 0 { 0 } else { a % len };
        match d {
            Damage::Set(a, b) if len > 0 => m[at(a)] = *b,
            Damage::Huge(a, n) => m.iter_mut().skip(at(a)).take(*n).for_each(|b| *b = 0xff),
            Damage::Cut(a) => m.truncate(at(a)),
            Damage::Insert(a, b) => drop(m.splice(at(a)..at(a), b.iter().copied())),
            Damage::Remove(a, n) => drop(m.drain(at(a)..(at(a) + n).min(len))),
            _ => {}
        }
    }
    m
}

// ---------------------------------------------------------- media answers --

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn damaged_media_answers(d in damage(), junk in bytes(600)) {
        let good = media::server::answer_message(7, 1920, 1080);
        media::answer(&apply(good.clone(), &d));
        media::answer(&junk);
        // The list alone, without the header in front.
        let list = apply(good[0x15..].to_vec(), &d);
        media::plist_data(&list, "avcMediaStreamNegotiatorMediaBlob");
        media::plist_data(&[&b"bplist00"[..], &junk].concat(), "avcMediaStreamNegotiatorMediaBlob");
    }

    #[test]
    fn property_lists_with_any_trailer(body in bytes(200), wide in 0..10u8, refs in 0..10u8, count: u64, root in 0..20u64, table in 0..300u64, small in 0..40u64) {
        for count in [count, small] {
            let mut p = [&b"bplist00"[..], &body].concat();
            p.extend([0, 0, 0, 0, 0, 0, wide, refs]);
            for n in [count, root, table] {
                p.extend(n.to_be_bytes());
            }
            media::plist_data(&p, "a");
        }
    }

    #[test]
    fn any_protobuf_in_a_good_answer(inner in bytes(300), video in bytes(100)) {
        media::answer(&media::server::wrap(&inner));
        let mut m = vec![5 << 3 | 2, video.len() as u8];
        m.extend(video);
        let a = media::answer(&media::server::wrap(&m));
        if let Some((w, h)) = a.canvas {
            prop_assert!(w < 65536 && h < 65536);
        }
    }
}

// ------------------------------------------------------- video packets -----

/// A packet with any header flags and a video body of any NAL type.
fn packet() -> impl Strategy<Value = Vec<u8>> {
    let kind = prop_oneof![Just(48u8), Just(49u8), 0..64u8];
    (any::<u8>(), any::<u8>(), 0..4u32, 0..3u32, kind, bytes(80)).prop_map(|(flags, second, source, time, kind, body)| {
        // Mostly plain headers, so that the body is what gets tested.
        let flags = if flags < 200 { 0x80 } else { 0x80 | flags & 0x3f };
        let mut p = vec![flags, second, 0, 0];
        p.extend(time.to_be_bytes());
        p.extend((1000 + source).to_be_bytes());
        p.extend([kind << 1, 1]);
        p.extend(body);
        p
    })
}

/// Feeds packets and takes the pictures, as the player would.
fn receive(base: Option<u32>, packets: &[(Vec<u8>, u64, u64, bool)]) {
    let (tx, units) = sync_channel(64);
    let mut now = Instant::now();
    let mut rx = Receiver::new(base, now, tx);
    for (p, index, ms, take) in packets {
        now += Duration::from_millis(*ms);
        rx.step(Some((*index, p)), now);
        if *take {
            units.try_iter().for_each(drop);
            rx.shown(rx.generation);
        }
    }
    rx.broken(rx.generation, now);
    rx.step(None, now + Duration::from_secs(10));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]

    #[test]
    fn any_video_packets(packets in vec((packet(), 0..300u64, 0..30u64, any::<bool>()), 0..80), base in proptest::option::of(998..1002u32)) {
        receive(base, &packets);
    }

    #[test]
    fn damaged_video(changes in vec((any::<usize>(), damage(), 0..25u64, 0..5u8), 0..30), sizes in vec(2..5000usize, 4..16)) {
        let mut mac = order::server::Packetizer { base: 1000, seq: [0; 16], don: 65533 };
        let mut packets = Vec::new();
        for (i, n) in sizes.iter().enumerate() {
            let kind = if i == 0 { 20 } else { 1 };
            let set = if i == 0 { [0, 0, 0, 1, 32 << 1, 1, 9, 9] } else { [0, 0, 0, 1, 1 << 1, 1, 9, 9] };
            let data = [&set[..], &[0, 0, 0, 1, kind << 1, 1], &vec![0xab; *n]].concat();
            packets.extend(mac.picture(i % 4, i as u32 / 4, &data));
        }
        let mut packets: Vec<_> = packets.into_iter().enumerate().map(|(i, p)| (p, i as u64, 0, true)).collect();
        for (at, d, ms, what) in changes {
            let i = at % packets.len();
            match what {
                0 => packets[i].0 = apply(packets[i].0.clone(), &d),
                1 => {
                    let j = at / 7 % packets.len();
                    packets.swap(i, j);
                }
                2 if packets.len() > 1 => drop(packets.remove(i)),
                3 => packets.insert(i, packets[at / 7 % packets.len()].clone()),
                _ => (packets[i].2, packets[i].3) = (ms, false),
            }
        }
        receive(None, &packets);
    }

    #[test]
    fn any_rtp_header(p in bytes(80)) {
        if let Some(n) = header_len(&p) {
            prop_assert!(n >= 12 && n <= p.len());
        }
    }

    #[test]
    fn any_feedback_from_the_mac(packets in vec((bytes(40), 0..100u64, 0..2000u64), 0..60), junk in bytes(200)) {
        let mut now = Instant::now();
        let mut r = Reports::new(5, now);
        for (mut p, index, ms) in packets {
            now += Duration::from_millis(ms);
            p.resize(p.len().max(12), 0);
            r.packet(&p, index, p.len(), now);
            r.received(&junk, now);
            r.received(&p, now);
            r.report(now);
            r.rate(now);
        }
    }
}

// ------------------------------------------------------------ encryption ----

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    #[test]
    fn random_srtp_is_refused(mut p in bytes(1600), d in damage(), seq: u16, body in bytes(300)) {
        let key = [3; srtp::KEY];
        let mut rx = srtp::Receiver::new(&key);
        prop_assert!(matches!(rx.rtp(&mut p.clone()), Opened::Invalid));
        prop_assert!(rx.rtcp(&mut p).is_none());
        // Damaged copies of good packets.
        let plain = [&[0x80, 100][..], &seq.to_be_bytes(), &[0, 0, 0, 1, 0, 0, 0, 2], &body].concat();
        let good = TestSender::new(&key).protect(&plain, 0);
        let bad = apply(good.clone(), &d);
        if bad != good {
            prop_assert!(matches!(rx.rtp(&mut bad.clone()), Opened::Invalid));
        }
        let good = srtp::Sender::new(&key).protect(&plain);
        let bad = apply(good.clone(), &d);
        if bad != good {
            prop_assert!(rx.rtcp(&mut bad.clone()).is_none());
        }
    }

    #[test]
    fn random_records_are_refused(data in bytes(400), blocks in 0..20usize, key in bytes(48)) {
        let mut r = Records::new(&[1; 16]);
        prop_assert_eq!(r.install(&key).is_ok(), key.len() == 36);
        prop_assert!(r.open(&mut data.clone()).is_err());
        let mut whole = data.clone();
        whole.resize(16 * blocks, 7);
        prop_assert!(r.open(&mut whole).is_err());
        let mut out = Vec::new();
        let read = RecordReader::new(&data[..], Arc::new(Mutex::new(r))).read_to_end(&mut out);
        prop_assert!(out.is_empty() && (read.is_err() || data.is_empty()));
    }
}

#[test]
fn endless_new_senders_take_no_more_memory() {
    let key = [3; srtp::KEY];
    let (mac, mut rx) = (TestSender::new(&key), srtp::Receiver::new(&key));
    let opened = (0..1000u32)
        .filter(|ssrc| {
            let plain = [&[0x80, 100, 0, 1, 0, 0, 0, 1][..], &ssrc.to_be_bytes()].concat();
            matches!(rx.rtp(&mut mac.protect(&plain, 0)), Opened::Packet(..))
        })
        .count();
    assert_eq!(opened, 64);
}

#[test]
fn a_decoder_that_takes_nothing_gets_a_limited_amount() {
    let (tx, units) = sync_channel(64);
    let now = Instant::now();
    let mut rx = Receiver::new(None, now, tx);
    let mut mac = order::server::Packetizer { base: 1000, seq: [0; 16], don: 1 };
    let mut index = 0;
    // 7 MB each.
    let data = [&[0, 0, 0, 1, 20 << 1, 1][..], &vec![0xab; 7 << 20]].concat();
    let mut feed = |rx: &mut Receiver, n: u32| {
        for i in 0..n {
            for p in mac.picture(0, i, &data) {
                rx.step(Some((index, &p)), now);
                index += 1;
            }
        }
    };
    feed(&mut rx, 30);
    let waiting: usize = units.try_iter().map(|u| u.data.len()).sum();
    assert!(waiting > 0 && waiting <= 64 << 20, "{waiting}");
    // Once those are gone, there is room again.
    feed(&mut rx, 1);
    assert_eq!(units.try_iter().count(), 1);
}

/// Events wait until the window takes them.
#[test]
fn a_flood_of_bells_and_clipboards_is_held_back() {
    let clips = link::clipboard(&"x".repeat(1 << 20)).repeat(100);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let tcp = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let shared = Arc::new(Shared::new(64, 64, tcp.try_clone().unwrap()));
    let records = Mutex::new(Records::new(&[1; 16]));
    let (tx, events) = channel();
    let watch = Arc::new(Watch { ended: AtomicBool::new(false), shared: OnceLock::new(), until: Mutex::new(None) });
    let scale = link::Scale(Arc::default());
    let start = ((64, 64), 4, super::decoder as super::MakeDecoder);
    let began = Instant::now();
    let stream = [vec![2; 100_000], clips].concat();
    assert!(link::serve(&mut &stream[..], &tcp, &records, &shared, &tx, &scale, &mut None, &watch, start).is_err());
    let (mut bells, mut texts) = (0, 0);
    for e in events.try_iter() {
        match e {
            crate::net::NetEvent::Bell => bells += 1,
            crate::net::NetEvent::Clipboard(_) => texts += 1,
            _ => {}
        }
    }
    let windows = began.elapsed().as_secs() + 1;
    assert!(bells >= 1 && bells <= 10 * windows, "{bells} in {windows} s");
    assert!(texts >= 1 && texts <= 20 * windows, "{texts} in {windows} s");
}

#[test]
fn a_clipboard_of_countless_kinds_is_refused() {
    let list = |n: u32| [&n.to_be_bytes()[..], &vec![0; 16 * n as usize]].concat();
    assert_eq!(link::flavours(&list(1024)).unwrap().len(), 1024);
    assert!(link::flavours(&list(1025)).is_err());
}

#[test]
fn an_oversized_list_of_login_options_is_refused() {
    let options = [&b"mda=SHA-512,kdf=SALTED-SHA512-PBKDF2,"[..], &[b'x'; 5000]].concat();
    let (before, after) = challenge(&options);
    let c = [before, 1u64.to_be_bytes().to_vec(), after].concat();
    let nested = [&[0, 0, 0, 2][..], &((c.len() + 4) as u16).to_be_bytes(), &(c.len() as u32).to_be_bytes(), &c].concat();
    let mut s = Script(Cursor::new([framed(&key_message()), framed(&nested)].concat()));
    let why = auth::login(&mut s, "someone", "test-only", &|| Ok(())).unwrap_err().to_string();
    assert!(why.contains("variant"), "{why}");
}

// ----------------------------------------------------------------- login ----

/// A server that says what was prepared, whatever it hears.
struct Script(Cursor<Vec<u8>>);
impl Read for Script {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}
impl Write for Script {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn framed(p: &[u8]) -> Vec<u8> {
    [&(p.len() as u32).to_be_bytes()[..], p].concat()
}

fn key_message() -> Vec<u8> {
    let mut n = vec![0xffu8; 256];
    n[100] = 1;
    let seq = |tag: u8, b: &[u8]| [&[tag, 0x82, (b.len() >> 8) as u8, b.len() as u8], b].concat();
    let key = seq(0x30, &[seq(2, &[&[0], &n[..]].concat()), vec![2, 3, 1, 0, 1]].concat());
    let spki = seq(0x30, &[vec![0x30, 2, 5, 0], seq(3, &[&[0], &key[..]].concat())].concat());
    [&[0, 1, 0, 0][..], &(spki.len() as u16).to_be_bytes(), &spki, &[0]].concat()
}

/// The challenge up to the number of rounds, and after it.
fn challenge(options: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let long = |b: &[u8]| [&(b.len() as u16).to_be_bytes()[..], b].concat();
    let m = auth::MODULUS.as_bytes();
    let group: Vec<u8> = m.chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap()).collect();
    let before = [vec![0], long(&group), long(&[5]), vec![32], vec![7; 32], long(&[9; 512])].concat();
    (before, long(options))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn damaged_login_messages(d in damage(), junk in bytes(300), rounds: u64) {
        // Damage may make the number of rounds a valid one: skip the work.
        let check = || Err(std::io::Error::other("stopped"));
        auth::inner(&junk).ok();
        auth::public_key(&junk).ok();
        auth::public_key(&apply(key_message(), &d)).ok();
        let (before, after) = challenge(b"mda=SHA-512,kdf=SALTED-SHA512-PBKDF2");
        let c = [apply(before, &d), rounds.to_be_bytes().to_vec(), apply(after, &d)].concat();
        let nested = [&[0, 0, 0, 2][..], &((c.len() + 4) as u16).to_be_bytes(), &(c.len() as u32).to_be_bytes(), &c].concat();
        for second in [framed(&nested), framed(&apply(nested.clone(), &d)), junk.clone()] {
            let mut s = Script(Cursor::new([framed(&key_message()), second].concat()));
            prop_assert!(auth::login(&mut s, "someone", "test-only", &check).is_err());
        }
        let mut s = Script(Cursor::new([framed(&apply(key_message(), &d)), junk].concat()));
        prop_assert!(auth::login(&mut s, "someone", "test-only", &check).is_err());
    }
}

proptest! {
    // Few: each one does the real sums with 4096-bit numbers.
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn any_login_value_and_proof(b in vec(any::<u8>(), 0..514), salt in vec(any::<u8>(), 16..64), rounds in 1..4u64, proof in bytes(200)) {
        let (before, after) = challenge(b"mda=SHA-512,kdf=SALTED-SHA512-PBKDF2");
        // The same start, with this salt and login value.
        let long = |v: &[u8]| [&(v.len() as u16).to_be_bytes()[..], v].concat();
        let start = &before[..before.len() - (1 + 32 + 2 + 512)];
        let c = [start.to_vec(), vec![salt.len() as u8], salt, long(&b), rounds.to_be_bytes().to_vec(), after].concat();
        let nested = |c: &[u8]| framed(&[&[0, 0, 0, 2][..], &((c.len() + 4) as u16).to_be_bytes(), &(c.len() as u32).to_be_bytes(), c].concat());
        let mut s = Script(Cursor::new([framed(&key_message()), nested(&c), nested(&proof), vec![0; 4]].concat()));
        prop_assert!(auth::login(&mut s, "someone", "test-only", &|| Ok(())).is_err());
    }
}

// --------------------------------------------------- the control connection --

fn rect(x: u16, y: u16, w: u16, h: u16, encoding: u32, b: &[u8]) -> Vec<u8> {
    [&[x, y, w, h].map(u16::to_be_bytes).concat()[..], &encoding.to_be_bytes(), b].concat()
}

fn blob(b: &[u8]) -> Vec<u8> {
    [&(b.len() as u16).to_be_bytes()[..], b].concat()
}

fn squeeze(b: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(b).unwrap();
    z.finish().unwrap()
}

/// A message of each kind the Mac sends.
fn message() -> impl Strategy<Value = Vec<u8>> {
    let update = |r: Vec<u8>| [&[0, 0, 0, 1][..], &r].concat();
    let cursor = (any::<u16>(), 0..40u16, 0..40u16, 0..3u32, bytes(200)).prop_map(move |(x, w, h, id, pixels)| {
        let packed = if pixels.is_empty() { pixels } else { squeeze(&pixels.repeat(40)) };
        update(rect(x, x, w, h, 0x450, &[&id.to_be_bytes()[..], &(packed.len() as u32).to_be_bytes(), &packed].concat()))
    });
    let layout = (prop_oneof![Just(5u16), any::<u16>()], 0..3000u16, 0..3000u16, bytes(180)).prop_map(move |(v, w, h, rest)| {
        let b = [&[v, w, h, w, h].map(u16::to_be_bytes).concat()[..], &rest].concat();
        update(rect(0, 0, 0, 0, 0x451, &blob(&b)))
    });
    let video = bytes(60).prop_map(move |mut b| {
        // Not the announcement: that one starts the player.
        if b.len() >= 4 && b[2..4] == [0, 1] {
            b[3] = 2;
        }
        update(rect(0, 0, 0, 0, 0x3f2, &blob(&b)))
    });
    let clipboard = (bytes(200), any::<u32>(), any::<bool>(), damage()).prop_map(|(list, size, text, d)| {
        let m = link::clipboard(&String::from_utf8_lossy(&list));
        let m = if text { m } else { [&[0x1f, 0, 0, 0, 0, 0, 0, 0][..], &size.to_be_bytes(), &(squeeze(&list).len() as u32).to_be_bytes(), &squeeze(&list)].concat() };
        apply(m, &d)
    });
    let any_rect = (any::<[u16; 4]>(), prop_oneof![Just(0u32), Just(1), Just(6), Just(0x44f), Just(0x453), Just(0xffff_ff20), any::<u32>()], bytes(60))
        .prop_map(move |([x, y, w, h], e, b)| update(rect(x, y, w, h, e, &b)));
    prop_oneof![cursor, layout, video, clipboard, any_rect, Just(vec![2]), bytes(60).prop_map(|b| [&[0x14][..], &b].concat()), bytes(60)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(600))]

    #[test]
    fn any_messages_from_the_mac(messages in vec(message(), 0..12), d in damage()) {
        let stream = apply(messages.concat(), &d);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let tcp = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let shared = Arc::new(Shared::new(64, 64, tcp.try_clone().unwrap()));
        let records = Mutex::new(Records::new(&[1; 16]));
        let (tx, _events) = channel();
        let watch = Arc::new(Watch { ended: AtomicBool::new(false), shared: OnceLock::new(), until: Mutex::new(None) });
        let scale = link::Scale(Arc::default());
        let start = ((64, 64), 4, super::decoder as super::MakeDecoder);
        let r = link::serve(&mut &stream[..], &tcp, &records, &shared, &tx, &scale, &mut None, &watch, start);
        // It ends with the data at the latest.
        prop_assert!(r.is_err());
        watch.ended.store(true, Ordering::Release);
    }

    #[test]
    fn any_parts_of_messages(b in bytes(400), d in damage(), w in 0..1100usize, h in 0..1100usize) {
        link::flavours(&b).ok();
        link::flavours(&apply([&[0, 0, 0, 1][..], &[0; 16]].concat(), &d)).ok();
        if let Some(l) = link::layout(&[&[0, 5][..], &b].concat()) {
            prop_assert!(l.displays >= 1 && l.size.0 > 0 && l.size.1 > 0);
        }
        link::cursor((w, h), w, h, &b).ok();
        link::cursor((0, 0), w, h, &apply(squeeze(&b.repeat(50)), &d)).ok();
    }
}
