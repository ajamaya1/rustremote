//! The offer that asks a Mac for live video, and its answer: property lists
//! holding compressed protobuf messages, as Apple's own viewer sends them.

use std::io::{Read, Write};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, ensure, Context, Result};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use rand::{rngs::OsRng, RngCore};
use zeroize::Zeroizing;

use super::srtp::{u16_at, KEY};

const BLOB: &str = "avcMediaStreamNegotiatorMediaBlob";
/// Seconds from 1900 to 1970.
const NTP: u64 = 2_208_988_800;

pub struct Offer {
    pub message: Vec<u8>,
    /// Our number in the feedback we send.
    pub ssrc: u32,
    pub to_mac: Zeroizing<[u8; KEY]>,
    pub from_mac: Zeroizing<[u8; KEY]>,
}

// -------------------------------------------------------------- protobuf --

#[derive(Default)]
struct Proto(Vec<u8>);
impl Proto {
    fn varint(&mut self, mut v: u64) {
        while v >= 128 {
            self.0.push(v as u8 | 128);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    fn int(&mut self, field: u64, v: u64) {
        self.varint(field << 3);
        self.varint(v);
    }
    fn data(&mut self, field: u64, v: &[u8]) {
        self.varint(field << 3 | 2);
        self.varint(v.len() as u64);
        self.0.extend(v);
    }
    fn ints(&mut self, field: u64, values: &[(u64, u64)]) {
        let mut m = Proto::default();
        values.iter().for_each(|(f, v)| m.int(*f, *v));
        self.data(field, &m.0);
    }
}

/// The next field: its tag, and either its number or its bytes.
fn field<'a>(b: &mut &'a [u8]) -> Result<(u64, u64, &'a [u8])> {
    fn varint(b: &mut &[u8]) -> Result<u64> {
        let mut v = 0;
        for shift in (0..64).step_by(7) {
            let (first, rest) = b.split_first().context("a damaged media answer")?;
            *b = rest;
            v |= ((first & 127) as u64) << shift;
            if *first < 128 {
                return Ok(v);
            }
        }
        bail!("a damaged media answer")
    }
    let tag = varint(b)?;
    let n = match tag & 7 {
        0 => return Ok((tag, varint(b)?, &[])),
        1 => 8,
        2 => varint(b)?,
        5 => 4,
        _ => bail!("a damaged media answer"),
    };
    ensure!(n <= b.len() as u64, "a damaged media answer");
    let (v, rest) = b.split_at(n as usize);
    *b = rest;
    Ok((tag, 0, v))
}

fn media(kind: u64, body: &Proto, limits: &[(u64, u64, u64)], time: u64) -> Vec<u8> {
    let mut m = Proto::default();
    m.int(1, 1);
    m.int(2, 1);
    m.data(kind, &body.0);
    m.data(6, b"Viceroy 1.7.0");
    m.int(8, 0);
    for &(a, b, c) in limits {
        let all = [(1, a), (2, b), (3, c)];
        m.ints(9, if c == 0 { &all[..2] } else { &all });
    }
    m.int(13, time);
    m.int(14, 2);
    m.int(16, 0);
    m.int(18, 1);
    m.0
}

fn audio_media(ssrc: u32, time: u64) -> Vec<u8> {
    let mut a = Proto::default();
    for (f, v) in [(1, ssrc as u64), (2, 0), (3, 0), (4, 7807), (5, 0), (6, 0)] {
        a.int(f, v);
    }
    let limits = [
        (0, 40000000, 12288), (0, 20000000, 98304), (0, 6000000, 131072), (4074, 0, 16384), (0, 100000000, 1048576),
        (0, 75000000, 524288), (16, 4100, 0), (4, 6500, 0), (0, 60000000, 262144), (1, 299, 0),
    ];
    media(3, &a, &limits, time)
}

fn video_media(ssrc: u32, time: u64) -> Vec<u8> {
    let mut v = Proto::default();
    v.int(1, ssrc as u64);
    v.int(2, 0);
    for (kind, pairs, features, last) in [
        (123, 2, "FLS;MS:-1;LF:-1;LTR;CABAC;POS:0;EOD:1;HTS:2;RR:3;SW:4;AR:16/9,5/8;XR:16/9,5/8;", 1),
        (100, 1, "FLS;LF:-1;POS:5;EOD:1;HTS:2;RR:3;POSE:4;SW:0;AR:16/9,5/8;XR:16/9,5/8;", 14),
    ] {
        let mut p = Proto::default();
        p.int(1, kind);
        for _ in 0..pairs {
            for variant in 1..=2 {
                p.ints(2, &[(1, 1), (2, variant), (3, 50115), (4, 0)]);
            }
        }
        p.data(3, features.as_bytes());
        p.int(4, last);
        v.data(3, &p.0);
    }
    for (f, n) in [(6, 4), (7, 1), (8, 255), (9, 1), (12, 1)] {
        v.int(f, n);
    }
    let limits = [
        (4, 6500, 0), (4074, 0, 16384), (16, 4100, 0), (0, 40000000, 12288), (0, 75000000, 524288),
        (0, 20000000, 98304), (0, 100000000, 1048576), (0, 60000000, 262144), (1, 299, 0), (0, 6000000, 131072),
    ];
    media(5, &v, &limits, time)
}

// --------------------------------------------------------- property lists --

enum Value<'a> {
    Int(u8),
    Text(&'a str),
    Data(&'a [u8]),
}

fn plist(entries: &[(&str, Value)]) -> Vec<u8> {
    fn head(out: &mut Vec<u8>, kind: u8, n: usize) {
        out.push(kind | n.min(15) as u8);
        if n >= 15 {
            let wide = n > 255;
            out.push(0x10 | wide as u8);
            out.extend(&(n as u16).to_be_bytes()[!wide as usize..]);
        }
    }
    let mut out = b"bplist00".to_vec();
    let mut offsets = vec![out.len()];
    head(&mut out, 0xd0, entries.len());
    out.extend((1..=2 * entries.len()).map(|i| i as u8));
    let keys = entries.iter().map(|(k, _)| Value::Text(k));
    let values = entries.iter().map(|(_, v)| match v {
        Value::Int(n) => Value::Int(*n),
        Value::Text(t) => Value::Text(t),
        Value::Data(d) => Value::Data(d),
    });
    for v in keys.chain(values) {
        offsets.push(out.len());
        match v {
            Value::Int(n) => out.extend([0x10, n]),
            Value::Text(t) => {
                head(&mut out, 0x50, t.len());
                out.extend(t.as_bytes());
            }
            Value::Data(d) => {
                head(&mut out, 0x40, d.len());
                out.extend(d);
            }
        }
    }
    let table = out.len();
    let width = if table < 256 { 1 } else { 2 };
    for o in &offsets {
        out.extend(&(*o as u16).to_be_bytes()[2 - width..]);
    }
    out.extend([0, 0, 0, 0, 0, 0, width as u8, 1]);
    out.extend((offsets.len() as u64).to_be_bytes());
    out.extend(0u64.to_be_bytes());
    out.extend((table as u64).to_be_bytes());
    out
}

/// The data value stored under `key` in the top-level dictionary.
pub(super) fn plist_data<'a>(p: &'a [u8], key: &str) -> Option<&'a [u8]> {
    let num = |b: &[u8]| b.iter().fold(0usize, |a, b| a.saturating_mul(256).saturating_add(*b as usize));
    /// Length of an object of `kind`, and what follows.
    fn open(o: &[u8], kind: u8) -> Option<(usize, &[u8])> {
        let (first, rest) = o.split_first()?;
        if first & 0xf0 != kind {
            return None;
        }
        if first & 15 < 15 {
            return Some(((first & 15) as usize, rest));
        }
        let (size, rest) = rest.split_first()?;
        let width = 1usize << (size & 3);
        if size & 0xf0 != 0x10 || rest.len() < width {
            return None;
        }
        Some((rest[..width].iter().fold(0usize, |a, b| a << 8 | *b as usize), &rest[width..]))
    }
    if p.len() < 40 || !p.starts_with(b"bplist00") {
        return None;
    }
    let (body, trailer) = p.split_at(p.len() - 32);
    let (wide, refs) = (trailer[6] as usize, trailer[7] as usize);
    let (count, root, table) = (num(&trailer[8..16]), num(&trailer[16..24]), num(&trailer[24..]));
    if !(1..=8).contains(&wide) || !(1..=8).contains(&refs) || count > body.len() {
        return None;
    }
    let object = |i: usize| {
        let at = (i < count).then(|| table.checked_add(i * wide))??;
        body.get(num(body.get(at..at.checked_add(wide)?)?)..)
    };
    let (n, dict) = open(object(root)?, 0xd0)?;
    if n > dict.len() {
        return None;
    }
    for i in 0..n {
        let reference = |i: usize| dict.get(i * refs..(i + 1) * refs).map(num);
        if let Some((len, text)) = open(object(reference(i)?)?, 0x50) {
            if text.get(..len) == Some(key.as_bytes()) {
                let (len, data) = open(object(reference(n + i)?)?, 0x40)?;
                return data.get(..len);
            }
        }
    }
    None
}

