//! Login for live video: a macOS account through SRP (security type 33).
//!
//! The password never leaves this computer, and the Mac must prove that it
//! knows the account too, so an impostor is noticed. The user name travels
//! encrypted to a key the Mac sends first.

use std::io::{self, Read, Write};

use anyhow::{bail, ensure, Context, Result};
use hmac::{Hmac, Mac};
use num_bigint::BigUint;
use rand::RngCore;
use sha2::{Digest, Sha256, Sha512};
use zeroize::{Zeroize, Zeroizing};

use crate::Refused;

pub const SECURITY_TYPE: u8 = 33;
/// The Mac said no, rather than something going wrong on the way.
pub const REJECTED: &str = "the Mac didn't accept this user name or password";

/// Most password-stretching rounds a Mac may ask for. A Mac picks what takes
/// it a tenth of a second when the password is set: about 170,000 on an M6,
/// the newest there is. More than ten times that is a few seconds' work here.
const MAX_ROUNDS: u64 = 2_000_000;
/// Rounds between two looks at whether the login is still wanted.
const ROUNDS_PER_LOOK: u64 = 4096;
/// The list of options is sent back, in fields that hold 65535 bytes.
const MAX_OPTIONS: usize = 4096;

// RFC 5054, the 4096-bit group.
pub(super) const MODULUS: &str = "\
FFFFFFFFFFFFFFFFC90FDAA22168C234C4C6628B80DC1CD129024E088A67CC74020BBEA63B139B22514A08798E3404DD\
EF9519B3CD3A431B302B0A6DF25F14374FE1356D6D51C245E485B576625E7EC6F44C42E9A637ED6B0BFF5CB6F406B7ED\
EE386BFB5A899FA5AE9F24117C4B1FE649286651ECE45B3DC2007CB8A163BF0598DA48361C55D39A69163FA8FD24CF5F\
83655D23DCA3AD961C62F356208552BB9ED529077096966D670C354E4ABC9804F1746C08CA18217C32905E462E36CE3B\
E39E772C180E86039B2783A2EC07A28FB5C55DF06F4C52C9DE2BCBF6955817183995497CEA956AE515D2261898FA0510\
15728E5A8AAAC42DAD33170D04507A33A85521ABDF1CBA64ECFB850458DBEF0A8AEA71575D060C7DB3970F85A6E1E4C7\
ABF5AE8CDB0933D71E8C94E04A25619DCEE3D2261AD2EE6BF12FFA06D98A0864D87602733EC86A64521F2B18177B200C\
BBE117577A615D6C770988C0BAD946E208E24FA074E5AB3143DB5BFCE0FD108E4B82D120A92108011A723C12A787E6D7\
88719A10BDBA5B2699C327186AF4E23C1A946834B6150BDA2583E9CA2AD44CE8DBBBC2DB04DE8EF92E8EFC141FBECAA6\
287C59474E6BC05D99B2964FA090C3A2233BA186515BE7ED1F612970CEE2D7AFB81BDD762170481CD0069127D5B05AA9\
93B4EA988D8FDDC186FFB7DC90A6C08F4DF435C934063199FFFFFFFFFFFFFFFF";
const N_LEN: usize = 512;

fn modulus() -> BigUint {
    BigUint::parse_bytes(MODULUS.as_bytes(), 16).expect("a constant")
}

fn pad(n: &BigUint) -> Vec<u8> {
    let b = n.to_bytes_be();
    let mut out = vec![0; N_LEN.saturating_sub(b.len())];
    out.extend(b);
    out
}

fn hash(parts: &[&[u8]]) -> [u8; 64] {
    let mut h = Sha512::new();
    parts.iter().for_each(|p| h.update(p));
    h.finalize().into()
}

fn int(b: &[u8]) -> BigUint {
    BigUint::from_bytes_be(b)
}

