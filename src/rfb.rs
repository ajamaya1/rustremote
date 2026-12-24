//! RFB (VNC) protocol: handshake, authentication and client-to-server messages.

use std::io::{self, Read, Write};
use std::net::TcpStream;

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use anyhow::{bail, Context, Result};
use md5::{Digest, Md5};
use num_bigint::BigUint;
use rand::RngCore;

use zeroize::Zeroize;

use crate::decode::check_screen;
use crate::prompt;
use crate::tuning::{Quality, Tuning};

// Security types
const SEC_NONE: u8 = 1;
const SEC_VNC: u8 = 2;
const SEC_ARD: u8 = 30; // Apple Remote Desktop (Diffie-Hellman + AES), used by macOS

// Encodings we advertise, in order of preference.
pub const ENC_RAW: i32 = 0;
pub const ENC_COPYRECT: i32 = 1;
pub const ENC_HEXTILE: i32 = 5;
pub const ENC_ZRLE: i32 = 16;
pub const ENC_DESKTOP_SIZE: i32 = -223;

pub const ENC_CURSOR: i32 = -239;

pub struct ServerInfo {
    pub width: u16,
    pub height: u16,
    pub name: String,
    /// Round-trip time measured during the handshake (ClientInit -> ServerInit).
    pub rtt: std::time::Duration,
    /// Profile actually in use (Auto resolved against `rtt`).
    pub quality: Quality,
    pub tuning: Tuning,
    /// Connected in live video mode.
    pub live: bool,
    /// Something worth telling, such as why there is no live video.
    pub note: Option<String>,
}

/// Where the handshake gets usernames and passwords from.
pub trait Credentials {
    /// The server supports Apple (macOS account) login. Return the username to
    /// use, or `None` to fall back to the VNC password when that is offered.
    fn mac_username(&mut self, vnc_password_offered: bool) -> Result<Option<String>>;
    fn password(&mut self, prompt: &str) -> Result<String>;
    /// A password is already on file, so a server that claims to need none is
    /// suspicious (spoofed, or not the machine the user thinks it is).
    fn expects_password(&self) -> bool {
        false
    }
    /// A full account login is on file. It must never be sent through classic
    /// VNC authentication, whose DES challenge can be cracked offline.
    fn expects_account(&self) -> bool {
        false
    }
}

/// Prompts on the console.
pub struct ConsoleCredentials {
    pub user_hint: Option<String>,
}

impl Credentials for ConsoleCredentials {
    fn mac_username(&mut self, vnc_offered: bool) -> Result<Option<String>> {
        if let Some(u) = self.user_hint.clone().filter(|u| !u.is_empty()) {
            return Ok(Some(u));
        }
        if vnc_offered {
            let u = prompt::line("Mac username (leave blank to use the VNC password instead): ")?;
            Ok((!u.is_empty()).then_some(u))
        } else {
            Ok(Some(prompt::line_nonempty("Mac username: ")?))
        }
    }
    fn password(&mut self, msg: &str) -> Result<String> {
        prompt::password(msg)
    }
}

/// Fixed values supplied up front (used when launched from the GUI, and for
/// automatic reconnects).
#[derive(Clone)]
pub struct FixedCredentials {
    pub username: String,
    pub password: String,
}