// -------------------------------------------------------- offer and answer --

fn uuid() -> [u8; 16] {
    let mut b = [0; 16];
    OsRng.fill_bytes(&mut b);
    (b[6], b[8]) = (b[6] & 15 | 0x40, b[8] & 63 | 0x80);
    b
}

fn stream(mode: u8, media: &[u8]) -> Vec<u8> {
    let mut z = ZlibEncoder::new(Vec::new(), Compression::best());
    z.write_all(media).expect("memory");
    let media = z.finish().expect("memory");
    let id: String = uuid().iter().enumerate().map(|(i, b)| format!("{}{b:02X}", if matches!(i, 4 | 6 | 8 | 10) { "-" } else { "" })).collect();
    // What Apple's viewer says about itself; the Mac picks the format by it.
    let mut endpoint = Proto::default();
    endpoint.int(1, 0);
    endpoint.int(2, 1);
    for (i, s) in ["Mac18,5", "2260.15.1", "26B131"].iter().enumerate() {
        endpoint.data(3 + i as u64, s.as_bytes());
    }
    plist(&[
        ("avcMediaStreamNegotiatorMode", Value::Int(mode)),
        (BLOB, Value::Data(&media)),
        ("avcMediaStreamOptionCallID", Value::Text(&id)),
        ("avcMediaStreamOptionRemoteEndpointInfo", Value::Data(&endpoint.0)),
    ])
}

