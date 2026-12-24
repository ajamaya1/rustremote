//! SRTP (RFC 3711) for the video: AES-256 in counter mode with an 80-bit
//! HMAC-SHA1, from a 46-byte key (32 key, 14 salt) agreed over the encrypted
//! control connection.

use std::collections::HashMap;

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use aes::Aes256;
use hmac::{Hmac, Mac};
use sha1::Sha1;

pub const KEY: usize = 46;
const TAG: usize = 10;
/// Senders remembered per direction: a screen has at most 16 strips, and
/// without a limit every new number would take memory for good.
const MAX_SOURCES: usize = 64;

/// Keys for one direction of either RTP or RTCP.
struct Keys {
    cipher: Aes256,
    auth: Hmac<Sha1>,
    salt: [u8; 14],
}

/// XORs the key stream that starts at `iv`.
fn keystream(cipher: &Aes256, iv: [u8; 16], data: &mut [u8]) {
    let first = u16::from_be_bytes([iv[14], iv[15]]);
    // Eight blocks at a time is what the processor's AES units handle best.
    for (i, part) in data.chunks_mut(128).enumerate() {
        let mut blocks = [GenericArray::from(iv); 8];
        for (j, b) in blocks.iter_mut().enumerate() {
            b[14..].copy_from_slice(&first.wrapping_add((i * 8 + j) as u16).to_be_bytes());
        }
        cipher.encrypt_blocks(&mut blocks);
        part.iter_mut().zip(blocks.iter().flatten()).for_each(|(d, k)| *d ^= k);
    }
}

impl Keys {
    fn new(key: &[u8; KEY], label: u8) -> Self {
        let master = Aes256::new(GenericArray::from_slice(&key[..32]));
        let derive = |label: u8, out: &mut [u8]| {
            let mut iv = [0; 16];
            iv[..14].copy_from_slice(&key[32..]);
            iv[7] ^= label;
            keystream(&master, iv, out);
        };
        let (mut k, mut a, mut salt) = ([0; 32], [0; 20], [0; 14]);
        derive(label, &mut k);
        derive(label + 1, &mut a);
        derive(label + 2, &mut salt);
        Self { cipher: Aes256::new(&k.into()), auth: <Hmac<Sha1> as Mac>::new_from_slice(&a).expect("any length"), salt }
    }

    fn crypt(&self, data: &mut [u8], ssrc: u32, index: u64) {
        let mut iv = [0; 16];
        iv[..14].copy_from_slice(&self.salt);
        iv[4..8].iter_mut().zip(ssrc.to_be_bytes()).for_each(|(a, b)| *a ^= b);
        iv[8..].iter_mut().zip((index << 16).to_be_bytes()).for_each(|(a, b)| *a ^= b);
        keystream(&self.cipher, iv, data);
    }

    fn mac(&self, data: &[u8], trailer: &[u8]) -> Hmac<Sha1> {
        self.auth.clone().chain_update(data).chain_update(trailer)
    }

    fn valid(&self, data: &[u8], trailer: &[u8], tag: &[u8]) -> bool {
        self.mac(data, trailer).verify_truncated_left(tag).is_ok()
    }
}

struct Source {
    highest: u64,
    window: u64,
}

impl Source {
    /// The rollover count that puts `seq` closest to the newest packet.
    fn rollover(&self, seq: u16) -> u32 {
        let (roc, last) = ((self.highest >> 16) as u32, self.highest as u16);
        if last < 0x8000 {
            if seq > last && seq - last > 0x8000 { roc.saturating_sub(1) } else { roc }
        } else if last - 0x8000 > seq {
            roc.wrapping_add(1)
        } else {
            roc
        }
    }

    /// False for a packet that was here before, or is too old to tell.
    fn accept(&mut self, index: u64) -> bool {
        if index > self.highest {
            let shift = index - self.highest;
            self.window = if shift >= 64 { 1 } else { self.window << shift | 1 };
            self.highest = index;
            return true;
        }
        let age = self.highest - index;
        if age >= 64 || self.window >> age & 1 == 1 {
            return false;
        }
        self.window |= 1 << age;
        true
    }
}

pub fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
pub fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