impl Drop for FixedCredentials {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

impl Credentials for FixedCredentials {
    fn mac_username(&mut self, vnc_offered: bool) -> Result<Option<String>> {
        if !self.username.is_empty() {
            Ok(Some(self.username.clone()))
        } else if vnc_offered {
            Ok(None)
        } else {
            bail!("this Mac requires a username (it doesn't accept a VNC-only password)")
        }
    }
    fn password(&mut self, _msg: &str) -> Result<String> {
        Ok(self.password.clone())
    }
    fn expects_password(&self) -> bool {
        !self.password.is_empty()
    }
    fn expects_account(&self) -> bool {
        !self.username.is_empty()
    }
}

/// Wraps another provider and remembers what was entered, so a dropped
/// connection can be re-established without asking again.
pub struct RecordingCredentials<C: Credentials> {
    pub inner: C,
    pub username: String,
    pub password: String,
}

impl<C: Credentials> Credentials for RecordingCredentials<C> {
    fn mac_username(&mut self, vnc_offered: bool) -> Result<Option<String>> {
        let r = self.inner.mac_username(vnc_offered)?;
        self.username = r.clone().unwrap_or_default();
        Ok(r)
    }
    fn password(&mut self, msg: &str) -> Result<String> {
        let p = self.inner.password(msg)?;
        self.password = p.clone();
        Ok(p)
    }
}

// ---------- small read helpers ----------

pub fn read_u8<R: Read>(r: &mut R) -> io::Result<u8> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    Ok(b[0])
}
pub fn read_u16<R: Read>(r: &mut R) -> io::Result<u16> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b)?;
    Ok(u16::from_be_bytes(b))
}
pub fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}
pub fn read_i32<R: Read>(r: &mut R) -> io::Result<i32> {
    Ok(read_u32(r)? as i32)
}
pub fn read_vec<R: Read>(r: &mut R, n: usize) -> io::Result<Vec<u8>> {
    let mut v = vec![0u8; n];
    r.read_exact(&mut v)?;
    Ok(v)
}
pub fn skip<R: Read>(r: &mut R, n: u64) -> io::Result<()> {
    let copied = io::copy(&mut r.take(n), &mut io::sink())?;
    if copied != n {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}
fn read_string<R: Read>(r: &mut R) -> io::Result<String> {
    let len = read_u32(r)? as usize;
    if len > MAX_STRING {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "server sent an oversized text field"));
    }
    let bytes = read_vec(r, len)?;
    // Shown in logs and window titles: no control characters.
    Ok(String::from_utf8_lossy(&bytes).chars().map(|c| if c.is_control() { ' ' } else { c }).collect())
}

/// Longest server name / error text accepted.
const MAX_STRING: usize = 64 * 1024;
/// Smallest Diffie-Hellman modulus accepted for the macOS account login.
/// (1024-bit groups, allowing for a few leading zero bits.)
const MIN_DH_BITS: u64 = 1000;

// ---------- handshake ----------

/// Major and minor number from the server's "RFB 003.008\n".
fn parse_version(ver: &[u8; 12]) -> Result<(u32, u32)> {
    // ASCII, so that byte positions are character positions.
    let vs = std::str::from_utf8(ver).ok().filter(|v| v.is_ascii() && v.starts_with("RFB "));
    let Some(vs) = vs else {
        bail!("not a VNC server (got {:?})", String::from_utf8_lossy(ver).trim_end());
    };
    let number = |at: std::ops::Range<usize>| vs.get(at).and_then(|n| n.parse::<u32>().ok()).context("bad protocol version");
    Ok((number(4..7)?, number(8..11)?))
}

/// Runs the full RFB handshake up to and including ServerInit, then sets the
/// pixel format and encodings. Prompts on the console for credentials.
pub fn handshake(s: &mut TcpStream, creds: &mut dyn Credentials, quality: Quality) -> Result<ServerInfo> {
    let info = handshake_io(s, creds, quality)?;
    // `viewer::connect` sets timeouts so a stalling server can't hang the
    // handshake; an idle desktop afterwards is normal.
    s.set_read_timeout(None)?;
    s.set_write_timeout(None)?;
    Ok(info)
}

