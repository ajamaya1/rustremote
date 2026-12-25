//! The encrypted records that carry all control messages after the login:
//! AES-128-CBC, with a SHA-1 over a running number and the content. (Apple's
//! format; keys come from the Mac, protected by the key from the login.)

use std::io::{self, Read};
use std::sync::{Arc, Mutex};

use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use anyhow::{ensure, Result};
use sha1::{Digest, Sha1};
use zeroize::Zeroize;

use crate::Refused;

/// Largest message that fits a record.
pub const MAX_BODY: usize = 65520 - 22;

fn damaged() -> Refused {
    Refused("the connection was stopped: what came from the Mac was damaged or changed on the way. Connect again. If it keeps happening, try another network".into())
}

pub struct Records {
    key: Aes128,
    send_iv: [u8; 16],
    receive_iv: [u8; 16],
    sent: u32,
    received: u32,
}

impl Records {
    /// `wrap`: the key from the login; records need `install` first.
    pub fn new(wrap: &[u8; 16]) -> Self {
        Self { key: Aes128::new(wrap.into()), send_iv: [0; 16], receive_iv: [0; 16], sent: 0, received: 0 }
    }

    /// Take new keys from a 36-byte message (number, key, start value).
    pub fn install(&mut self, body: &[u8]) -> Result<()> {
        ensure!(body.len() == 36, "bad key message");
        let (mut key, mut iv) = ([0; 16], [0; 16]);
        key.copy_from_slice(&body[4..20]);
        iv.copy_from_slice(&body[20..]);
        self.key.decrypt_block(GenericArray::from_mut_slice(&mut key));
        self.key.decrypt_block(GenericArray::from_mut_slice(&mut iv));
        self.key = Aes128::new(&key.into());
        (self.send_iv, self.receive_iv) = (iv, iv);
        key.zeroize();
        Ok(())
    }

    fn digest(number: u32, content: &[u8]) -> [u8; 20] {
        Sha1::new().chain_update(number.to_be_bytes()).chain_update(content).finalize().into()
    }

    /// Appends `body` to `out` as one record.
    pub fn seal(&mut self, body: &[u8], out: &mut Vec<u8>) {
        assert!(body.len() <= MAX_BODY, "split larger messages");
        let len = (body.len() + 22).next_multiple_of(16).max(32);
        out.extend((len as u16).to_be_bytes());
        let at = out.len();
        out.extend((body.len() as u16).to_be_bytes());
        out.extend(body);
        out.resize(at + len - 20, 0);
        let d = Self::digest(self.sent, &out[at..]);
        out.extend(d);
        self.sent = self.sent.wrapping_add(1);
        for block in out[at..].as_chunks_mut::<16>().0 {
            block.iter_mut().zip(self.send_iv).for_each(|(a, b)| *a ^= b);
            self.key.encrypt_block(GenericArray::from_mut_slice(block));
            self.send_iv.copy_from_slice(block);
        }
    }

    /// Decrypts a record in place; the content is at `2..2 + length`.
    pub fn open(&mut self, data: &mut [u8]) -> Result<usize, Refused> {
        if data.len() < 32 || !data.len().is_multiple_of(16) {
            return Err(damaged());
        }
        for block in data.as_chunks_mut::<16>().0 {
            let next = *block;
            self.key.decrypt_block(GenericArray::from_mut_slice(block));
            block.iter_mut().zip(self.receive_iv).for_each(|(a, b)| *a ^= b);
            self.receive_iv = next;
        }
        let (content, tag) = data.split_at(data.len() - 20);
        let right = Self::digest(self.received, content).iter().zip(tag).fold(0, |d, (a, b)| d | (a ^ b)) == 0;
        let n = u16::from_be_bytes([content[0], content[1]]) as usize;
        if !right || n + 2 > content.len() {
            return Err(damaged());
        }
        self.received = self.received.wrapping_add(1);
        Ok(n)
    }
}

/// Reads records as one stream. Never reads ahead past the current record:
/// the next one may need new keys.
pub struct RecordReader<R: Read> {
    inner: R,
    records: Arc<Mutex<Records>>,
    buf: Vec<u8>,
    at: usize,
    end: usize,
}

impl<R: Read> RecordReader<R> {
    pub fn new(inner: R, records: Arc<Mutex<Records>>) -> Self {
        Self { inner, records, buf: Vec::new(), at: 0, end: 0 }
    }
}

impl<R: Read> Read for RecordReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.at == self.end {
            let mut n = [0; 2];
            self.inner.read_exact(&mut n)?;
            self.buf.resize(u16::from_be_bytes(n) as usize, 0);
            self.inner.read_exact(&mut self.buf)?;
            let n = self.records.lock().unwrap().open(&mut self.buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            (self.at, self.end) = (2, 2 + n);
        }
        let n = out.len().min(self.end - self.at);
        out[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (Records, Records) {
        let (mut a, mut b) = (Records::new(&[9; 16]), Records::new(&[9; 16]));
        a.install(&[3; 36]).unwrap();
        b.install(&[3; 36]).unwrap();
        (a, b)
    }

    #[test]
    fn records_survive_the_trip_in_order() {
        let (mut a, b) = pair();
        let (mut wire, mut all) = (Vec::new(), Vec::new());
        for n in [1usize, 8, 10, 11, 300, 0, MAX_BODY] {
            let body: Vec<u8> = (0..n).map(|i| (i * 7 + n) as u8).collect();
            a.seal(&body, &mut wire);
            all.extend(body);
        }
        let mut got = vec![0; all.len()];
        RecordReader::new(&wire[..], Arc::new(Mutex::new(b))).read_exact(&mut got).unwrap();
        assert!(got == all);
    }

    #[test]
    fn changed_or_repeated_records_are_refused() {
        let (mut a, mut b) = pair();
        let mut wire = Vec::new();
        a.seal(b"hello", &mut wire);
        let mut bad = wire[2..].to_vec();
        bad[3] ^= 1;
        assert!(pair().1.open(&mut bad).is_err());
        assert_eq!(b.open(&mut wire[2..].to_vec()).unwrap(), 5);
        assert!(b.open(&mut wire[2..].to_vec()).is_err(), "a replay");
        assert!(b.open(&mut [0; 16]).is_err());
    }
}