pub fn offer() -> Offer {
    let key = || {
        let mut k = Zeroizing::new([0u8; KEY]);
        OsRng.fill_bytes(&mut *k);
        k
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let time = ((now.as_secs() + NTP) << 32) | (((now.subsec_nanos() as u64) << 32) / 1_000_000_000);
    let ssrc = OsRng.next_u32();
    let audio = stream(8, &audio_media(OsRng.next_u32(), time));
    let video = stream(7, &video_media(ssrc, time));
    let (to_mac, from_mac) = (key(), key());

    let mut m = vec![0x1c, 0];
    m.extend(((0x80 + audio.len() + 2 * KEY + video.len() - 4) as u16).to_be_bytes());
    m.extend([0, 3, 0, 0, 0, 5]);
    m.extend((audio.len() as u16).to_be_bytes());
    m.extend((video.len() as u16).to_be_bytes());
    m.resize(0x14, 0);
    m.extend(uuid());
    // The sound's keys are thrown away: it isn't played yet.
    m.extend(*key());
    m.extend(*key());
    debug_assert_eq!(m.len(), 0x80);
    m.extend(audio);
    m.extend(*to_mac);
    m.extend(*from_mac);
    m.extend(video);
    Offer { message: m, ssrc, to_mac, from_mac }
}

#[derive(Default, Debug, Clone, Copy, PartialEq)]
pub struct Answer {
    /// The first strip's number; the others follow it.
    pub ssrc: Option<u32>,
    pub canvas: Option<(usize, usize)>,
}

/// `payload`: the Mac's message, from its version number on. What it says is
/// optional; that it came is what counts.
pub fn answer(payload: &[u8]) -> Answer {
    let parse = || -> Option<Answer> {
        let start = 0x12 + u16_at(payload.get(..0x12)?, 8) as usize;
        let list = payload.get(start..start + u16_at(payload, 10) as usize)?;
        let mut media = Vec::new();
        ZlibDecoder::new(plist_data(list, BLOB)?).take(1 << 16).read_to_end(&mut media).ok()?;
        let mut m = &media[..];
        while !m.is_empty() {
            let (tag, _, mut video) = field(&mut m).ok()?;
            if tag != 5 << 3 | 2 {
                continue;
            }
            let (mut a, mut w, mut h) = (Answer::default(), 0, 0);
            while !video.is_empty() {
                match field(&mut video).ok()? {
                    (8, n, _) => a.ssrc = u32::try_from(n).ok(),
                    (32, n, _) => w = n,
                    (40, n, _) => h = n,
                    _ => {}
                }
            }
            a.canvas = ((1..65536).contains(&w) && (1..65536).contains(&h)).then_some((w as usize, h as usize));
            return Some(a);
        }
        None
    };
    parse().unwrap_or_default()
}

/// The Mac's side, for tests.
#[cfg(test)]
pub mod server {
    use super::*;

    /// (key for what the viewer sends, key for what the Mac sends)
    pub fn read_offer(m: &[u8]) -> ([u8; KEY], [u8; KEY]) {
        assert_eq!((m[0], u16_at(m, 2) as usize, u16_at(m, 4)), (0x1c, m.len() - 4, 3));
        let (audio, video) = (u16_at(m, 10) as usize, u16_at(m, 12) as usize);
        let at = 0x80 + audio;
        assert_eq!(at + 2 * KEY + video, m.len());
        for list in [&m[0x80..at], &m[at + 2 * KEY..]] {
            let mut d = Vec::new();
            ZlibDecoder::new(plist_data(list, BLOB).unwrap()).read_to_end(&mut d).unwrap();
            let mut d = &d[..];
            while !d.is_empty() {
                field(&mut d).unwrap();
            }
        }
        (m[at..at + KEY].try_into().unwrap(), m[at + KEY..at + 2 * KEY].try_into().unwrap())
    }

    pub fn answer_message(ssrc: u32, w: u64, h: u64) -> Vec<u8> {
        let mut v = Proto::default();
        for (f, n) in [(1, ssrc as u64), (4, w), (5, h)] {
            v.int(f, n);
        }
        wrap(&media(5, &v, &[], 0))
    }

    /// An answer that carries `media`, whatever that is.
    pub fn wrap(media: &[u8]) -> Vec<u8> {
        let list = stream(7, media);
        let mut m = vec![0, 1, 0, 2, 0, 0, 0, 0, 0, 3];
        m.extend((list.len() as u16).to_be_bytes());
        m.resize(0x12 + 3, 0);
        m.extend(list);
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offer_can_be_read_back() {
        let o = offer();
        assert_eq!(server::read_offer(&o.message), (*o.to_mac, *o.from_mac));
    }

    #[test]
    fn a_huge_table_offset_is_refused() {
        let mut p = b"bplist00".to_vec();
        p.extend([0; 8]);
        p.extend([0, 0, 0, 0, 0, 0, 8, 1]);
        p.extend(1u64.to_be_bytes()); // count
        p.extend(0u64.to_be_bytes()); // root
        p.extend(u64::MAX.to_be_bytes()); // table
        assert_eq!(plist_data(&p, BLOB), None);
    }

    #[test]
    fn the_answer_tells_the_size() {
        let m = server::answer_message(77, 1920, 1080);
        assert_eq!(answer(&m), Answer { ssrc: Some(77), canvas: Some((1920, 1080)) });
        // Cut short or changed anywhere: no crash, and no nonsense sizes.
        for i in 0..m.len() {
            answer(&m[..i]);
            let mut bad = m.clone();
            bad[i] ^= 0xff;
            answer(&bad);
        }
    }
}