/// The handshake over any stream, so it can be tested with made-up servers.
#[doc(hidden)]
pub fn handshake_io<S: Read + Write>(s: &mut S, creds: &mut dyn Credentials, quality: Quality) -> Result<ServerInfo> {
    let mut ver = [0u8; 12];
    s.read_exact(&mut ver).context("reading server protocol version")?;
    let (major, minor) = parse_version(&ver)?;
    // macOS announces 3.889; anything >= 3.8 is answered with 3.8.
    let minor_used = if major > 3 || minor >= 8 {
        8
    } else if minor >= 7 {
        7
    } else {
        3
    };
    eprintln!("Server protocol: RFB {major}.{minor} (using 3.{minor_used})");
    s.write_all(format!("RFB 003.{minor_used:03}\n").as_bytes())?;

    let (sec, username) = if minor_used >= 7 {
        let n = read_u8(s)?;
        if n == 0 {
            let reason = read_string(s)?;
            bail!("server refused the connection: {reason}");
        }
        let types = read_vec(s, n as usize)?;
        let (chosen, user) = choose_security(&types, creds)?;
        s.write_all(&[chosen])?;
        (chosen, user)
    } else {
        let t = read_u32(s)?;
        if t == 0 {
            let reason = read_string(s)?;
            bail!("server refused the connection: {reason}");
        }
        // Old protocol versions let the server dictate the type: apply the
        // same downgrade rules as below.
        choose_security(&[u8::try_from(t).unwrap_or(0)], creds)?
    };

    match sec {
        SEC_NONE => eprintln!("No authentication required."),
        SEC_VNC => vnc_auth(s, creds)?,
        SEC_ARD => ard_auth(s, username.as_deref().unwrap_or_default(), creds)?,
        other => bail!("server requires unsupported security type {other}"),
    }

    if sec != SEC_NONE || minor_used >= 8 {
        let result = read_u32(s).context("reading authentication result")?;
        if result != 0 {
            let reason = if minor_used >= 8 {
                read_string(s).unwrap_or_default()
            } else {
                String::new()
            };
            if reason.is_empty() {
                bail!("authentication failed (check the username/password)");
            }
            bail!("authentication failed: {reason}");
        }
    }

    // ClientInit: shared = 1 (don't kick other viewers off). The server answers
    // immediately, so this exchange is a clean round-trip-time sample.
    let sent = std::time::Instant::now();
    s.write_all(&[1])?;

    // ServerInit
    let width = read_u16(s)?;
    let rtt = sent.elapsed();
    let (quality, tuning) = quality.resolve(rtt);
    let pf = tuning.pf;
    let height = read_u16(s)?;
    let _server_pf = read_vec(s, 16)?;
    let name = read_string(s)?;
    check_screen(width as usize, height as usize)?;

    // SetPixelFormat
    let mut msg = vec![0u8, 0, 0, 0];
    msg.extend_from_slice(&pf.to_bytes());
    s.write_all(&msg)?;

    // SetEncodings
    let encs = [ENC_ZRLE, ENC_HEXTILE, ENC_COPYRECT, ENC_RAW, ENC_CURSOR, ENC_DESKTOP_SIZE];
    let mut msg = vec![2u8, 0];
    msg.extend_from_slice(&(encs.len() as u16).to_be_bytes());
    for e in encs {
        msg.extend_from_slice(&e.to_be_bytes());
    }
    s.write_all(&msg)?;

    Ok(ServerInfo { width, height, name, rtt, quality, tuning, live: false, note: None })
}

fn choose_security(types: &[u8], creds: &mut dyn Credentials) -> Result<(u8, Option<String>)> {
    let has = |t: u8| types.contains(&t);
    if has(SEC_ARD) {
        if let Some(u) = creds.mac_username(has(SEC_VNC))? {
            return Ok((SEC_ARD, Some(u)));
        }
    }
    if creds.expects_account() && (has(SEC_VNC) || has(SEC_NONE)) {
        bail!(
            "security check: this server doesn't offer the encrypted macOS account login, only a weaker \
             method. Your account password was not sent. If you really want to use a VNC-only password, \
             clear the username in this session"
        );
    }
    if has(SEC_VNC) {
        return Ok((SEC_VNC, None));
    }
    if has(SEC_NONE) {
        if creds.expects_password() {
            bail!(
                "security check: a password is saved for this session, but the server says it needs none. \
                 It may not be the machine you expect. Remove the saved password if this is intended"
            );
        }
        return Ok((SEC_NONE, None));
    }
    bail!(
        "no supported security type (server offered {types:?}). On the Mac, enable \
         System Settings > General > Sharing > Screen Sharing (i) > \
         \"VNC viewers may control screen with password\"."
    )
}