/// Length of an RTP header with its extensions, or `None` if it isn't RTP.
pub fn header_len(p: &[u8]) -> Option<usize> {
    if p.len() < 12 || p[0] >> 6 != 2 {
        return None;
    }
    let mut n = 12 + 4 * (p[0] & 15) as usize;
    if p[0] & 0x10 != 0 {
        if p.len() < n + 4 {
            return None;
        }
        n += 4 + 4 * u16_at(p, n + 2) as usize;
    }
    (n <= p.len()).then_some(n)
}

pub struct Receiver {
    rtp: Keys,
    rtcp: Keys,
    sources: HashMap<u32, Source>,
    /// The same for RTCP, which numbers its packets separately.
    reports: HashMap<u32, Source>,
}

pub enum Opened {
    /// Not from the Mac, or damaged.
    Invalid,
    Repeated,
    /// Plain length, and the packet's 48-bit number.
    Packet(usize, u64),
}

impl Receiver {
    pub fn new(key: &[u8; KEY]) -> Self {
        Self { rtp: Keys::new(key, 0), rtcp: Keys::new(key, 3), sources: HashMap::new(), reports: HashMap::new() }
    }

    /// Checks and decrypts an RTP packet in place.
    pub fn rtp(&mut self, p: &mut [u8]) -> Opened {
        let Some(header) = header_len(p).filter(|h| p.len() >= h + TAG) else { return Opened::Invalid };
        let (ssrc, seq) = (u32_at(p, 8), u16_at(p, 2));
        let (body, tag) = p.split_at_mut(p.len() - TAG);
        let room = self.sources.len() < MAX_SOURCES;
        let source = self.sources.get_mut(&ssrc);
        // The first packet we see may already be past a rollover.
        let (first, more) = source.as_ref().map_or((0, 1), |s| (s.rollover(seq), 0));
        let Some(roc) = (first..=first.saturating_add(more)).find(|r| self.rtp.valid(body, &r.to_be_bytes(), tag)) else { return Opened::Invalid };
        let index = (roc as u64) << 16 | seq as u64;
        match source {
            Some(s) => {
                if !s.accept(index) {
                    return Opened::Repeated;
                }
            }
            None if room => {
                self.sources.insert(ssrc, Source { highest: index, window: 1 });
            }
            None => return Opened::Invalid,
        }
        self.rtp.crypt(&mut body[header..], ssrc, index);
        Opened::Packet(body.len(), index)
    }

    /// Checks and decrypts an RTCP packet in place; returns its plain length.
    /// `None` also for a packet that was here before.
    pub fn rtcp(&mut self, p: &mut [u8]) -> Option<usize> {
        if p.len() < 8 + 4 + TAG {
            return None;
        }
        let (body, tag) = p.split_at_mut(p.len() - TAG);
        if !self.rtcp.valid(body, &[], tag) {
            return None;
        }
        let end = body.len() - 4;
        let word = u32_at(body, end);
        let ssrc = u32_at(body, 4);
        let index = (word & 0x7fff_ffff) as u64;
        let room = self.reports.len() < MAX_SOURCES;
        match self.reports.get_mut(&ssrc) {
            Some(s) => {
                if !s.accept(index) {
                    return None;
                }
            }
            None if room => {
                self.reports.insert(ssrc, Source { highest: index, window: 1 });
            }
            None => return None,
        }
        if word >> 31 == 1 {
            self.rtcp.crypt(&mut body[8..end], ssrc, index);
        }
        Some(end)
    }
}

/// Encrypts the RTCP packets we send.
pub struct Sender {
    rtcp: Keys,
    index: u32,
}

impl Sender {
    pub fn new(key: &[u8; KEY]) -> Self {
        Self { rtcp: Keys::new(key, 3), index: 0 }
    }

    pub fn protect(&mut self, plain: &[u8]) -> Vec<u8> {
        let mut p = plain.to_vec();
        self.rtcp.crypt(&mut p[8..], u32_at(plain, 4), self.index as u64);
        p.extend((self.index | 0x8000_0000).to_be_bytes());
        self.index = (self.index + 1) & 0x7fff_ffff;
        let tag = self.rtcp.mac(&p, &[]).finalize().into_bytes();
        p.extend(&tag[..TAG]);
        p
    }
}