/// PBKDF2-HMAC-SHA512, 128 bytes. Ends early once `check` fails.
fn stretch(password: &[u8], salt: &[u8], rounds: u64, check: &dyn Fn() -> io::Result<()>) -> io::Result<Zeroizing<[u8; 128]>> {
    let key = <Hmac<Sha512> as Mac>::new_from_slice(password).expect("any length");
    let mut out = Zeroizing::new([0u8; 128]);
    for (i, block) in out.chunks_mut(64).enumerate() {
        let mut m = key.clone();
        m.update(salt);
        m.update(&(i as u32 + 1).to_be_bytes());
        let mut u = m.finalize().into_bytes();
        block.copy_from_slice(&u);
        for round in 1..rounds {
            if round % ROUNDS_PER_LOOK == 0 {
                check()?;
            }
            let mut m = key.clone();
            m.update(&u);
            u = m.finalize().into_bytes();
            block.iter_mut().zip(&u).for_each(|(a, b)| *a ^= b);
        }
    }
    Ok(out)
}

/// x, from the stretched password.
fn exponent(stretched: &[u8], salt: &[u8]) -> BigUint {
    int(&hash(&[salt, &hash(&[b":", stretched])]))
}

struct Proof {
    key: Zeroizing<[u8; 64]>,
    m1: [u8; 64],
    m2: [u8; 64],
}

fn stopped() -> Refused {
    Refused("the Mac's answer to the login was not valid, so the login was stopped. Your password was not sent. Check that the address is right".into())
}

fn proof(n: &BigUint, salt: &[u8], a: &[u8], b: &[u8], shared: &BigUint) -> Proof {
    let key = Zeroizing::new(hash(&[&pad(shared)]));
    let (hn, hg) = (hash(&[&pad(n)]), hash(&[&pad(&5u8.into())]));
    let group: Vec<u8> = hn.iter().zip(hg).map(|(x, y)| x ^ y).collect();
    let m1 = hash(&[&group, &hash(&[]), salt, a, b, &*key]);
    Proof { m2: hash(&[a, &m1, &*key]), m1, key }
}

/// The viewer's side: our public value and the proofs.
fn client(stretched: &[u8], salt: &[u8], b: &[u8], secret: &[u8]) -> Result<(Vec<u8>, Proof)> {
    let (n, g) = (modulus(), BigUint::from(5u8));
    let (theirs, zero) = (int(b), BigUint::from(0u8));
    ensure!(theirs != zero && theirs < n, stopped());
    let a = int(secret);
    let ours = pad(&g.modpow(&a, &n));
    let u = int(&hash(&[&ours, &pad(&theirs)]));
    ensure!(u != zero, stopped());
    let x = exponent(stretched, salt);
    let k = int(&hash(&[&pad(&n), &pad(&g)]));
    let base = (&theirs + &n - (k * g.modpow(&x, &n)) % &n) % &n;
    ensure!(base != zero, stopped());
    let shared = base.modpow(&(a + u * x), &n);
    let p = proof(&n, salt, &ours, &pad(&theirs), &shared);
    Ok((ours, p))
}

// ------------------------------------------------------------- messages --

/// Reads length-prefixed fields.
pub struct Fields<'a>(pub &'a [u8]);
impl<'a> Fields<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        ensure!(n <= self.0.len(), "the Mac sent a message that is too short");
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into()?))
    }
    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into()?))
    }
    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into()?))
    }
    pub fn long(&mut self) -> Result<&'a [u8]> {
        let n = self.u16()? as usize;
        self.take(n)
    }
    pub fn short(&mut self) -> Result<&'a [u8]> {
        let n = self.u8()? as usize;
        self.take(n)
    }
}

fn envelope(kind: u16, body: &[u8], tail: usize) -> Vec<u8> {
    let mut m = ((10 + body.len() + tail) as u32).to_be_bytes().to_vec();
    m.extend([1, 0]);
    m.extend(b"RSA1");
    m.extend(kind.to_be_bytes());
    m.extend((body.len() as u16).to_be_bytes());
    m.extend(body);
    m.resize(m.len() + tail, 0);
    m
}

fn packet<S: Read>(s: &mut S) -> Result<Vec<u8>> {
    let mut n = [0; 4];
    s.read_exact(&mut n).context("the Mac ended the login")?;
    let n = u32::from_be_bytes(n) as usize;
    ensure!((2..=65545).contains(&n), "the Mac refused the login step (status {n})");
    let mut v = vec![0; n];
    s.read_exact(&mut v).context("the Mac ended the login")?;
    Ok(v)
}