/// Classic VNC authentication: DES-encrypt the 16-byte challenge with the
/// (bit-reversed) password as key. Passwords are limited to 8 characters.
fn vnc_auth<S: Read + Write>(s: &mut S, creds: &mut dyn Credentials) -> Result<()> {
    use des::Des;
    let challenge = read_vec(s, 16)?;
    let password = zeroize::Zeroizing::new(creds.password("VNC password: ")?);
    if password.len() > 8 {
        eprintln!("(note: VNC passwords are limited to 8 characters; extra characters are ignored)");
    }
    let mut key = [0u8; 8];
    for (k, b) in key.iter_mut().zip(password.bytes()) {
        *k = b.reverse_bits();
    }
    let cipher = Des::new_from_slice(&key).expect("8-byte key");
    let mut resp = challenge;
    for block in resp.chunks_mut(8) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }
    key.zeroize();
    s.write_all(&resp)?;
    Ok(())
}

/// Apple Remote Desktop authentication (security type 30), which lets you log
/// in with a normal macOS user account. Diffie-Hellman key agreement; the MD5
/// of the shared secret is an AES-128 key used to encrypt the credentials.
fn ard_auth<S: Read + Write>(s: &mut S, user: &str, creds: &mut dyn Credentials) -> Result<()> {
    let generator = read_u16(s)?;
    let key_len = read_u16(s)? as usize;
    if key_len == 0 || key_len > 1024 {
        bail!("bad ARD key length {key_len}");
    }
    let modulus = BigUint::from_bytes_be(&read_vec(s, key_len)?);
    let server_pub = BigUint::from_bytes_be(&read_vec(s, key_len)?);

    check_dh(generator, &modulus, &server_pub)?;

    let password = zeroize::Zeroizing::new(creds.password(&format!("Password for {user}: "))?);

    let mut rng = rand::thread_rng();
    let mut priv_bytes = vec![0u8; key_len];
    rng.fill_bytes(&mut priv_bytes);
    let private = BigUint::from_bytes_be(&priv_bytes) % &modulus;
    let public = BigUint::from(generator).modpow(&private, &modulus);
    let shared = server_pub.modpow(&private, &modulus);

    let aes_key = Md5::digest(pad_be(&shared, key_len));

    let mut creds = [0u8; 128];
    rng.fill_bytes(&mut creds);
    write_cstr(&mut creds[..64], user);
    write_cstr(&mut creds[64..], &password);

    let cipher = aes::Aes128::new_from_slice(&aes_key).expect("16-byte key");
    for block in creds.chunks_mut(16) {
        cipher.encrypt_block(GenericArray::from_mut_slice(block));
    }

    let mut msg = creds.to_vec();
    msg.extend_from_slice(&pad_be(&public, key_len));
    s.write_all(&msg)?;
    Ok(())
}

/// Refuse parameters that would make the shared secret guessable.
fn check_dh(generator: u16, modulus: &BigUint, server_pub: &BigUint) -> Result<()> {
    let one = BigUint::from(1u8);
    if modulus.bits() < MIN_DH_BITS || !modulus.bit(0) {
        bail!("security check: the server offered a weak key exchange ({} bits); password not sent", modulus.bits());
    }
    if generator < 2 || *server_pub <= one || *server_pub >= modulus - &one {
        bail!("security check: the server sent an invalid key-exchange value; password not sent");
    }
    Ok(())
}

