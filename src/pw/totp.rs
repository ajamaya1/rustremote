//! One-time codes (RFC 6238) from the secret a login holds.

use hmac::{Hmac, Mac};
use zeroize::Zeroizing;

use super::{Problem, Result, Secret, Stop};

pub struct Totp {
    secret: Zeroizing<Vec<u8>>,
    algorithm: Algorithm,
    digits: u32,
    period: u64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Algorithm {
    Sha1,
    Sha256,
    Sha512,
}

fn algorithm(name: &str) -> Option<Algorithm> {
    match name.to_ascii_uppercase().trim_start_matches("HMAC").replace('-', "").as_str() {
        "" | "SHA1" => Some(Algorithm::Sha1),
        "SHA256" => Some(Algorithm::Sha256),
        "SHA512" => Some(Algorithm::Sha512),
        _ => None,
    }
}

fn base32(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::with_capacity(text.len()));
    let (mut bits, mut n) = (0u32, 0);
    for c in text.bytes().filter(|c| !matches!(c, b' ' | b'-' | b'=')) {
        let v = match c.to_ascii_uppercase() {
            c @ b'A'..=b'Z' => c - b'A',
            c @ b'2'..=b'7' => c - b'2' + 26,
            _ => return None,
        };
        bits = bits << 5 | u32::from(v);
        n += 5;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
            bits &= (1 << n) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn percent(text: &str) -> Option<Secret> {
    let mut out = Zeroizing::new(Vec::with_capacity(text.len()));
    let mut it = text.bytes();
    while let Some(b) = it.next() {
        out.push(match b {
            b'%' => {
                let (a, b) = (char::from(it.next()?).to_digit(16)?, char::from(it.next()?).to_digit(16)?);
                (a * 16 + b) as u8
            }
            b => b,
        });
    }
    std::str::from_utf8(&out).ok().map(|s| Zeroizing::new(s.to_string()))
}

impl Totp {
    pub fn new(secret: &str, digits: &str, period: &str, algo: &str) -> Option<Self> {
        let number = |t: &str, usual: u64| if t.trim().is_empty() { Some(usual) } else { t.trim().parse().ok() };
        let (digits, period) = (number(digits, 6)?, number(period, 30)?);
        if !(6..=8).contains(&digits) || !(1..=3600).contains(&period) {
            return None;
        }
        Some(Self { secret: base32(secret)?, algorithm: algorithm(algo)?, digits: digits as u32, period })
    }

    /// `otpauth://totp/name?secret=...`, or KeeOtp's `key=...&size=6&step=30`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let query = match text.strip_prefix("otpauth://totp/") {
            Some(rest) => rest.split_once('?')?.1,
            None if text.contains("://") => return None,
            None => text,
        };
        let get = |names: [&str; 2]| {
            let v = query.split('&').filter_map(|p| p.split_once('=')).find(|(k, _)| names.contains(k)).map_or("", |(_, v)| v);
            percent(v)
        };
        if !get(["encoder", "type"])?.is_empty() {
            return None; // Steam and counter-based codes work differently
        }
        Self::new(&get(["secret", "key"])?, &get(["digits", "size"])?, &get(["period", "step"])?, &get(["algorithm", "otpHashMode"])?)
    }

    fn at(&self, time: u64) -> Secret {
        let counter = (time / self.period).to_be_bytes();
        // SAFETY of `unwrap`: HMAC takes keys of any length.
        macro_rules! mac {
            ($h:ty) => {{
                let mut m = Hmac::<$h>::new_from_slice(&self.secret).unwrap();
                m.update(&counter);
                m.finalize().into_bytes().to_vec()
            }};
        }
        let h = Zeroizing::new(match self.algorithm {
            Algorithm::Sha1 => mac!(sha1::Sha1),
            Algorithm::Sha256 => mac!(sha2::Sha256),
            Algorithm::Sha512 => mac!(sha2::Sha512),
        });
        let at = (h[h.len() - 1] & 15) as usize;
        let n = u32::from_be_bytes([h[at] & 0x7f, h[at + 1], h[at + 2], h[at + 3]]);
        Zeroizing::new(format!("{:0w$}", n % 10u32.pow(self.digits), w = self.digits as usize))
    }

    /// The code as it is now. One that is about to end is waited out, or it
    /// would be too late by the time it is typed.
    pub fn now(&self, stop: &Stop) -> Result<Secret> {
        loop {
            stop.check()?;
            let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|_| Problem::Other("This computer's clock is wrong.".into()))?.as_secs();
            if self.period < 10 || self.period - time % self.period > 2 {
                return Ok(self.at(time));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples in RFC 6238, appendix B.
    #[test]
    fn rfc_examples() {
        let b32 = |s: &str| {
            let bits: String = s.bytes().map(|b| format!("{b:08b}")).collect();
            bits.as_bytes().chunks(5).map(|c| {
                let v = u8::from_str_radix(&format!("{:0<5}", std::str::from_utf8(c).unwrap()), 2).unwrap();
                char::from(b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[v as usize])
            }).collect::<String>()
        };
        let digits = "1234567890".repeat(7);
        for (algo, len, codes) in [
            ("SHA1", 20, ["94287082", "07081804", "14050471", "89005924", "69279037", "65353130"]),
            ("HMAC-SHA-256", 32, ["46119246", "68084774", "67062674", "91819424", "90698825", "77737706"]),
            ("sha512", 64, ["90693936", "25091201", "99943326", "93441116", "38618901", "47863826"]),
        ] {
            let t = Totp::new(&b32(&digits[..len]), "8", "", algo).unwrap();
            for (time, code) in [59, 1111111109, 1111111111, 1234567890, 2000000000, 20000000000].into_iter().zip(codes) {
                assert_eq!(t.at(time).as_str(), code, "{algo} {time}");
            }
        }
    }

    #[test]
    fn forms_of_the_secret() {
        let a = Totp::parse("otpauth://totp/Site:amy?secret=GEZD%20GNBV&period=60&digits=7&algorithm=SHA256").unwrap();
        assert_eq!((a.digits, a.period, a.algorithm, a.secret.as_slice()), (7, 60, Algorithm::Sha256, &b"12345"[..]));
        let b = Totp::parse("key=GEZDGNBV&size=8").unwrap();
        assert_eq!((b.digits, b.period, b.secret.as_slice()), (8, 30, &b"12345"[..]));
        for bad in ["", "otpauth://hotp/x?secret=GEZDGNBV", "otpauth://totp/x", "otpauth://totp/x?secret=", "otpauth://totp/x?secret=1",
            "otpauth://totp/x?secret=GEZDGNBV&digits=0", "otpauth://totp/x?secret=GEZDGNBV&digits=99", "otpauth://totp/x?secret=GEZDGNBV&period=0",
            "otpauth://totp/x?secret=GEZDGNBV&algorithm=MD5", "otpauth://totp/x?secret=GEZDGNBV&encoder=steam", "otpauth://totp/x?secret=%", "https://x/?secret=GEZDGNBV"] {
            assert!(Totp::parse(bad).is_none(), "{bad}");
        }
        assert!(a.now(&Stop::after(std::time::Duration::from_secs(9))).unwrap().len() == 7);
    }
}