/// The payload inside the server's nested length fields (two forms exist).
pub(super) fn inner(p: &[u8]) -> Result<&[u8]> {
    let n = p.len();
    if n >= 10 && u16::from_be_bytes([p[4], p[5]]) as usize == n - 6 && p[6..10] == ((n - 10) as u32).to_be_bytes() {
        return Ok(&p[10..]);
    }
    if n >= 9 && p[1..5] == ((n - 5) as u32).to_be_bytes() && p[5..9] == ((n - 9) as u32).to_be_bytes() {
        return Ok(&p[9..]);
    }
    bail!("the Mac sent an unknown login message ({n} bytes)")
}

/// One DER element: its content, with `d` moved behind it.
fn der<'a>(d: &mut &'a [u8], tag: u8) -> Result<&'a [u8]> {
    let mut f = Fields(d);
    ensure!(f.u8()? == tag, "the Mac sent an unknown kind of key");
    let len = match f.u8()? {
        n @ 0..=127 => n as usize,
        n @ 0x81..=0x82 => f.take((n & 3) as usize)?.iter().fold(0, |a, b| a << 8 | *b as usize),
        _ => bail!("the Mac sent an unknown kind of key"),
    };
    let v = f.take(len)?;
    *d = f.0;
    Ok(v)
}

/// The Mac's RSA key (modulus, exponent) from its SubjectPublicKeyInfo.
pub(super) fn public_key(reply: &[u8]) -> Result<(BigUint, BigUint)> {
    let mut f = Fields(reply);
    ensure!(f.take(4)? == [0, 1, 0, 0], "the Mac sent an unknown kind of key");
    let mut d = f.long()?;
    let mut info = der(&mut d, 0x30)?;
    der(&mut info, 0x30)?;
    let bits = der(&mut info, 3)?;
    let mut key = bits.strip_prefix(&[0]).context("the Mac sent an unknown kind of key")?;
    let mut key = der(&mut key, 0x30)?;
    let (n, e) = (int(der(&mut key, 2)?), int(der(&mut key, 2)?));
    ensure!(n.bits() == 2048 && n.bit(0) && (2..=32).contains(&e.bits()), stopped());
    Ok((n, e))
}