fn pad_be(n: &BigUint, len: usize) -> Vec<u8> {
    let b = n.to_bytes_be();
    let mut out = vec![0u8; len.saturating_sub(b.len())];
    out.extend_from_slice(&b[b.len().saturating_sub(len)..]);
    out
}

fn write_cstr(buf: &mut [u8], s: &str) {
    let b = s.as_bytes();
    let n = b.len().min(buf.len() - 1);
    buf[..n].copy_from_slice(&b[..n]);
    buf[n] = 0;
}

// ---------- client -> server messages ----------

pub fn update_request(incremental: bool, x: u16, y: u16, w: u16, h: u16) -> Vec<u8> {
    let mut m = vec![3u8, incremental as u8];
    for v in [x, y, w, h] {
        m.extend_from_slice(&v.to_be_bytes());
    }
    m
}

pub fn key_event(down: bool, keysym: u32) -> Vec<u8> {
    let mut m = vec![4u8, down as u8, 0, 0];
    m.extend_from_slice(&keysym.to_be_bytes());
    m
}

pub fn pointer_event(mask: u8, x: u16, y: u16) -> Vec<u8> {
    let mut m = vec![5u8, mask];
    m.extend_from_slice(&x.to_be_bytes());
    m.extend_from_slice(&y.to_be_bytes());
    m
}

/// ClientCutText. The classic protocol only carries Latin-1.
pub fn cut_text(text: &str) -> Vec<u8> {
    let bytes: Vec<u8> = text
        .chars()
        .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
        .collect();
    let mut m = vec![6u8, 0, 0, 0];
    m.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    m.extend_from_slice(&bytes);
    m
}

#[cfg(test)]
mod security_tests {
    use super::*;

    fn fixed(u: &str, p: &str) -> FixedCredentials {
        FixedCredentials { username: u.into(), password: p.into() }
    }

    #[test]
    fn account_password_is_never_downgraded() {
        assert!(choose_security(&[SEC_VNC], &mut fixed("me", "pw")).is_err());
        assert!(choose_security(&[SEC_NONE], &mut fixed("me", "pw")).is_err());
        assert_eq!(choose_security(&[SEC_VNC, SEC_ARD], &mut fixed("me", "pw")).unwrap().0, SEC_ARD);
        assert_eq!(choose_security(&[SEC_VNC], &mut fixed("", "pw")).unwrap().0, SEC_VNC);
        assert!(choose_security(&[SEC_NONE], &mut fixed("", "pw")).is_err());
        assert_eq!(choose_security(&[SEC_NONE], &mut fixed("", "")).unwrap().0, SEC_NONE);
    }

    #[test]
    fn weak_key_exchange_is_refused() {
        let one = BigUint::from(1u8);
        let good = (BigUint::from(1u8) << 1024usize) - &one;
        let half = &good >> 1;
        assert!(check_dh(2, &good, &half).is_ok());
        assert!(check_dh(2, &BigUint::from(0u8), &half).is_err());
        assert!(check_dh(2, &(&good >> 64), &BigUint::from(5u8)).is_err());
        for bad in [BigUint::from(0u8), one.clone(), &good - &one, good.clone()] {
            assert!(check_dh(2, &good, &bad).is_err());
        }
        assert!(check_dh(1, &good, &half).is_err());
    }

    #[test]
    fn damaged_versions_are_errors() {
        assert_eq!(parse_version(b"RFB 003.889\n").unwrap(), (3, 889));
        for bad in [b"RFB 00\xff.008\n", b"RFB 003.\xff08\n", b"RFB \xc3\xa9\xc3\xa9\xc3\xa9\xc3\xa9", b"HTTP/1.1 200"] {
            assert!(parse_version(bad).is_err());
        }
    }

    #[test]
    fn oversized_text_is_refused() {
        let mut d: &[u8] = &u32::MAX.to_be_bytes();
        assert!(read_string(&mut d).is_err());
    }
}
