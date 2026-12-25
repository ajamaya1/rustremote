//! Sync between the owner's own devices, without a server or an account.
//!
//! - [`book`]: what is carried over, cut out of the vault's sessions and logins.
//! - [`desk`]: the part that needs an open vault: encrypts, signs, merges.
//! - [`shelf`]: every item in several versions, encrypted. Works while locked.
//! - [`roster`]: which devices belong together, as signed statements.
//! - [`wire`]: the encrypted conversation between two devices.
//! - [`network`]: the list of Tailscale computers, for devices that can't see it.
//! - [`words`]: what the screens say.
//! - [`service`]: threads, timing and the interface for the screens.
//!
//! Lock order: the vault first, then the shelf. Never ask for the vault while
//! holding the shelf.

pub mod book;
pub mod desk;
pub mod network;
pub mod roster;
pub mod service;
pub mod shelf;
pub mod wire;
pub mod words;

#[cfg(test)]
mod tests;

use blake2::{Blake2s256, Digest};
use zeroize::Zeroizing;

pub type Id = [u8; 16];
pub type Key = Zeroizing<[u8; 32]>;

/// Not used by anything else that is registered.
pub const PORT: u16 = 27417;

pub(crate) fn random<const N: usize>() -> Zeroizing<[u8; N]> {
    let mut b = Zeroizing::new([0u8; N]);
    rand::RngCore::fill_bytes(&mut rand::thread_rng(), &mut b[..]);
    b
}

/// A name for some data. `what` keeps the uses apart.
pub(crate) fn hash(what: &str, parts: &[&[u8]]) -> Id {
    let mut h = Blake2s256::new();
    for p in std::iter::once(what.as_bytes()).chain(parts.iter().copied()) {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p);
    }
    *h.finalize().first_chunk().unwrap()
}

/// Writes the one fixed form that is signed, stored and sent.
#[derive(Default)]
pub(crate) struct Out(pub Vec<u8>);

impl Out {
    pub fn raw(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.raw(&[v])
    }
    pub fn u32(&mut self, v: usize) -> &mut Self {
        self.raw(&(v as u32).to_le_bytes())
    }
    pub fn u64(&mut self, v: u64) -> &mut Self {
        self.raw(&v.to_le_bytes())
    }
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.u32(b.len()).raw(b)
    }
    pub fn list<T>(&mut self, items: impl ExactSizeIterator<Item = T>, mut each: impl FnMut(&mut Self, T)) -> &mut Self {
        self.u32(items.len());
        items.for_each(|i| each(self, i));
        self
    }
}

/// Reads it back. Every length is checked; `None` = damaged.
pub(crate) struct In<'a>(pub &'a [u8]);

impl<'a> In<'a> {
    pub fn raw(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    pub fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.raw(N)?.try_into().ok()
    }
    pub fn u8(&mut self) -> Option<u8> {
        Some(self.arr::<1>()?[0])
    }
    pub fn flag(&mut self) -> Option<bool> {
        self.u8().and_then(|b| (b < 2).then_some(b == 1))
    }
    pub fn u32(&mut self) -> Option<usize> {
        Some(u32::from_le_bytes(self.arr()?) as usize)
    }
    pub fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.arr()?))
    }
    pub fn bytes(&mut self, max: usize) -> Option<&'a [u8]> {
        let n = self.u32().filter(|n| *n <= max)?;
        self.raw(n)
    }
    pub fn text(&mut self, max: usize) -> Option<String> {
        String::from_utf8(self.bytes(max)?.to_vec()).ok()
    }
    pub fn list<T>(&mut self, max: usize, mut each: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let n = self.u32().filter(|n| *n <= max)?;
        let mut v = Vec::new(); // not sized by a number that may be a lie
        for _ in 0..n {
            v.push(each(self)?);
        }
        Some(v)
    }
    pub fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}
