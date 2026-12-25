//! Every item in several versions, each encrypted and signed by the device
//! that wrote it. Nothing here can be read without the data key, so a computer
//! can keep the shelf up to date and pass it on while its vault is locked.
//!
//! Two shelves are joined by putting their versions together and keeping the
//! same few of them everywhere (`tidy`), whatever the order they came in.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use ed25519_dalek::{Signer, SigningKey};

use super::roster::{self, Roster, Statement};
use super::{hash, Id, In, Out};

/// Groups of versions kept of an item (see `tidy`), the current one included.
pub const KEEP: usize = 8;
pub const MAX_VERSIONS: usize = 2 * KEEP;
/// Changes from one device within this time count as one.
const BUCKET: u64 = 2 * 60 * 1000;
pub const DAY: u64 = 24 * 60 * 60 * 1000;
/// How long the contents of something deleted are kept.
pub const UNDO: u64 = 30 * DAY;
pub const MAX_ITEMS: usize = 20_000;
/// A session with a long note and a private key fits many times over.
pub const MAX_SEALED: usize = 256 << 10;
/// The year 2200. A clock can't be that wrong; a time stamp could be a trick.
pub const MAX_STAMP: u64 = 7_258_118_400_000;
pub const MAX_ADDRESSES: usize = 8;
/// Copies of earlier days.
const DAYS: usize = 5;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Head {
    pub item: Id,
    /// Milliseconds since 1970, or one more than the version it replaced.
    pub stamp: u64,
    pub writer: Id,
    pub gone: bool,
    pub id: Id,
}

impl Head {
    fn order(&self) -> (u64, Id) {
        (self.stamp, self.id)
    }
    pub(crate) fn write(&self, o: &mut Out) {
        o.raw(&self.item).u64(self.stamp).raw(&self.writer).u8(self.gone.into()).raw(&self.id);
    }
    pub(crate) fn read(i: &mut In) -> Option<Self> {
        Some(Self { item: i.arr()?, stamp: i.u64()?, writer: i.arr()?, gone: i.flag()?, id: i.arr()? })
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Version {
    pub head: Head,
    pub key: Id,
    pub sealed: Vec<u8>,
    sig: [u8; 64],
}

/// What is encrypted together with the contents, so that it can't be changed.
pub(crate) fn label(group: &Id, h: (&Id, u64, &Id, bool), key: &Id) -> Vec<u8> {
    let mut o = Out::default();
    o.raw(b"LabCommander version 1").raw(group).raw(h.0).u64(h.1).raw(h.2).u8(h.3.into()).raw(key);
    o.0
}

impl Version {
    pub(crate) fn new(group: &Id, h: (Id, u64, Id, bool), key: Id, sealed: Vec<u8>, sign: &SigningKey) -> Self {
        let part = [label(group, (&h.0, h.1, &h.2, h.3), &key), sealed].concat();
        let (sig, id) = (sign.sign(&part).to_bytes(), hash("version", &[&part]));
        let sealed = part[label(group, (&h.0, h.1, &h.2, h.3), &key).len()..].to_vec();
        Self { head: Head { item: h.0, stamp: h.1, writer: h.2, gone: h.3, id }, key, sealed, sig }
    }

    pub(crate) fn label(&self, group: &Id) -> Vec<u8> {
        label(group, (&self.head.item, self.head.stamp, &self.head.writer, self.head.gone), &self.key)
    }

    /// Written by a device of the group and not changed since?
    pub(crate) fn genuine(&self, roster: &Roster) -> bool {
        let part = [&self.label(&roster.group)[..], &self.sealed].concat();
        self.head.stamp < MAX_STAMP
            && self.head.id == hash("version", &[&part])
            && roster.known(&self.head.writer).is_some_and(|d| roster::verify(&d.sign, &part, &self.sig))
    }

    pub(crate) fn write(&self, o: &mut Out) {
        self.head.write(o);
        o.raw(&self.key).bytes(&self.sealed).raw(&self.sig);
    }
    pub(crate) fn read(i: &mut In) -> Option<Self> {
        Some(Self { head: Head::read(i)?, key: i.arr()?, sealed: i.bytes(MAX_SEALED)?.to_vec(), sig: i.arr()? })
    }
    pub fn size(&self) -> usize {
        self.sealed.len() + 200
    }
}

/// Which versions stay, the current one first: of the changes one device made
/// in quick succession the first and the last, and of these groups the newest
/// few. Whether a version stays depends only on groups and time stamps, so
/// that it makes no difference in what order, or how often, shelves are joined.
fn tidy<T>(mut v: Vec<T>, head: impl Fn(&T) -> &Head) -> Vec<T> {
    v.sort_by_key(|x| std::cmp::Reverse(head(x).order()));
    let group = |h: &Head| (h.stamp / BUCKET, h.writer, h.gone);
    let mut groups: BTreeMap<_, (Id, Id)> = BTreeMap::new(); // newest, oldest
    for x in &v {
        let h = head(x);
        groups.entry(group(h)).or_insert((h.id, h.id)).1 = h.id;
    }
    while groups.len() > KEEP {
        groups.pop_first();
    }
    v.retain(|x| {
        let h = head(x);
        groups.get(&group(h)).is_some_and(|g| h.id == g.0 || h.id == g.1)
    });
    v
}

/// What is known about reaching another device.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Contact {
    pub at: Vec<SocketAddr>,
    /// By this device's clock. 0 = never.
    pub last: u64,
    /// How far its clock was ahead of this one, in milliseconds.
    pub clock: i64,
}

#[derive(Clone, Default)]
pub struct Shelf {
    pub me: Id,
    pub on: bool,
    pub roster: Roster,
    items: BTreeMap<Id, Vec<Version>>,
    /// Deleted items: when that was seen here (in `lived` time), and whether
    /// the contents are gone by now.
    gone: BTreeMap<Id, (u64, bool)>,
    /// Counts time, but a clock that jumps ahead adds one day at most.
    lived: u64,
    clock: u64,
    pub contacts: BTreeMap<Id, Contact>,
}

impl Shelf {
    pub fn new(me: Id, roster: Roster) -> Self {
        Self { me, on: true, roster, ..Default::default() }
    }

