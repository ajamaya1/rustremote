//! The conversation between two devices, over TCP.
//!
//! Known devices use Noise's IK handshake: the caller must know the key of the
//! device it calls, and shows its own. A caller that isn't in the list gets no
//! answer. A new device uses SPAKE2 with the digits a person typed, and then
//! Noise's XXpsk0 handshake with the strong key that comes out of that.
//!
//! An exchange checks everything it got and then saves once. Whatever breaks
//! it before that changes nothing.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Result};
use snow::{Builder, HandshakeState, TransportState};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use super::desk::NewDevice;
use super::roster::{Device, Roster, Statement, MAX_LIST};
use super::shelf::{Head, Shelf, Version, MAX_ADDRESSES, MAX_ITEMS, MAX_SEALED, MAX_STAMP, MAX_VERSIONS};
use super::{Id, In, Key, Out};

const SYNC: &[u8; 4] = b"RR1s";
const PAIR: &[u8; 4] = b"RR1p";
const IK: &str = "Noise_IK_25519_ChaChaPoly_BLAKE2s";
const XX: &str = "Noise_XXpsk0_25519_ChaChaPoly_BLAKE2s";

/// The longest silence, and the longest conversation.
const SILENCE: Duration = Duration::from_millis(if cfg!(test) { 3000 } else { 20_000 });
const WHOLE: Duration = Duration::from_secs(120);
/// ... and until the caller has shown who it is.
const OPENING: Duration = Duration::from_secs(15);
const MAX_HANDSHAKE: usize = 2048;
const CHUNK: usize = 65535 - 16;
const MAX_HELLO: usize = 8 << 20;
const MAX_HEADS: usize = MAX_ITEMS * MAX_VERSIONS;
/// Versions sent in one exchange; the rest goes in the next.
const BUDGET: usize = 32 << 20;

/// The bytes on the wire, with a time limit on everything.
struct Raw {
    s: TcpStream,
    until: Instant,
}

impl Raw {
    fn new(s: TcpStream) -> Result<Self> {
        s.set_nonblocking(false)?;
        s.set_nodelay(true)?;
        Ok(Self { s, until: Instant::now() + OPENING })
    }

    fn left(&self) -> Result<Duration> {
        let left = self.until.saturating_duration_since(Instant::now()).min(SILENCE);
        ensure!(left > Duration::from_millis(1), "it took too long");
        Ok(left)
    }

