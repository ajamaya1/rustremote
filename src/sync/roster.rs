//! Which devices belong together: a set of statements, each signed by a device
//! that belonged already. Sets from two devices are simply put together; the
//! same set gives the same answer everywhere.
//!
//! - The founder's statement names the group: its hash is the group's id.
//! - A removal is for good, and lists the devices that stay. Devices that the
//!   removed one added behind the remover's back are out as well.
//! - Anyone who ever belonged can remove others, even after being removed
//!   itself. Two devices that remove each other are both out: that can only
//!   lock out too many, never let in one too many.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Context, Result};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use super::{hash, Id, In, Key, Out};

pub const MAX_STATEMENTS: usize = 4096;
const MAX_NAME: usize = 240;
const MAX_DEVICES: usize = 256;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Device {
    pub name: String,
    /// Public half of the key it connects with. The secret half is usable
    /// while the vault is locked; those of the other two are in the vault.
    pub call: [u8; 32],
    /// ... signs its changes with.
    pub sign: [u8; 32],
    /// ... receives data keys with.
    pub receive: [u8; 32],
}

impl Device {
    pub fn id(&self) -> Id {
        hash("device", &[&self.call, &self.sign, &self.receive])
    }
    pub(crate) fn write(&self, o: &mut Out) {
        o.bytes(self.name.as_bytes()).raw(&self.call).raw(&self.sign).raw(&self.receive);
    }
    pub(crate) fn read(i: &mut In) -> Option<Self> {
        Some(Self { name: crate::tailnet::shown(&i.text(MAX_NAME)?), call: i.arr()?, sign: i.arr()?, receive: i.arr()? })
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Word {
    Found(Device),
    Add(Device),
    Remove { who: Id, keep: Vec<Id> },
    /// A data key, encrypted for one device.
    Key { key: Id, stamp: u64, to: Id, sealed: Vec<u8> },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Statement {
    group: Id,
    by: Id,
    pub word: Word,
    sig: [u8; 64],
}

impl Statement {
    fn signed_part(group: &Id, by: &Id, word: &Word) -> Vec<u8> {
        let mut o = Out::default();
        o.raw(b"LabCommander statement 1").raw(group).raw(by);
        match word {
            Word::Found(d) => d.write(o.u8(0)),
            Word::Add(d) => d.write(o.u8(1)),
            Word::Remove { who, keep } => {
                o.u8(2).raw(who).list(keep.iter(), |o, k| {
                    o.raw(k);
                });
            }
            Word::Key { key, stamp, to, sealed } => {
                o.u8(3).raw(key).u64(*stamp).raw(to).bytes(sealed);
            }
        }
        o.0
    }

    pub fn new(group: Id, by: Id, word: Word, key: &SigningKey) -> Self {
        let sig = key.sign(&Self::signed_part(&group, &by, &word)).to_bytes();
        Self { group, by, word, sig }
    }

    pub(crate) fn write(&self, o: &mut Out) {
        o.bytes(&Self::signed_part(&self.group, &self.by, &self.word)).raw(&self.sig);
    }

    pub(crate) fn read(i: &mut In) -> Option<Self> {
        let part = i.bytes(1 << 14)?;
        let sig = i.arr()?;
        let mut p = In(part);
        (p.raw(24)? == b"LabCommander statement 1").then_some(())?;
        let (group, by) = (p.arr()?, p.arr()?);
        let word = match p.u8()? {
            0 => Word::Found(Device::read(&mut p)?),
            1 => Word::Add(Device::read(&mut p)?),
            2 => Word::Remove { who: p.arr()?, keep: p.list(MAX_DEVICES, |p| p.arr())? },
            3 => Word::Key { key: p.arr()?, stamp: p.u64()?, to: p.arr()?, sealed: p.bytes(1024)?.to_vec() },
            _ => return None,
        };
        p.end()?;
        let s = Self { group, by, word, sig };
        // One spelling only, or the signature would be over something else.
        (Self::signed_part(&s.group, &s.by, &s.word) == part).then_some(s)
    }

    fn id(&self) -> Id {
        hash("statement", &[&Self::signed_part(&self.group, &self.by, &self.word)])
    }

    fn signed_by(&self, d: &Device) -> bool {
        verify(&d.sign, &Self::signed_part(&self.group, &self.by, &self.word), &self.sig)
    }
}

pub(crate) fn verify(public: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    VerifyingKey::from_bytes(public).is_ok_and(|k| k.verify_strict(msg, &Signature::from_bytes(sig)).is_ok())
}

/// The group's id is what its first statement says.
fn group_of(founder: &Device) -> Id {
    hash("group", &[&founder.id()])
}

#[derive(Clone, Default, PartialEq)]
pub struct Roster {
    pub group: Id,
    all: BTreeMap<Id, Statement>,
    // Worked out from `all`:
    members: BTreeMap<Id, Device>,
    known: BTreeMap<Id, Device>,
    removed: BTreeMap<Id, Id>,
}

impl Roster {
    pub fn found(me: Device, sign: &SigningKey) -> Self {
        let mut r = Self { group: group_of(&me), ..Default::default() };
        let s = Statement::new(r.group, me.id(), Word::Found(me), sign);
        r.all.insert(s.id(), s);
        r.work_out();
        r
    }

    /// Reads a roster, checking every signature.
    pub fn from_statements(group: Id, list: Vec<Statement>) -> Result<Self> {
        let mut r = Self { group, ..Default::default() };
        r.merge(list)?;
        ensure!(!r.known.is_empty(), "the list of devices is damaged");
        Ok(r)
    }

    /// For a list from inside the vault, which was checked when it went in.
    pub(crate) fn from_vault(group: Id, list: Vec<Statement>) -> Result<Self> {
        ensure!(list.iter().all(|s| s.group == group), "the list of devices is damaged");
        let mut r = Self { group, all: list.into_iter().map(|s| (s.id(), s)).collect(), ..Default::default() };
        r.work_out();
        ensure!(!r.known.is_empty(), "the list of devices is damaged");
        Ok(r)
    }

    /// Adds what is new. Statements that nobody known signed are left out.
    /// True if something changed.
    pub fn merge(&mut self, list: Vec<Statement>) -> Result<bool> {
        let mut new: Vec<Statement> = Vec::new();
        for s in list {
            ensure!(s.group == self.group, "that device belongs to another group");
            if !self.all.contains_key(&s.id()) {
                new.push(s);
            }
        }
        let before = self.all.len();
        // The signer of one may be introduced by another further on.
        loop {
            let known = self.ever();
            let (good, rest): (Vec<_>, Vec<_>) = new.into_iter().partition(|s| match &s.word {
                Word::Found(d) => group_of(d) == self.group && d.id() == s.by && s.signed_by(d),
                _ => known.get(&s.by).is_some_and(|d| s.signed_by(d)),
            });
            if good.is_empty() {
                break;
            }
            self.all.extend(good.into_iter().map(|s| (s.id(), s)));
            new = rest;
        }
        ensure!(self.all.len() <= MAX_STATEMENTS, "too many devices");
        self.work_out();
        Ok(self.all.len() != before)
    }

    pub fn say(&mut self, by: Id, word: Word, key: &SigningKey) -> Result<()> {
        self.merge(vec![Statement::new(self.group, by, word, key)]).map(|_| ())
    }

    /// Everyone introduced by someone known, removed or not.
    fn ever(&self) -> BTreeMap<Id, Device> {
        self.reach(|_, _| true)
    }

    fn reach(&self, allowed: impl Fn(&Id, &Id) -> bool) -> BTreeMap<Id, Device> {
        let mut known = BTreeMap::new();
        loop {
            let n = known.len();
            for s in self.all.values() {
                match &s.word {
                    Word::Found(d) => {
                        known.insert(d.id(), d.clone());
                    }
                    Word::Add(d) if known.contains_key(&s.by) && allowed(&s.by, &d.id()) => {
                        known.insert(d.id(), d.clone());
                    }
                    _ => {}
                }
            }
            if known.len() == n {
                return known;
            }
        }
    }

    fn work_out(&mut self) {
        let mut out: BTreeMap<Id, (Id, Vec<&Vec<Id>>)> = BTreeMap::new();
        for s in self.all.values() {
            if let Word::Remove { who, keep } = &s.word {
                out.entry(*who).or_insert((s.by, Vec::new())).1.push(keep);
            }
        }
        let known = self.reach(|by, new| out.get(by).is_none_or(|(_, keeps)| keeps.iter().all(|k| k.contains(new))));
        let removed: BTreeMap<Id, Id> = out.iter().map(|(who, (by, _))| (*who, *by)).collect();
        self.members = known.iter().filter(|(id, _)| !removed.contains_key(*id)).map(|(id, d)| (*id, d.clone())).collect();
        (self.known, self.removed) = (known, removed);
    }

    pub fn members(&self) -> &BTreeMap<Id, Device> {
        &self.members
    }
    /// Members, and those removed since: their earlier changes still count.
    pub fn known(&self, id: &Id) -> Option<&Device> {
        self.known.get(id)
    }
    /// Who removed it.
    pub fn removed_by(&self, id: &Id) -> Option<&Id> {
        self.removed.get(id)
    }
    pub fn by_call_key(&self, call: &[u8]) -> Option<(Id, &Device)> {
        self.known.iter().find(|(_, d)| d.call[..] == *call).map(|(id, d)| (*id, d))
    }
    pub fn statements(&self) -> impl ExactSizeIterator<Item = &Statement> {
        self.all.values()
    }
    /// Only what tells a device that it was removed.
    pub fn removal_of(&self, id: &Id) -> Vec<&Statement> {
        self.all.values().filter(|s| matches!(&s.word, Word::Remove { who, .. } if who == id)).collect()
    }

    pub fn remove(&mut self, by: Id, who: Id, key: &SigningKey) -> Result<()> {
        ensure!(self.members.contains_key(&who), "That device isn't in the list any more.");
        let keep = self.members.keys().filter(|k| **k != who).copied().collect();
        self.say(by, Word::Remove { who, keep }, key)
    }

    // ------------------------------------------------------- data keys

    /// Encrypts a data key for `to`. Only its open vault can read it.
    pub fn give_key(&mut self, by: Id, key: &Key, stamp: u64, to: &Id, sign: &SigningKey) -> Result<()> {
        let d = self.members.get(to).context("no such device")?;
        let kid = key_id(key);
        let sealed = seal_key(&d.receive, &Self::note(&self.group, &kid, to), key)?;
        self.say(by, Word::Key { key: kid, stamp, to: *to, sealed }, sign)
    }

    fn note(group: &Id, key: &Id, to: &Id) -> Vec<u8> {
        [b"LabCommander data key 1".as_slice(), group, key, to].concat()
    }

    /// The data keys meant for `me`: (id, when it was made, key).
    pub fn my_keys(&self, me: &Id, receive: &Key, have: impl Fn(&Id) -> bool) -> Vec<(Id, Key)> {
        let mine = self.all.values().filter_map(|s| match &s.word {
            Word::Key { key, to, sealed, .. } if to == me && self.known.contains_key(&s.by) && !have(key) => {
                let k = open_key(receive, &Self::note(&self.group, key, to), sealed)?;
                (key_id(&k) == *key).then_some((*key, k))
            }
            _ => None,
        });
        mine.collect()
    }

    /// For each data key: when it was made, and who got it.
    pub fn keys(&self) -> BTreeMap<Id, (u64, BTreeSet<Id>)> {
        let mut m: BTreeMap<Id, (u64, BTreeSet<Id>)> = BTreeMap::new();
        for s in self.all.values().filter(|s| self.known.contains_key(&s.by)) {
            if let Word::Key { key, stamp, to, .. } = &s.word {
                let e = m.entry(*key).or_default();
                e.0 = e.0.max(*stamp);
                e.1.insert(*to);
            }
        }
        m
    }

    /// The data key for new changes: the newest that no removed device got.
    pub fn current_key(&self) -> Option<Id> {
        let keys = self.keys().into_iter().filter(|(_, (_, to))| !to.iter().any(|d| !self.members.contains_key(d)));
        keys.max_by_key(|(id, (stamp, _))| (*stamp, *id)).map(|(id, _)| id)
    }
}

pub(crate) fn key_id(key: &Key) -> Id {
    hash("data key", &[&key[..]])
}

/// Noise's one-way pattern: encrypts for the holder of one key.
const SEAL: &str = "Noise_N_25519_ChaChaPoly_BLAKE2s";

fn seal_key(to: &[u8; 32], note: &[u8], key: &Key) -> Result<Vec<u8>> {
    let mut h = snow::Builder::new(SEAL.parse()?).prologue(note)?.remote_public_key(to)?.build_initiator()?;
    let mut out = vec![0; 128];
    let n = h.write_message(&key[..], &mut out)?;
    out.truncate(n);
    Ok(out)
}

fn open_key(secret: &Key, note: &[u8], sealed: &[u8]) -> Option<Key> {
    let mut h = snow::Builder::new(SEAL.parse().ok()?).prologue(note).ok()?.local_private_key(&secret[..]).ok()?.build_responder().ok()?;
    let mut out = zeroize::Zeroizing::new([0u8; 1024]);
    let n = h.read_message(sealed, &mut out[..]).ok()?;
    Some(Key::new(out[..n].try_into().ok()?))
}