/// The Mac's side, for tests.
#[cfg(test)]
pub struct TestSender(Keys);
#[cfg(test)]
impl TestSender {
    pub fn new(key: &[u8; KEY]) -> Self {
        Self(Keys::new(key, 0))
    }
    pub fn protect(&self, plain: &[u8], roc: u32) -> Vec<u8> {
        let mut p = plain.to_vec();
        let h = header_len(&p).unwrap();
        let (ssrc, seq) = (u32_at(&p, 8), u16_at(&p, 2));
        self.0.crypt(&mut p[h..], ssrc, (roc as u64) << 16 | seq as u64);
        let tag = self.0.mac(&p, &roc.to_be_bytes()).finalize().into_bytes();
        p.extend(&tag[..TAG]);
        p
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(seq: u16, body: &[u8]) -> Vec<u8> {
        [&[0x80, 100][..], &seq.to_be_bytes(), &[0, 0, 0, 9, 0, 0, 0, 5], body].concat()
    }

    #[test]
    fn packets_open_once_and_only_unchanged() {
        let key = std::array::from_fn(|i| i as u8);
        let (mac, mut rx) = (TestSender::new(&key), Receiver::new(&key));
        let text: Vec<u8> = (0..500).map(|i| i as u8).collect();
        // The counter rolls over, and one packet comes late.
        for (seq, roc) in [(65534, 0), (65535, 0), (1, 1), (0, 1)] {
            let mut p = mac.protect(&packet(seq, &text), roc);
            let mut bad = p.clone();
            bad[20] ^= 1;
            assert!(matches!(rx.rtp(&mut bad), Opened::Invalid));
            let copy = p.clone();
            let Opened::Packet(n, index) = rx.rtp(&mut p) else { panic!("{seq}") };
            assert_eq!((&p[12..n], index), (&text[..], (roc as u64) << 16 | seq as u64));
            assert!(matches!(rx.rtp(&mut copy.clone()), Opened::Repeated));
        }
        for n in 0..40 {
            assert!(matches!(rx.rtp(&mut vec![0x9f; n]), Opened::Invalid));
            assert!(rx.rtcp(&mut vec![0x80; n]).is_none());
        }
    }

    #[test]
    fn feedback_survives_the_trip() {
        let key = [7; KEY];
        let (mut tx, mut rx) = (Sender::new(&key), Receiver::new(&key));
        for i in 0..3u8 {
            let plain = [0x80, 201, 0, 2, 0, 0, 0, 1, i, 2, 3, 4];
            let mut p = tx.protect(&plain);
            assert_ne!(p[8..12], plain[8..]);
            let n = rx.rtcp(&mut p).unwrap();
            assert_eq!(p[..n], plain);
        }
    }

    #[test]
    fn replayed_feedback_is_refused() {
        let key = [7; KEY];
        let (mut tx, mut rx) = (Sender::new(&key), Receiver::new(&key));
        let plain = [0x80, 201, 0, 2, 0, 0, 0, 1, 1, 2, 3, 4];
        let sent: Vec<Vec<u8>> = (0..70).map(|_| tx.protect(&plain)).collect();
        let mut open = |i: usize| rx.rtcp(&mut sent[i].clone()).is_some();
        // Late is fine, once.
        assert!(open(1) && open(0) && !open(0) && !open(1));
        assert!(open(69) && !open(69));
        // Too old to tell.
        assert!(!open(2) && open(6));
    }

    #[test]
    fn keys_are_derived_as_in_the_standard() {
        // RFC 6188, 7.1: AES-256 key derivation.
        let hex = |s: &str| (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect::<Vec<_>>();
        let key: [u8; 46] = hex("f0f04914b513f2763a1b1fa130f10e2998f6f6e43e4309d1e622a0e332b9f1b63b04803de51ee7c96423ab5b78d2").try_into().unwrap();
        let k = Keys::new(&key, 0);
        assert_eq!(k.salt[..], hex("fa31791685ca444a9e07c6c64e93"));
        let expected = Aes256::new(GenericArray::from_slice(&hex("5ba1064e30ec51613cad926c5a28ef731ec7fb397f70a960653caf06554cd8c4")));
        let (mut a, mut b) = (GenericArray::from([1u8; 16]), GenericArray::from([1u8; 16]));
        k.cipher.encrypt_block(&mut a);
        expected.encrypt_block(&mut b);
        assert_eq!(a, b);
    }
}