    fn read(&mut self, mut buf: &mut [u8]) -> Result<()> {
        while !buf.is_empty() {
            self.s.set_read_timeout(Some(self.left()?))?;
            match self.s.read(buf) {
                Ok(0) => bail!("the other device hung up"),
                Ok(n) => buf = &mut buf[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn write(&mut self, mut b: &[u8]) -> Result<()> {
        while !b.is_empty() {
            self.s.set_write_timeout(Some(self.left()?))?;
            match self.s.write(b) {
                Ok(0) => bail!("the other device hung up"),
                Ok(n) => b = &b[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn send(&mut self, b: &[u8]) -> Result<()> {
        let n = u16::try_from(b.len())?;
        self.write(&[&n.to_le_bytes(), b].concat())
    }

    fn recv(&mut self, max: usize) -> Result<Vec<u8>> {
        let mut n = [0; 2];
        self.read(&mut n)?;
        let n = u16::from_le_bytes(n) as usize;
        ensure!(n <= max, "too long a message");
        let mut b = vec![0; n];
        self.read(&mut b)?;
        Ok(b)
    }

    fn step_out(&mut self, h: &mut HandshakeState) -> Result<()> {
        let mut b = vec![0; MAX_HANDSHAKE];
        let n = h.write_message(&[], &mut b)?;
        self.send(&b[..n])
    }

    fn step_in(&mut self, h: &mut HandshakeState) -> Result<()> {
        let b = self.recv(MAX_HANDSHAKE)?;
        h.read_message(&b, &mut vec![0; MAX_HANDSHAKE])?;
        Ok(())
    }
}

/// An encrypted connection. Each side knows who the other one is.
pub struct Chan {
    raw: Raw,
    noise: TransportState,
    first: bool,
}

impl Chan {
    fn new(mut raw: Raw, h: HandshakeState) -> Result<Self> {
        raw.until = Instant::now() + WHOLE;
        Ok(Self { raw, first: h.is_initiator(), noise: h.into_transport_mode()? })
    }

    fn peer(&self) -> Result<[u8; 32]> {
        self.noise.get_remote_static().and_then(|k| k.try_into().ok()).ok_or_else(|| anyhow!("no key"))
    }

    fn send(&mut self, b: &[u8]) -> Result<()> {
        let mut framed = (b.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(b);
        let mut out = vec![0; CHUNK + 16];
        for part in framed.chunks(CHUNK) {
            let n = self.noise.write_message(part, &mut out)?;
            self.raw.send(&out[..n])?;
        }
        Ok(())
    }

    fn recv(&mut self, max: usize) -> Result<Vec<u8>> {
        let (mut all, mut buf) = (Vec::new(), vec![0; CHUNK + 16]);
        loop {
            let part = self.raw.recv(CHUNK + 16)?;
            let n = self.noise.read_message(&part, &mut buf)?;
            all.extend_from_slice(&buf[..n]);
            let Some(len) = all.first_chunk::<4>() else { bail!("too short a message") };
            let len = u32::from_le_bytes(*len) as usize;
            ensure!(len <= max && all.len() <= len + 4, "too long a message");
            if all.len() == len + 4 {
                return Ok(all.split_off(4));
            }
            // Each part but the last is full, so nobody can send crumbs forever.
            ensure!(n == CHUNK, "a broken message");
        }
    }

    /// Both sides send something; never both at the same time.
    fn swap(&mut self, b: &[u8], max: usize) -> Result<Vec<u8>> {
        if self.first {
            self.send(b)?;
            self.recv(max)
        } else {
            let r = self.recv(max)?;
            self.send(b)?;
            Ok(r)
        }
    }
}

fn read_all<T>(b: &[u8], f: impl FnOnce(&mut In) -> Option<T>) -> Result<T> {
    let mut i = In(b);
    f(&mut i).filter(|_| i.end().is_some()).ok_or_else(|| anyhow!("a message that makes no sense"))
}

// ------------------------------------------------------------ opening

/// Calls a known device.
pub fn call(s: TcpStream, mine: &Key, theirs: &[u8; 32], group: &Id) -> Result<Chan> {
    let mut raw = Raw::new(s)?;
    raw.write(SYNC)?;
    let mut h = Builder::new(IK.parse()?).prologue(&[&SYNC[..], group].concat())?.local_private_key(&mine[..])?.remote_public_key(theirs)?.build_initiator()?;
    raw.step_out(&mut h)?;
    raw.step_in(&mut h)?;
    Chan::new(raw, h)
}

/// What a caller wants.
pub enum Caller {
    Sync(Greeting),
    Pair(Greeting),
}

/// A caller who hasn't shown a key yet.
pub struct Greeting(Raw);

pub fn greet(s: TcpStream) -> Result<Caller> {
    let mut raw = Raw::new(s)?;
    let mut what = [0; 4];
    raw.read(&mut what)?;
    match &what {
        SYNC => Ok(Caller::Sync(Greeting(raw))),
        PAIR => Ok(Caller::Pair(Greeting(raw))),
        _ => bail!("not one of us"),
    }
}

impl Greeting {
    /// Answers a device in the list, or one that was removed from it (which is
    /// told so). Anyone else gets no answer.
    pub fn answer(mut self, mine: &Key, roster: &Roster) -> Result<(Chan, Id)> {
        let mut h = Builder::new(IK.parse()?).prologue(&[&SYNC[..], &roster.group].concat())?.local_private_key(&mine[..])?.build_responder()?;
        self.0.step_in(&mut h)?;
        let (id, _) = h.get_remote_static().and_then(|k| roster.by_call_key(k)).ok_or_else(|| anyhow!("an unknown device"))?;
        self.0.step_out(&mut h)?;
        Ok((Chan::new(self.0, h)?, id))
    }
}

// ------------------------------------------------------------ exchange

/// This device's part in an exchange.
pub struct Side<'a> {
    pub shelf: &'a Mutex<Option<Shelf>>,
    /// Writes the shelf to the disk.
    pub save: &'a dyn Fn(&Shelf) -> Result<()>,
    pub now: &'a dyn Fn() -> u64,
    /// Where other devices can call this one. Empty if they can't.
    pub at: Vec<SocketAddr>,
    /// May an address that another device told be called?
    pub allowed: &'a dyn Fn(&SocketAddr) -> bool,
    /// The Tailscale computers this one sees (see `network`).
    pub network: Option<Vec<u8>>,
    /// This device can't see them itself.
    pub wants_network: bool,
}

#[derive(Default, Debug, PartialEq)]
pub struct Report {
    pub changed: bool,
    /// There was too much for one exchange.
    pub more: bool,
    /// What the other device sees on Tailscale, as it was sent.
    pub network: Option<Vec<u8>>,
}

struct Hello {
    now: u64,
    at: Vec<SocketAddr>,
    digest: Id,
    statements: Vec<Statement>,
    others: Vec<(Id, Vec<SocketAddr>)>,
    has_network: bool,
    wants_network: bool,
}

fn write_addresses(o: &mut Out, at: &[SocketAddr]) {
    o.list(at.iter().take(MAX_ADDRESSES), |o, a| {
        o.bytes(a.to_string().as_bytes());
    });
}
fn read_addresses(i: &mut In) -> Option<Vec<SocketAddr>> {
    i.list(MAX_ADDRESSES, |i| i.text(64)?.parse().ok())
}

impl Side<'_> {
    fn look<T>(&self, f: impl FnOnce(&Shelf) -> T) -> Result<T> {
        let g = self.shelf.lock().unwrap_or_else(|e| e.into_inner());
        Ok(f(g.as_ref().filter(|s| s.on).ok_or_else(|| anyhow!("sync is off"))?))
    }

    /// One change, saved before it counts.
    fn change<T>(&self, group: &Id, f: impl FnOnce(&mut Shelf) -> Result<T>) -> Result<T> {
        let mut g = self.shelf.lock().unwrap_or_else(|e| e.into_inner());
        let old = g.as_ref().filter(|s| s.on && s.roster.group == *group).ok_or_else(|| anyhow!("sync was turned off"))?;
        let mut new = old.clone();
        let t = f(&mut new)?;
        (self.save)(&new)?;
        *g = Some(new);
        Ok(t)
    }
}

const HELLO: u8 = 0;
const OUT: u8 = 1;

/// Brings both devices up to date with each other.
pub fn exchange(ch: &mut Chan, peer: Id, side: &Side) -> Result<Report> {
    let now = (side.now)();
    let wants_network = side.wants_network && side.network.is_none();
    let (hello, roster, digest) = side.look(|s| {
        let digest = s.digest();
        let mut o = Out::default();
        if !s.roster.members().contains_key(&peer) {
            // Removed: it hears that, and nothing else.
            let r = s.roster.removal_of(&peer);
            o.u8(OUT).list(r.into_iter(), |o, s| s.write(o));
        } else {
            o.u8(HELLO).u64(now);
            write_addresses(&mut o, &side.at);
            o.raw(&digest).list(s.roster.statements(), |o, s| s.write(o));
            let others: Vec<_> = s.contacts.iter().filter(|(id, c)| **id != peer && !c.at.is_empty() && s.roster.members().contains_key(*id)).take(256).collect();
            o.list(others.into_iter(), |o, (id, c)| write_addresses(o.raw(id), &c.at));
            o.u8(side.network.is_some().into()).u8(wants_network.into());
        }
        (o.0, s.roster.clone(), digest)
    })?;
    let group = roster.group;
    let theirs = ch.swap(&hello, MAX_HELLO)?;
    let mut merged = roster.clone();
    if theirs.first() == Some(&OUT) {
        let mut said = read_all(&theirs[1..], |i| i.list(MAX_LIST, Statement::read))?;
        said.retain(Statement::is_removal);
        merged.merge(said)?;
        let changed = merged != roster;
        if changed {
            side.change(&group, |s| s.roster.merge(merged.statements().cloned().collect()))?;
        }
        return Ok(Report { changed, ..Default::default() });
    }
    let theirs = read_all(&theirs, |i| {
        i.u8()?;
        let others = |i: &mut In| Some((i.arr()?, read_addresses(i)?));
        Some(Hello { now: i.u64()?, at: read_addresses(i)?, digest: i.arr()?, statements: i.list(MAX_LIST, Statement::read)?, others: i.list(256, others)?, has_network: i.flag()?, wants_network: i.flag()? })
    })?;
    ensure!(now < MAX_STAMP && theirs.now < MAX_STAMP, "a clock that can't be right");
    let mut said = theirs.statements;
    if !roster.members().contains_key(&peer) {
        // It is out. It can still remove others, but add nothing.
        said.retain(Statement::is_removal);
    }
    let new_words = merged.merge(said)?;
    let me = side.look(|s| s.me)?;
    if !merged.members().contains_key(&peer) || !merged.members().contains_key(&me) {
        // One of the two is out: only that news is taken.
        side.change(&group, |s| s.roster.merge(merged.statements().cloned().collect()))?;
        return Ok(Report { changed: new_words, ..Default::default() });
    }

    let (mut new, mut more) = (Vec::new(), false);
    if digest != theirs.digest {
        let heads = side.look(|s| s.heads())?;
        let mut o = Out::default();
        o.list(heads.iter(), |o, h| h.write(o));
        let heads = ch.swap(&o.0, MAX_HEADS * 64 + 4)?;
        let mut heads = read_all(&heads, |i| i.list(MAX_HEADS, Head::read))?;
        // Nobody vouches for changes by a device that sneaked in.
        heads.retain(|h| merged.known(&h.writer).is_some());

        let want = side.look(|s| s.wanted(&heads))?;
        let mut o = Out::default();
        o.list(want.iter(), |o, id| {
            o.raw(id);
        });
        let asked = ch.swap(&o.0, MAX_HEADS * 16 + 4)?;
        let asked: Vec<Id> = read_all(&asked, |i| i.list(MAX_HEADS, |i| i.arr()))?;

        let parcel = side.look(|s| pack(s, &asked))?;
        let got = ch.swap(&parcel, BUDGET + MAX_SEALED + 1024)?;
        let (rest, list) = read_all(&got, |i| Some((i.flag()?, i.list(MAX_HEADS, Version::read)?)))?;
        let mut want: BTreeSet<Id> = want.into_iter().collect();
        for v in &list {
            ensure!(want.remove(&v.head.id), "something that wasn't asked for");
            ensure!(v.genuine(&merged), "a change that isn't genuine");
        }
        more = rest || parcel[0] == 1;
        new = list;
    }

    let changed = side.change(&group, |s| {
        s.tick(now);
        let words = s.roster.merge(merged.statements().cloned().collect())?;
        let at: Vec<SocketAddr> = theirs.at.iter().filter(|a| (side.allowed)(a)).copied().collect();
        s.met(peer, &at, now, (theirs.now as i64).saturating_sub(now as i64));
        for (id, at) in &theirs.others {
            // Only for devices that never said it themselves.
            if *id != s.me && s.roster.members().contains_key(id) && !s.contacts.get(id).is_some_and(|c| c.last != 0) {
                s.contacts.entry(*id).or_default().at = at.iter().filter(|a| (side.allowed)(a)).copied().collect();
            }
        }
        Ok(s.add(new)? || words)
    })?;
    // Only now does the caller know that the other side has it as well.
    ensure!(ch.swap(b"done", 4)? == b"done", "the other device couldn't save");
    // An extra: the exchange is good without it.
    let mut network = None;
    if let Some(n) = side.network.as_ref().filter(|_| theirs.wants_network) {
        let _ = ch.send(n);
    } else if wants_network && theirs.has_network {
        network = ch.recv(super::network::MAX).ok();
    }
    Ok(Report { changed, more, network })
}

fn pack(s: &Shelf, asked: &[Id]) -> Vec<u8> {
    let all: BTreeMap<Id, &Version> = s.items().flat_map(|(_, v)| v).map(|v| (v.head.id, v)).collect();
    let mut size = 0;
    let mut list: Vec<&Version> = Vec::new();
    let mut left = false;
    for v in asked.iter().filter_map(|id| all.get(id)) {
        size += v.size();
        if size > BUDGET {
            left = true;
            break;
        }
        list.push(v);
    }
    let mut o = Out::default();
    o.u8(left.into()).list(list.into_iter(), |o, v| v.write(o));
    o.0
}

// ------------------------------------------------------------ adding a device

/// How many digits a person types.
pub const DIGITS: usize = 8;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Refusal {
    /// Both devices already share with others.
    BothInGroups,
    /// The new device shares with others, and this one is alone.
    OtherWayRound,
    Locked,
}

fn sides() -> (Identity, Identity) {
    (Identity::new(b"rustremote new device 1"), Identity::new(b"rustremote known device 1"))
}

fn strong(k: Vec<u8>) -> Result<Key> {
    k[..].try_into().map(Key::new).map_err(|_| anyhow!("bad key"))
}

/// The device where the code is typed. Fails if the code is wrong, and equally
/// if the other side doesn't know it.
pub fn pair_call(s: TcpStream, code: &str, mine: &Key) -> Result<Chan> {
    let mut raw = Raw::new(s)?;
    raw.write(PAIR)?;
    let (a, b) = sides();
    let (state, msg) = Spake2::<Ed25519Group>::start_a(&Password::new(code.as_bytes()), &a, &b);
    raw.send(&msg)?;
    let key = strong(state.finish(&raw.recv(64)?).map_err(|e| anyhow!("{e:?}"))?)?;
    let mut h = Builder::new(XX.parse()?).prologue(PAIR)?.psk(0, &key)?.local_private_key(&mine[..])?.build_initiator()?;
    raw.step_out(&mut h)?;
    raw.step_in(&mut h)?;
    raw.step_out(&mut h)?;
    Chan::new(raw, h)
}

impl Greeting {
    /// The device that shows the code. `Ok(None)` = the wrong code.
    pub fn pair(mut self, code: &str, mine: &Key) -> Result<Option<Chan>> {
        let (a, b) = sides();
        let theirs = self.0.recv(64)?;
        let (state, msg) = Spake2::<Ed25519Group>::start_b(&Password::new(code.as_bytes()), &a, &b);
        let key = strong(state.finish(&theirs).map_err(|e| anyhow!("{e:?}"))?)?;
        self.0.send(&msg)?;
        let mut h = Builder::new(XX.parse()?).prologue(PAIR)?.psk(0, &key)?.local_private_key(&mine[..])?.build_responder()?;
        // Nothing is said that would tell a wrong code from a right one before
        // the caller has shown that it knows it.
        let first = self.0.recv(MAX_HANDSHAKE)?;
        if h.read_message(&first, &mut vec![0; MAX_HANDSHAKE]).is_err() {
            return Ok(None);
        }
        self.0.step_out(&mut h)?;
        self.0.step_in(&mut h)?;
        Chan::new(self.0, h).map(Some)
    }
}

/// What the new device says about itself.
pub struct Intro {
    pub device: Device,
    /// The group it is in, if others are in it too.
    pub group: Option<Id>,
}

pub enum Welcome {
    /// Everything about the group, the new device included.
    In(Roster),
    /// It was in the list already.
    Known,
    No(Refusal),
}

impl Chan {
    /// New device: says who it is and hears the answer.
    pub fn introduce(&mut self, me: &Device, group: Option<Id>) -> Result<Welcome> {
        let mut o = Out::default();
        me.write(&mut o);
        o.u8(group.is_some().into()).raw(&group.unwrap_or_default());
        self.send(&o.0)?;
        let b = self.recv(MAX_HELLO)?;
        let host = self.peer()?;
        read_all(&b, |i| {
            Some(match i.u8()? {
                0 => {
                    let r = Roster::from_statements(i.arr()?, i.list(MAX_LIST, Statement::read)?).ok()?;
                    // The one who lets us in must be in it itself.
                    r.by_call_key(&host).filter(|(id, _)| r.members().contains_key(id) && r.members().contains_key(&me.id()))?;
                    Welcome::In(r)
                }
                1 => Welcome::Known,
                2 => Welcome::No(Refusal::BothInGroups),
                3 => Welcome::No(Refusal::OtherWayRound),
                4 => Welcome::No(Refusal::Locked),
                _ => return None,
            })
        })
    }

    /// Device in the group: hears who the new one is.
    pub fn hear(&mut self) -> Result<Intro> {
        let b = self.recv(4096)?;
        let peer = self.peer()?;
        let i = read_all(&b, |i| {
            let device = Device::read(i)?;
            let (has, group) = (i.flag()?, i.arr()?);
            Some(Intro { device, group: has.then_some(group) })
        })?;
        ensure!(i.device.call == peer, "it gave another device's key");
        Ok(i)
    }

    pub fn welcome(&mut self, w: &Welcome) -> Result<()> {
        let mut o = Out::default();
        match w {
            Welcome::In(r) => {
                o.u8(0).raw(&r.group).list(r.statements(), |o, s| s.write(o));
            }
            Welcome::Known => {
                o.u8(1);
            }
            Welcome::No(Refusal::BothInGroups) => {
                o.u8(2);
            }
            Welcome::No(Refusal::OtherWayRound) => {
                o.u8(3);
            }
            Welcome::No(Refusal::Locked) => {
                o.u8(4);
            }
        }
        self.send(&o.0)
    }

    pub fn say(&mut self, word: &[u8]) -> Result<()> {
        self.send(word)
    }
    pub fn expect(&mut self, word: &[u8]) -> Result<()> {
        ensure!(self.recv(word.len())? == word, "the other device stopped");
        Ok(())
    }
    /// The key of the device at the other end.
    pub fn their_key(&self) -> Result<[u8; 32]> {
        self.peer()
    }
}

/// Which key a device shows while joining.
pub fn joining_key(d: &NewDevice) -> &Key {
    d.call()
}