    pub fn versions(&self, item: &Id) -> &[Version] {
        self.items.get(item).map_or(&[], |v| &v[..])
    }
    pub fn items(&self) -> impl Iterator<Item = (&Id, &[Version])> {
        self.items.iter().map(|(i, v)| (i, &v[..]))
    }
    pub fn find(&self, id: &Id) -> Option<&Version> {
        self.items.values().flatten().find(|v| v.head.id == *id)
    }
    pub fn heads(&self) -> Vec<Head> {
        self.items.values().flatten().map(|v| v.head.clone()).collect()
    }

    /// Two devices with the same digest have nothing to tell each other.
    pub fn digest(&self) -> Id {
        let mut o = Out::default();
        for (item, v) in &self.items {
            // Contents of deleted items go at different times.
            let n = if v[0].head.gone { 1 } else { v.len() };
            v[..n].iter().for_each(|v| {
                o.raw(&v.head.id);
            });
            o.raw(item);
        }
        self.roster.statements().for_each(|s| s.write(&mut o));
        hash("shelf", &[&o.0])
    }

    /// Of the versions another device has, those to ask for.
    pub fn wanted(&self, theirs: &[Head]) -> Vec<Id> {
        let mut by_item: BTreeMap<Id, Vec<(&Head, bool)>> = BTreeMap::new();
        for h in theirs.iter().filter(|h| h.stamp < MAX_STAMP) {
            if !self.versions(&h.item).iter().any(|v| v.head.id == h.id) {
                by_item.entry(h.item).or_default().push((h, true));
            }
        }
        let mut want: Vec<(usize, Id)> = Vec::new();
        for (item, mut v) in by_item {
            v.extend(self.versions(&item).iter().map(|v| (&v.head, false)));
            let mut v = tidy(v, |x| x.0);
            if v[0].0.gone && self.gone.get(&item).is_some_and(|g| g.1) {
                v.truncate(1);
            }
            want.extend(v.iter().enumerate().filter(|(_, x)| x.1).map(|(n, x)| (n, x.0.id)));
        }
        want.sort(); // current versions first, should it be too much at once
        want.into_iter().map(|w| w.1).collect()
    }

