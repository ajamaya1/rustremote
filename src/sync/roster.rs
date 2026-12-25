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

use super::shelf::MAX_STAMP;
use super::{hash, Id, In, Key, Out};

/// Removals are counted on their own, so that there is always room for one.
pub const MAX_STATEMENTS: usize = if cfg!(test) { 320 } else { 4096 }; // checking signatures is slow in tests
const MAX_REMOVALS: usize = 1024;
/// The longest list there can be.
pub const MAX_LIST: usize = MAX_STATEMENTS + MAX_REMOVALS;
/// ... and from one device: additions, removals, keys.
const MAX_FROM_ONE: [usize; 3] = [128, 128, MAX_STATEMENTS / 4];
/// Older keys are passed on to new devices up to here. The rest is for new keys.
const OLD_KEYS: usize = MAX_STATEMENTS / 16 * 3;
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
    /// A data key, encrypted for one device. `stamp` is when it was made if the
    /// signer made it, and 0 if it only passes it on.
    Key { key: Id, stamp: u64, to: Id, sealed: Vec<u8> },
}

impl Word {
    fn sort(&self) -> usize {
        match self {
            Word::Found(_) | Word::Add(_) => 0,
            Word::Remove { .. } => 1,
            Word::Key { .. } => 2,
        }
    }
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
        o.raw(b"rustremote statement 1").raw(group).raw(by);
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
        (p.raw(22)? == b"rustremote statement 1").then_some(())?;
        let (group, by) = (p.arr()?, p.arr()?);
        let word = match p.u8()? {
            0 => Word::Found(Device::read(&mut p)?),
            1 => Word::Add(Device::read(&mut p)?),
            2 => Word::Remove { who: p.arr()?, keep: p.list(MAX_DEVICES, |p| p.arr())? },
            3 => Word::Key { key: p.arr()?, stamp: p.u64()?, to: p.arr()?, sealed: p.bytes(128)?.to_vec() },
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

    pub fn is_removal(&self) -> bool {
        self.word.sort() == 1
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

    /// Adds what is new. Statements that nobody known signed are left out, and
    /// what is too much (see `trim`). True if something changed.
    pub fn merge(&mut self, list: Vec<Statement>) -> Result<bool> {
        let mut new: Vec<Statement> = Vec::new();
        for s in list {
            ensure!(s.group == self.group, "that device belongs to another group");
            if !self.all.contains_key(&s.id()) {
                new.push(s);
            }
        }
        let before: Vec<Id> = self.all.keys().copied().collect();
        // The signer of one may be introduced by another further on.
        loop {
            let known = self.ever();
            let (good, rest): (Vec<_>, Vec<_>) = new.into_iter().partition(|s| match &s.word {
                Word::Key { stamp, .. } if *stamp >= MAX_STAMP => false,
                Word::Found(d) => group_of(d) == self.group && d.id() == s.by && s.signed_by(d),
                _ => known.get(&s.by).is_some_and(|d| s.signed_by(d)),
            });
            if good.is_empty() {
                break;
            }
            self.all.extend(good.into_iter().map(|s| (s.id(), s)));
            new = rest;
        }
        self.trim();
        Ok(!self.all.keys().eq(before.iter()))
    }

    pub fn say(&mut self, by: Id, word: Word, key: &SigningKey) -> Result<()> {
        let room = self.count(&by, word.sort()) < MAX_FROM_ONE[word.sort()];
        let s = Statement::new(self.group, by, word, key);
        let (id, key) = (s.id(), s.word.sort() == 2);
        ensure!(room || self.all.contains_key(&id), "There have been too many changes to your devices. Start over on all of them.");
        self.merge(vec![s])?;
        ensure!(key || self.all.contains_key(&id), "There are too many devices. Start over on all of them.");
        Ok(())
    }

    fn count(&self, by: &Id, sort: usize) -> usize {
        self.all.values().filter(|s| s.by == *by && s.word.sort() == sort).count()
    }

    /// Works out who belongs, and keeps one device from filling the list: each
    /// gets so much room and no more. Which of its statements stay depends on
    /// nothing but the statements, so that all devices end up with the same.
    fn trim(&mut self) {
        let mut n: BTreeMap<(Id, usize), usize> = BTreeMap::new();
        self.all.retain(|_, s| {
            let n = n.entry((s.by, s.word.sort())).or_default();
            *n += 1;
            *n <= MAX_FROM_ONE[s.word.sort()]
        });
        self.work_out();
        // Someone may have added many devices, only to have more room.
        let removals = self.all.values().filter(|s| s.is_removal()).count();
        if removals <= MAX_REMOVALS && self.all.len() - removals <= MAX_STATEMENTS {
            return;
        }
        let rank = |s: &Statement| match &s.word {
            Word::Found(_) => 0,
            Word::Add(d) if self.known.contains_key(&d.id()) => 0,
            _ if self.members.contains_key(&s.by) => 1,
            _ => 2,
        };
        let mut all: Vec<(u8, Id, bool)> = self.all.iter().map(|(id, s)| (rank(s), *id, s.is_removal())).collect();
        all.sort();
        let mut room = [MAX_STATEMENTS, MAX_REMOVALS];
        let mut keep = BTreeSet::new();
        for (_, id, removal) in all {
            let left = &mut room[usize::from(removal)];
            if *left > 0 {
                *left -= 1;
                keep.insert(id);
            }
        }
        self.all.retain(|id, _| keep.contains(id));
        // Nothing stays from those that nobody introduces any more.
        let ever = self.ever();
        self.all.retain(|_, s| ever.contains_key(&s.by));
        self.work_out();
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
        [b"rustremote data key 1".as_slice(), group, key, to].concat()
    }

    /// The data keys meant for `me`. Also those from devices that were removed
    /// since: their earlier changes can't be read without them. `current_key`
    /// sees to it that such a key is never used for new changes.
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

    /// The data keys in the list.
    fn keys(&self) -> BTreeMap<Id, Given> {
        let mut m: BTreeMap<Id, Given> = BTreeMap::new();
        for s in self.all.values() {
            if let Word::Key { key, stamp, to, .. } = &s.word {
                let g = m.entry(*key).or_default();
                let member = self.members.contains_key(&s.by);
                g.spoiled |= !member || !self.members.contains_key(to);
                if member {
                    g.stamp = g.stamp.max(*stamp);
                    g.to.insert(*to);
                }
            }
        }
        m
    }

    /// The data key for new changes: the newest one that no removed device
    /// made, passed on or got.
    pub fn current_key(&self, have: impl Fn(&Id) -> bool) -> Option<Id> {
        let keys = self.keys().into_iter().filter(|(id, g)| !g.spoiled && g.stamp > 0 && have(id));
        keys.max_by_key(|(id, g)| (g.stamp, *id)).map(|(id, _)| id)
    }

    /// Later than every key that a member made.
    pub fn next_key_stamp(&self, now: u64) -> u64 {
        let last = self.keys().values().map(|g| g.stamp).max().unwrap_or(0);
        last.saturating_add(1).max(now).min(MAX_STAMP - 1)
    }

    /// Passes on keys that not every member got from a member. True if there
    /// were any.
    pub fn pass_on<'a>(&mut self, by: Id, keys: impl Iterator<Item = (&'a Id, &'a Key)>, sign: &SigningKey) -> Result<bool> {
        let given = self.keys();
        let everyone: Vec<Id> = self.members.keys().copied().collect();
        let mut room = OLD_KEYS.saturating_sub(self.count(&by, 2));
        let before = room;
        for (id, key) in keys {
            let has = |d: &Id| given.get(id).is_some_and(|g| g.to.contains(d));
            for d in everyone.iter().filter(|d| !has(d)) {
                if room > 0 {
                    room -= 1;
                    self.give_key(by, key, 0, d, sign)?;
                }
            }
        }
        Ok(room != before)
    }
}

/// What the list says about a data key.
#[derive(Default)]
struct Given {
    /// When it was made. 0 if no member says so.
    stamp: u64,
    /// Who got it from a member.
    to: BTreeSet<Id>,
    /// A device that isn't a member gave or got it.
    spoiled: bool,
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