/// PKCS#1 v1.5 encryption with a 2048-bit key.
fn rsa(n: &BigUint, e: &BigUint, plain: &[u8]) -> Result<Vec<u8>> {
    ensure!(plain.len() <= 245, "the user name is too long");
    let mut m = vec![0u8; 256];
    m[1] = 2;
    let zero = 255 - plain.len();
    let mut rng = rand::rngs::OsRng;
    for b in &mut m[2..zero] {
        while *b == 0 {
            *b = rng.next_u32() as u8;
        }
    }
    m[zero + 1..].copy_from_slice(plain);
    let c = int(&m).modpow(e, n).to_bytes_be();
    m.zeroize();
    let mut out = vec![0; 256 - c.len()];
    out.extend(c);
    Ok(out)
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// Logs in, from choosing the method to the Mac's final answer. Returns the
/// key that protects the first encryption keys. `check` fails once nobody wants
/// the login any more.
pub fn login<S: Read + Write>(s: &mut S, user: &str, password: &str, check: &dyn Fn() -> io::Result<()>) -> Result<Zeroizing<[u8; 16]>> {
    let mut first = vec![SECURITY_TYPE];
    first.extend(envelope(0, &[], 0));
    s.write_all(&first)?;
    let (n, e) = public_key(&packet(s)?)?;

    let mut who = (7 + user.len() as u32).to_be_bytes().to_vec();
    who.extend((user.len() as u32).to_be_bytes());
    who.extend(user.as_bytes());
    who.extend([0; 3]);
    s.write_all(&envelope(2, &rsa(&n, &e, &who)?, 384))?;

    let challenge = packet(s)?;
    let mut f = Fields(inner(&challenge)?);
    ensure!(f.u8()? == 0, REJECTED);
    let (group, g, salt, b) = (f.long()?, f.long()?, f.short()?, f.long()?);
    let rounds = f.u64()?;
    let options = f.long()?;
    let has = |o: &[u8]| options.split(|c| *c == b',').any(|x| x == o);
    ensure!(
        int(group) == modulus() && int(g) == 5u8.into() && salt.len() >= 16 && b.len() <= N_LEN && (1..=MAX_ROUNDS).contains(&rounds)
            && options.len() <= MAX_OPTIONS
            && has(b"mda=SHA-512") && has(b"kdf=SALTED-SHA512-PBKDF2"),
        "the Mac uses a login variant this app doesn't know"
    );

    let mut secret = Zeroizing::new([0u8; 64]);
    rand::rngs::OsRng.fill_bytes(&mut *secret);
    let (ours, proof) = client(&*stretch(password.as_bytes(), salt, rounds, check)?, salt, b, &*secret)?;

    let mut m = (ours.len() as u16).to_be_bytes().to_vec();
    m.extend(&ours);
    m.push(64);
    m.extend(proof.m1);
    m.extend((options.len() as u16).to_be_bytes());
    m.extend(options);
    m.push(16);
    let mut nonce = [0; 16];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    m.extend(nonce);
    let mut body = vec![0, 0];
    body.extend((m.len() as u16).to_be_bytes());
    body.extend(m);
    s.write_all(&envelope(2, &body, 384))?;

    let answer = packet(s)?;
    ensure!(answer != [0, 0], REJECTED);
    let mut f = Fields(inner(&answer)?);
    ensure!(same(f.short()?, &proof.m2), Refused("this Mac couldn't prove that it knows your account, so the login was stopped. Check that the address is right".into()));
    let mut result = [0; 4];
    s.read_exact(&mut result)?;
    ensure!(result == [0; 4], "the Mac refused the login");
    let mut key = Zeroizing::new([0; 16]);
    key.copy_from_slice(&Sha256::digest(*proof.key)[..16]);
    Ok(key)
}

/// The Mac's side, for tests.
#[cfg(test)]
pub mod server {
    use super::*;

    /// Accepts any user with `password`; returns the wrapping key.
    pub fn accept<S: Read + Write>(s: &mut S, password: &str) -> Result<[u8; 16]> {
        accept_after(s, password, 1000)
    }

    /// `accept`, asking for this many rounds.
    pub fn accept_after<S: Read + Write>(s: &mut S, password: &str, rounds: u64) -> Result<[u8; 16]> {
        let mut one = [0; 1];
        s.read_exact(&mut one)?;
        ensure!(one == [SECURITY_TYPE]);
        ensure!(packet(s)?[2..6] == *b"RSA1");
        // Any odd 2048-bit number serves: this server doesn't read the name.
        let mut n = vec![0xffu8; 256];
        n[100] = 1;
        let seq = |tag: u8, b: &[u8]| [&[tag, 0x82, (b.len() >> 8) as u8, b.len() as u8], b].concat();
        let key = seq(0x30, &[seq(2, &[&[0], &n[..]].concat()), vec![2, 3, 1, 0, 1]].concat());
        let spki = seq(0x30, &[vec![0x30, 2, 5, 0], seq(3, &[&[0], &key[..]].concat())].concat());
        let mut m = ((spki.len() + 7) as u32).to_be_bytes().to_vec();
        m.extend([0, 1, 0, 0]);
        m.extend((spki.len() as u16).to_be_bytes());
        m.extend(&spki);
        m.push(0);
        s.write_all(&m)?;
        ensure!(packet(s)?.len() == 650);

        let (n, g, salt) = (modulus(), BigUint::from(5u8), [7u8; 32]);
        // Beyond what the viewer accepts, the sums would only take time.
        let v = g.modpow(&exponent(&*stretch(password.as_bytes(), &salt, rounds.min(1000), &|| Ok(()))?, &salt), &n);
        let secret = int(&[0x5a; 64]);
        let k = int(&hash(&[&pad(&n), &pad(&g)]));
        let b = pad(&((k * &v + g.modpow(&secret, &n)) % &n));
        let options = b"mda=SHA-512,replay_detection,conf+int=ChaCha20-Poly1305,kdf=SALTED-SHA512-PBKDF2";
        let nested = |p: &[u8]| {
            let mut m = ((p.len() + 10) as u32).to_be_bytes().to_vec();
            m.extend([0, 0, 0, 2]);
            m.extend(((p.len() + 4) as u16).to_be_bytes());
            m.extend((p.len() as u32).to_be_bytes());
            m.extend(p);
            m
        };
        let long = |b: &[u8]| [&(b.len() as u16).to_be_bytes()[..], b].concat();
        let c = [vec![0], long(&pad(&n)), long(&[5]), vec![32], salt.to_vec(), long(&b), rounds.to_be_bytes().to_vec(), long(options)].concat();
        s.write_all(&nested(&c))?;

        let reply = packet(s)?;
        let mut f = Fields(&reply[14..]);
        let (a, m1) = (f.long()?, f.short()?);
        let u = int(&hash(&[a, &b]));
        let shared = (int(a) * v.modpow(&u, &n) % &n).modpow(&secret, &n);
        let p = proof(&n, &salt, a, &b, &shared);
        if m1 != p.m1 {
            s.write_all(&[0, 0, 0, 2, 0, 0])?;
            bail!("wrong password");
        }
        s.write_all(&nested(&[&[64][..], &p.m2, &[16], &[1; 16], &[0; 6]].concat()))?;
        s.write_all(&[0; 4])?;
        Ok(Sha256::digest(*p.key)[..16].try_into()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};

    fn run(password: &'static str) -> (Result<Zeroizing<[u8; 16]>>, Result<[u8; 16]>) {
        run_with(password, 1000, &|| Ok(()))
    }

    fn run_with(password: &'static str, rounds: u64, check: &dyn Fn() -> io::Result<()>) -> (Result<Zeroizing<[u8; 16]>>, Result<[u8; 16]>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let t = std::thread::spawn(move || server::accept_after(&mut l.accept().unwrap().0, "test-only", rounds));
        let r = login(&mut TcpStream::connect(addr).unwrap(), "someone", password, check);
        (r, t.join().unwrap())
    }

    #[test]
    fn a_server_cannot_ask_for_endless_work() {
        for rounds in [0, MAX_ROUNDS + 1, 20_000_000, u64::MAX] {
            let looks = std::cell::Cell::new(0);
            let e = run_with("test-only", rounds, &|| {
                looks.set(looks.get() + 1);
                Err(io::Error::other("started on it"))
            });
            assert!(e.0.unwrap_err().to_string().contains("variant") && looks.get() == 0, "{rounds}");
        }
    }

    #[test]
    fn long_work_ends_when_nobody_wants_it_any_more() {
        let looks = std::cell::Cell::new(0);
        let t = std::time::Instant::now();
        let r = run_with("test-only", MAX_ROUNDS, &|| {
            looks.set(looks.get() + 1);
            if looks.get() < 3 { Ok(()) } else { Err(io::Error::other("closed")) }
        });
        assert_eq!(r.0.unwrap_err().to_string(), "closed");
        assert_eq!(looks.get(), 3);
        println!("ended after {:?}", t.elapsed());
    }

    #[test]
    fn both_sides_agree_on_the_key() {
        let (c, s) = run("test-only");
        assert_eq!(*c.unwrap(), s.unwrap());
    }

    #[test]
    fn a_wrong_password_is_recognised() {
        assert_eq!(run("other").0.unwrap_err().to_string(), REJECTED);
    }

    #[test]
    fn stretching_matches_known_values() {
        // PBKDF2-HMAC-SHA512 ("password", "salt") with 1 and 2 rounds.
        assert_eq!(stretch(b"password", b"salt", 1, &|| Ok(())).unwrap()[..8], [0x86, 0x7f, 0x70, 0xcf, 0x1a, 0xde, 0x02, 0xcf]);
        assert_eq!(stretch(b"password", b"salt", 2, &|| Ok(())).unwrap()[..8], [0xe1, 0xd9, 0xc1, 0x6a, 0xa6, 0x81, 0x70, 0x8a]);
    }

    #[test]
    fn weak_or_strange_answers_are_refused() {
        assert!(public_key(&[0, 1, 0, 0, 0, 2, 0x30, 0x80, 0]).is_err());
        let (n, zero) = (modulus(), vec![0; N_LEN]);
        for bad in [zero, pad(&n)] {
            assert!(client(&[1; 128], &[2; 32], &bad, &[3; 64]).is_err());
        }
        for n in 0..40 {
            let junk = vec![n as u8; n];
            let _ = (inner(&junk), public_key(&junk));
        }
    }
}