    /// Adds versions that were checked with `genuine`. True if any was new.
    pub fn add(&mut self, new: Vec<Version>) -> Result<bool> {
        let mut changed = false;
        for v in new {
            ensure!(self.items.contains_key(&v.head.item) || self.items.len() < MAX_ITEMS, "too many items");
            let old = self.items.entry(v.head.item).or_default();
            if old.iter().any(|o| o.head.id == v.head.id) {
                continue;
            }
            let (item, id) = (v.head.item, v.head.id);
            old.push(v);
            *old = tidy(std::mem::take(old), |v| &v.head);
            changed |= old.iter().any(|v| v.head.id == id);
            if old[0].head.gone {
                self.gone.entry(item).or_insert((self.lived, false));
            } else {
                self.gone.remove(&item);
            }
        }
        self.expire();
        Ok(changed)
    }

    /// Everything that must be on the disk; not when a device was last met.
    pub(crate) fn worth(&self) -> Id {
        let mut o = Out::default();
        o.raw(&self.digest()).u8(self.on.into()).u32(self.gone.values().filter(|g| g.1).count());
        for (id, c) in &self.contacts {
            o.raw(id).bytes(format!("{:?}", c.at).as_bytes());
        }
        hash("worth saving", &[&o.0])
    }

    /// Counted time, to see when it is worth saving again.
    pub fn lived(&self) -> u64 {
        self.lived
    }

    /// Lets time pass, by a clock that may be wrong.
    pub fn tick(&mut self, now: u64) {
        if self.clock != 0 {
            self.lived += now.saturating_sub(self.clock).min(DAY);
        }
        self.clock = now;
        self.expire();
    }

    fn expire(&mut self) {
        for (item, g) in &mut self.gone {
            if !g.1 && self.lived - g.0 >= UNDO {
                g.1 = true;
            }
            if g.1 {
                self.items.entry(*item).and_modify(|v| v.truncate(1));
            }
        }
    }

    /// Days left to undo a deletion.
    pub fn days_left(&self, item: &Id) -> u64 {
        self.gone.get(item).filter(|g| !g.1).map_or(0, |g| (UNDO - (self.lived - g.0).min(UNDO)).div_ceil(DAY))
    }

    /// Notes that a device was reached, and where it says it can be.
    pub fn met(&mut self, who: Id, at: &[SocketAddr], now: u64, clock: i64) {
        let c = self.contacts.entry(who).or_default();
        (c.last, c.clock) = (now, clock);
        c.at = at.iter().take(MAX_ADDRESSES).copied().collect();
    }

    // ------------------------------------------------------------ file

    fn to_bytes(&self) -> Vec<u8> {
        let mut o = Out::default();
        o.raw(MAGIC).raw(&self.roster.group).raw(&self.me).u8(self.on.into()).u64(self.lived).u64(self.clock);
        o.list(self.roster.statements(), |o, s| s.write(o));
        o.list(self.contacts.iter(), |o, (id, c)| {
            o.raw(id).u64(c.last).u64(c.clock as u64).list(c.at.iter(), |o, a| {
                o.bytes(a.to_string().as_bytes());
            });
        });
        o.list(self.gone.iter(), |o, (id, g)| {
            o.raw(id).u64(g.0).u8(g.1.into());
        });
        o.list(self.items.values(), |o, v| {
            o.list(v.iter(), |o, v| v.write(o));
        });
        let sum = hash("shelf file", &[&o.0]);
        o.raw(&sum);
        o.0
    }

    fn from_bytes(b: &[u8]) -> Option<Self> {
        let (body, sum) = b.split_at_checked(b.len().checked_sub(16)?)?;
        (hash("shelf file", &[body]) == sum).then_some(())?;
        let mut i = In(body.strip_prefix(MAGIC)?);
        let (group, me, on, lived, clock) = (i.arr()?, i.arr()?, i.flag()?, i.u64()?, i.u64()?);
        let list = i.list(roster::MAX_STATEMENTS, Statement::read)?;
        let mut s = Self { me, on, lived, clock, roster: Roster::from_statements(group, list).ok()?, ..Default::default() };
        let contact = |i: &mut In| Some((i.arr()?, Contact { last: i.u64()?, clock: i.u64()? as i64, at: i.list(MAX_ADDRESSES, |i| i.text(64)?.parse().ok())? }));
        s.contacts = i.list(roster::MAX_STATEMENTS, contact)?.into_iter().collect();
        s.gone = i.list(MAX_ITEMS, |i| Some((i.arr()?, (i.u64()?, i.flag()?))))?.into_iter().collect();
        for v in i.list(MAX_ITEMS, |i| i.list(MAX_VERSIONS, Version::read))? {
            s.items.insert(v.first()?.head.item, v);
        }
        i.end()?;
        s.gone.values().all(|g| g.0 <= lived).then_some(s)
    }
}

const MAGIC: &[u8] = b"LCShelf1";
/// More than this isn't a shelf of ours.
const MAX_FILE: u64 = 1 << 30;

/// The shelf's files in the folder `sync`.
pub struct Files {
    pub dir: PathBuf,
}

impl Files {
    fn now(&self) -> PathBuf {
        self.dir.join("shelf")
    }
    fn before(&self) -> PathBuf {
        self.dir.join("shelf.1")
    }

    /// Writes it whole or not at all, and keeps the one before and one for each
    /// of the last few days.
    pub fn save(&self, s: &Shelf, write: impl Fn(&Path, &[u8]) -> Result<()>) -> Result<()> {
        std::fs::create_dir_all(&self.dir).with_context(|| format!("creating {}", self.dir.display()))?;
        let (now, tmp) = (self.now(), self.dir.join("shelf.tmp"));
        write(&tmp, &s.to_bytes())?;
        let day = self.dir.join(format!("day-{:06}", s.clock / DAY));
        if !day.exists() && now.exists() {
            let _ = std::fs::copy(&now, &day);
            let mut days = self.days();
            while days.len() > DAYS {
                let _ = std::fs::remove_file(days.remove(0).1);
            }
        }
        if now.exists() {
            std::fs::rename(&now, self.before())?;
        }
        std::fs::rename(&tmp, &now).with_context(|| format!("writing {}", now.display()))
    }

    /// The newest copy that is whole and that `right` accepts. Copies that are
    /// damaged or someone else's are put aside, never deleted.
    pub fn load(&self, right: impl Fn(&Shelf) -> bool) -> Option<Shelf> {
        let mut days = self.days();
        days.reverse();
        let places = [self.now(), self.before()].into_iter().chain(days.into_iter().map(|d| d.1));
        for p in places.filter(|p| p.exists()) {
            match Self::read(&p).filter(&right) {
                Some(s) => return Some(s),
                None => {
                    let mut aside = p.clone().into_os_string();
                    aside.push(".unusable");
                    let _ = std::fs::rename(&p, aside);
                }
            }
        }
        None
    }

    fn read(p: &Path) -> Option<Shelf> {
        (std::fs::metadata(p).ok()?.len() <= MAX_FILE).then_some(())?;
        Shelf::from_bytes(&std::fs::read(p).ok()?)
    }

    /// Copies from earlier days, oldest first: (days since 1970, file).
    pub fn days(&self) -> Vec<(u64, PathBuf)> {
        let list = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut v: Vec<_> = list.filter_map(|e| Some((e.file_name().to_str()?.strip_prefix("day-")?.parse().ok()?, e.path()))).collect();
        v.sort();
        v
    }

    pub fn load_day(&self, day: u64) -> Option<Shelf> {
        self.days().into_iter().find(|d| d.0 == day).and_then(|d| Self::read(&d.1))
    }

    /// Makes room for another group without deleting anything.
    pub fn set_aside(&self) {
        for (from, to) in [(self.now(), "shelf.old"), (self.before(), "shelf.1.old")] {
            let _ = std::fs::rename(from, self.dir.join(to));
        }
        for (_, p) in self.days() {
            let _ = std::fs::remove_file(p);
        }
    }
}
