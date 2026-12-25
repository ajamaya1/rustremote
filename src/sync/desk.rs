//! The part that needs an open vault: this device's secret keys, the data keys
//! and the record of what the vault last took from the shelf. All of it is
//! kept inside the vault, and saved in the same write as the sessions. An
//! older vault that is put back therefore knows that it is behind, and doesn't
//! look as if someone had deleted what is missing.

use std::collections::{BTreeMap, BTreeSet};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, bail, ensure, Context, Result};
use ed25519_dalek::SigningKey;
use serde_json::Value;
use zeroize::{Zeroize, Zeroizing};

use super::book::{item, overlay, Book, Card, Kind, Secrets};
use super::roster::{key_id, Device, Roster, Statement, MAX_STATEMENTS};
use super::shelf::{Shelf, Version, MAX_ITEMS, MAX_STAMP};
use super::{hash, random, Id, In, Key, Out};

/// The version of an item that is in the vault.
#[derive(Clone)]
struct Taken {
    kind: Kind,
    id: String,
    version: Id,
    stamp: u64,
    print: Id,
}

pub struct Desk {
    pub me: Id,
    call: Key,
    sign: Key,
    receive: Key,
    keys: BTreeMap<Id, Key>,
    pub roster: Roster,
    taken: BTreeMap<Id, Taken>,
    /// Joined, and not looked at its own items yet.
    fresh: bool,
    pub on: bool,
    /// Which fields this version of the app knows.
    form: Id,
}

/// What `update` did.
#[derive(Default, Debug, PartialEq)]
pub struct Outcome {
    /// Sessions or logins in the vault changed.
    pub contents: bool,
    pub vault: bool,
    pub shelf: bool,
    pub removed: usize,
    /// Items that this version of the app can't read, or not yet.
    pub waiting: usize,
    /// Items that can't be carried over.
    pub odd: usize,
}

/// An earlier version, for the lists on the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Old {
    pub version: Id,
    pub kind: Kind,
    pub id: String,
    pub name: String,
    /// Address or user name.
    pub detail: String,
    pub when: u64,
    pub by: String,
    pub days_left: u64,
}

enum Top<'a> {
    Nothing,
    Wait,
    Is(&'a Version, Card),
}

enum Opened {
    Card(Card),
    Wait,
    Bad,
}

/// The secret keys of a device that is about to join.
pub struct NewDevice {
    pub public: Device,
    call: Key,
    sign: Key,
    receive: Key,
}

impl NewDevice {
    pub fn new(name: &str) -> Self {
        let (call, sign, receive) = (random(), random(), random());
        let half = |k: &Key| x25519_dalek::x25519(**k, x25519_dalek::X25519_BASEPOINT_BYTES);
        let public = Device { name: crate::tailnet::shown(name), call: half(&call), sign: SigningKey::from_bytes(&sign).verifying_key().to_bytes(), receive: half(&receive) };
        Self { public, call, sign, receive }
    }
    pub(crate) fn call(&self) -> &Key {
        &self.call
    }
}

impl Desk {
    /// Starts a group with this device alone.
    pub fn found(name: &str, now: u64) -> Result<Self> {
        let d = NewDevice::new(name);
        let roster = Roster::found(d.public.clone(), &SigningKey::from_bytes(&d.sign));
        let mut desk = Self::with(d, roster, false);
        desk.new_key(now)?;
        Ok(desk)
    }

    /// Joins the group that `roster` describes, after checking that it is in.
    pub fn join(d: NewDevice, roster: Roster) -> Result<Self> {
        let desk = {
            let mut desk = Self::with(d, roster, true);
            desk.collect_keys();
            desk
        };
        ensure!(desk.roster.members().contains_key(&desk.me) && desk.writing_key().is_some(), "The other device didn't let this one in.");
        Ok(desk)
    }

    fn with(d: NewDevice, roster: Roster, fresh: bool) -> Self {
        Self { me: d.public.id(), call: d.call, sign: d.sign, receive: d.receive, keys: BTreeMap::new(), roster, taken: BTreeMap::new(), fresh, on: true, form: Id::default() }
    }

    pub fn group(&self) -> Id {
        self.roster.group
    }
    pub(crate) fn call(&self) -> &Key {
        &self.call
    }
    /// Not removed by another device?
    pub fn belongs(&self) -> bool {
        self.roster.members().contains_key(&self.me)
    }
    fn signer(&self) -> SigningKey {
        SigningKey::from_bytes(&self.sign)
    }

    // ------------------------------------------------------- devices, keys

    fn collect_keys(&mut self) -> bool {
        let new = self.roster.my_keys(&self.me, &self.receive, |id| self.keys.contains_key(id));
        let any = !new.is_empty();
        self.keys.extend(new);
        any
    }

    /// The newest data key that this device has and no removed one ever got.
    fn writing_key(&self) -> Option<Id> {
        let members = self.roster.members();
        let keys = self.roster.keys().into_iter().filter(|(id, (_, to))| self.keys.contains_key(id) && to.iter().all(|d| members.contains_key(d)));
        keys.max_by_key(|(id, (stamp, _))| (*stamp, *id)).map(|(id, _)| id)
    }

    fn new_key(&mut self, now: u64) -> Result<()> {
        let key: Key = random();
        let stamp = self.roster.keys().values().map(|k| k.0 + 1).max().unwrap_or(0).max(now);
        for to in self.roster.members().keys().copied().collect::<Vec<_>>() {
            self.roster.give_key(self.me, &key, stamp, &to, &SigningKey::from_bytes(&self.sign))?;
        }
        self.keys.insert(key_id(&key), key);
        Ok(())
    }

    /// Sees to it that there is a data key no removed device has, and that
    /// every device can read everything.
    fn tend_keys(&mut self, now: u64) -> Result<bool> {
        let mut changed = self.collect_keys();
        if self.writing_key().is_none() {
            self.new_key(now)?;
            changed = true;
        }
        let given = self.roster.keys();
        let sign = self.signer();
        for (id, key) in &self.keys {
            let Some((stamp, to)) = given.get(id) else { continue };
            for d in self.roster.members().keys().copied().collect::<Vec<_>>() {
                if !to.contains(&d) {
                    self.roster.give_key(self.me, key, *stamp, &d, &sign)?;
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    /// Lets a device in. The person has just compared or typed the code.
    pub fn admit(&mut self, d: &Device, now: u64) -> Result<()> {
        ensure!(self.belongs(), "This device was removed by another one.");
        let sign = self.signer();
        self.roster.say(self.me, super::roster::Word::Add(d.clone()), &sign)?;
        ensure!(self.roster.members().contains_key(&d.id()), "That device was removed before. Turn sync off and on there, then try again.");
        self.tend_keys(now).map(|_| ())
    }

    /// Puts a device out, and changes the data key.
    pub fn remove_device(&mut self, who: Id, now: u64) -> Result<()> {
        ensure!(who != self.me, "Remove this device from one of the others.");
        self.roster.remove(self.me, who, &self.signer())?;
        self.tend_keys(now).map(|_| ())
    }

    // ------------------------------------------------------- encryption

    fn write(&self, shelf: &mut Shelf, c: &Card, gone: bool, stamp: u64) -> Result<Taken> {
        let (group, kid) = (self.group(), self.writing_key().context("no data key")?);
        let (it, stamp) = (c.item(&group), stamp.min(MAX_STAMP - 1));
        let nonce = random::<12>();
        let aad = super::shelf::label(&group, (&it, stamp, &self.me, gone), &kid);
        let ct = Aes256Gcm::new_from_slice(&self.keys[&kid][..])
            .map_err(|e| anyhow!("{e}"))?
            .encrypt(Nonce::from_slice(&nonce[..]), Payload { msg: &c.to_bytes(), aad: &aad })
            .map_err(|_| anyhow!("encryption failed"))?;
        let v = Version::new(&group, (it, stamp, self.me, gone), kid, [&nonce[..], &ct].concat(), &self.signer());
        let taken = Taken { kind: c.kind, id: c.id.clone(), version: v.head.id, stamp, print: c.print() };
        shelf.add(vec![v])?;
        Ok(taken)
    }

    fn open(&self, v: &Version) -> Opened {
        let Some(key) = self.keys.get(&v.key) else { return Opened::Wait };
        let Some((nonce, ct)) = v.sealed.split_at_checked(12) else { return Opened::Bad };
        let plain = Aes256Gcm::new_from_slice(&key[..]).ok().and_then(|c| c.decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: &v.label(&self.group()) }).ok());
        let Some(plain) = plain.map(Zeroizing::new) else { return Opened::Bad };
        match Card::from_bytes(&plain) {
            Some(c) if c.item(&self.group()) == v.head.item => Opened::Card(c),
            Some(_) => Opened::Bad,
            None => Opened::Wait, // from a newer version of the app
        }
    }

    /// The current version. One that is broken doesn't count.
    fn top<'a>(&self, shelf: &'a Shelf, item: &Id) -> Top<'a> {
        for v in shelf.versions(item) {
            match self.open(v) {
                Opened::Card(c) => return Top::Is(v, c),
                Opened::Wait => return Top::Wait,
                Opened::Bad => {}
            }
        }
        Top::Nothing
    }

    // ------------------------------------------------------- merging

    /// Brings the vault and the shelf up to date with each other: first the
    /// changes made here go on the shelf, then what others changed goes in the
    /// vault. The caller saves the shelf, and after that the vault.
    pub fn update(&mut self, shelf: &mut Shelf, book: &mut Book, now: u64) -> Result<Outcome> {
        let mut out = Outcome::default();
        shelf.tick(now);
        out.shelf |= shelf.roster.merge(self.roster.statements().cloned().collect())?;
        out.vault |= self.roster.merge(shelf.roster.statements().cloned().collect())?;
        out.shelf |= std::mem::replace(&mut shelf.on, self.on) != self.on;
        if !self.belongs() {
            return Ok(out);
        }
        if self.tend_keys(now)? {
            (out.vault, out.shelf) = (true, true);
            shelf.roster = self.roster.clone();
        }
        self.take_in(shelf, book, now, &mut out)?;
        self.hand_out(shelf, book, &mut out);
        Ok(out)
    }

    /// Vault -> shelf.
    fn take_in(&mut self, shelf: &mut Shelf, book: &Book, now: u64, out: &mut Outcome) -> Result<()> {
        let group = self.group();
        let form = Self::form(book);
        let new_form = std::mem::replace(&mut self.form, form) != form;
        out.vault |= new_form;
        let (cards, odd) = book.cards();
        out.odd = odd.len();
        let mut here: BTreeSet<Id> = odd.iter().map(|(k, id)| item(&group, *k, id)).collect();
        for c in cards {
            let it = c.item(&group);
            if !here.insert(it) {
                continue;
            }
            let print = c.print();
            let old = self.taken.get(&it).cloned();
            let same = |saved: &Card| book.as_read(saved).as_ref() == Some(&c);
            let on_shelf = |id: &Id| match shelf.versions(&it).iter().find(|v| v.head.id == *id).map(|v| self.open(v)) {
                Some(Opened::Card(c)) => Some(c),
                _ => None,
            };
            let stamp = match &old {
                Some(t) if t.print == print || new_form && on_shelf(&t.version).is_some_and(|s| same(&s)) => {
                    let newest = shelf.versions(&it).first().map(|v| (v.head.stamp, v.head.id));
                    if newest >= Some((t.stamp, t.version)) {
                        if t.print != print {
                            out.vault = true;
                            self.taken.insert(it, Taken { print, ..t.clone() });
                        }
                        continue;
                    }
                    // The shelf lost it, or is an old copy: put it back as it was.
                    t.stamp
                }
                // A session without a folder says nothing about its folder.
                None if c.kind == Kind::Folder && c.body["group"] == "" => continue,
                _ => {
                    match self.top(shelf, &it) {
                        // Saved here before, but the vault didn't get to note it.
                        Top::Is(v, saved) if !v.head.gone && same(&saved) => {
                            out.vault = true;
                            self.taken.insert(it, Taken { kind: c.kind, id: c.id, version: v.head.id, stamp: v.head.stamp, print });
                            continue;
                        }
                        _ => {}
                    }
                    match &old {
                        Some(t) => now.max(t.stamp + 1),
                        // How old the copies of a new device are, nobody knows:
                        // they never replace what the others have.
                        None if self.fresh => 1,
                        None => now.max(shelf.versions(&it).first().map_or(0, |v| v.head.stamp + 1)),
                    }
                }
            };
            // Fields that only a newer version of the app knows stay in.
            let mut full = c.clone();
            if let Some(before) = old.as_ref().and_then(|t| on_shelf(&t.version)) {
                full.body = before.body;
                overlay(&mut full.body, &c.body);
            }
            let t = self.write(shelf, &full, false, stamp)?;
            self.taken.insert(it, Taken { print, ..t });
            (out.vault, out.shelf) = (true, true);
        }
        let missing: Vec<(Id, Taken)> = self.taken.iter().filter(|(i, _)| !here.contains(*i)).map(|(i, t)| (*i, t.clone())).collect();
        for (it, t) in missing {
            self.taken.remove(&it);
            out.vault = true;
            // A folder goes with its session, and comes back with it.
            if t.kind != Kind::Folder {
                let c = Card { kind: t.kind, id: t.id, body: Value::Null, secrets: Secrets::new() };
                self.write(shelf, &c, true, now.max(t.stamp + 1))?;
                out.shelf = true;
            }
        }
        out.vault |= std::mem::take(&mut self.fresh);
        Ok(())
    }

    /// Shelf -> vault. Never replaces something with an older version.
    fn hand_out(&mut self, shelf: &Shelf, book: &mut Book, out: &mut Outcome) {
        let mut new: Vec<(Id, &Version, Card)> = Vec::new();
        for (it, versions) in shelf.items() {
            let newer = |v: &Version| match self.taken.get(it) {
                Some(t) => (v.head.stamp, v.head.id) > (t.stamp, t.version),
                None => !v.head.gone,
            };
            if !newer(&versions[0]) {
                continue;
            }
            match self.top(shelf, it) {
                Top::Is(v, c) if newer(v) => new.push((*it, v, c)),
                Top::Wait => out.waiting += 1,
                _ => {}
            }
        }
        // Sessions before their folders.
        new.sort_by_key(|(_, _, c)| c.kind);
        for (it, v, c) in new {
            if v.head.gone {
                book.remove(c.kind, &c.id);
                self.taken.remove(&it);
                self.taken.remove(&item(&self.group(), Kind::Folder, &c.id));
                out.removed += 1;
            } else if let Some(read) = book.as_read(&c) {
                if !book.put(&c) {
                    continue; // the folder of a session that isn't here
                }
                self.taken.insert(it, Taken { kind: c.kind, id: c.id, version: v.head.id, stamp: v.head.stamp, print: read.print() });
            } else {
                out.waiting += 1;
                continue;
            }
            (out.vault, out.contents) = (true, true);
        }
    }

    fn form(book: &Book) -> Id {
        let id = || Value::Object([("id".to_string(), Value::from("0000000000000000"))].into_iter().collect());
        let all = [(book.forms.session)(id()), (book.forms.login)(id())].map(|v| Card { kind: Kind::Login, id: String::new(), body: v.unwrap_or(Value::Null), secrets: Secrets::new() }.print());
        hash("form", &[&all[0], &all[1]])
    }

    // ------------------------------------------------------- ways back

    fn describe(&self, shelf: &Shelf, v: &Version, c: Card) -> Old {
        let by = shelf.roster.known(&v.head.writer).map_or(String::new(), |d| d.name.clone());
        let detail = c.body[if c.kind == Kind::Login { "username" } else { "host" }].as_str().unwrap_or("").to_string();
        // 1 = from before the device joined.
        Old { version: v.head.id, kind: c.kind, name: c.name().to_string(), detail, when: v.head.stamp, by, days_left: shelf.days_left(&v.head.item), id: c.id }
    }

    /// What was deleted and can still be brought back, the latest first.
    pub fn deleted(&self, shelf: &Shelf) -> Vec<Old> {
        let mut v: Vec<Old> = Vec::new();
        for (it, versions) in shelf.items().filter(|(_, v)| v[0].head.gone) {
            let last = versions.iter().filter(|v| !v.head.gone).find_map(|v| match self.open(v) {
                Opened::Card(c) => Some(self.describe(shelf, v, c)),
                _ => None,
            });
            if let Some(o) = last.filter(|_| shelf.days_left(it) > 0) {
                v.push(Old { when: versions[0].head.stamp, by: shelf.roster.known(&versions[0].head.writer).map_or(String::new(), |d| d.name.clone()), ..o });
            }
        }
        v.sort_by_key(|o| std::cmp::Reverse(o.when));
        v
    }

    /// Earlier versions of a session or login that is still there.
    pub fn earlier(&self, shelf: &Shelf, kind: Kind, id: &str) -> Vec<Old> {
        let versions = shelf.versions(&item(&self.group(), kind, id));
        let old = versions.iter().skip(1).filter(|v| !v.head.gone).filter_map(|v| match self.open(v) {
            Opened::Card(c) => Some(self.describe(shelf, v, c)),
            _ => None,
        });
        old.collect()
    }

    /// Makes an earlier version the current one again. `update` then puts it in
    /// the vault. What it replaces becomes an earlier version itself.
    pub fn bring_back(&self, shelf: &mut Shelf, version: &Id, now: u64) -> Result<()> {
        let v = shelf.find(version).context("That version isn't kept any more.")?;
        let Opened::Card(c) = self.open(v) else { bail!("That version can't be read.") };
        let after = shelf.versions(&v.head.item)[0].head.stamp + 1;
        self.write(shelf, &c, false, now.max(after)).map(|_| ())
    }

    /// Everything as it was in `then`. What was added since stays. Gives back
    /// how many items changed.
    pub fn bring_back_all(&self, shelf: &mut Shelf, then: &Shelf, now: u64) -> Result<usize> {
        ensure!(then.roster.group == self.group(), "That copy belongs to other devices.");
        let mut n = 0;
        for (it, _) in then.items() {
            let Top::Is(v, was) = self.top(then, it) else { continue };
            if v.head.gone || matches!(self.top(shelf, it), Top::Is(v, is) if !v.head.gone && is == was) {
                continue;
            }
            let after = shelf.versions(it).first().map_or(0, |v| v.head.stamp + 1);
            self.write(shelf, &was, false, now.max(after))?;
            n += 1;
        }
        Ok(n)
    }

    // ------------------------------------------------------- in the vault

    /// For the vault, among its passwords.
    pub fn to_text(&self) -> Zeroizing<String> {
        // Sized first: a buffer that grows leaves copies behind.
        let size = 4096 + self.keys.len() * 64 + self.taken.len() * 140 + self.roster.statements().len() * 1024;
        let mut o = Out(Vec::with_capacity(size));
        o.u8(1).u8(self.on.into()).u8(self.fresh.into()).raw(&self.form).raw(&self.roster.group).raw(&self.me);
        o.raw(&self.call[..]).raw(&self.sign[..]).raw(&self.receive[..]);
        o.list(self.keys.values(), |o, k| {
            o.raw(&k[..]);
        });
        o.list(self.roster.statements(), |o, s| s.write(o));
        o.list(self.taken.iter(), |o, (it, t)| {
            o.raw(it).u8(t.kind as u8).bytes(t.id.as_bytes()).raw(&t.version).u64(t.stamp).raw(&t.print);
        });
        let mut s = Zeroizing::new(String::with_capacity(o.0.len() * 2));
        for b in &o.0 {
            for d in [b >> 4, b & 15] {
                s.push(char::from_digit(d.into(), 16).unwrap());
            }
        }
        o.0.zeroize();
        s
    }

    pub fn from_text(s: &str) -> Option<Self> {
        let d = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
        let mut b = Zeroizing::new(Vec::with_capacity(s.len() / 2));
        for c in s.as_bytes().chunks(2) {
            b.push(d(c[0])? << 4 | d(*c.get(1)?)?);
        }
        let mut i = In(&b);
        (i.u8()? == 1).then_some(())?;
        let (on, fresh, form, group, me) = (i.flag()?, i.flag()?, i.arr()?, i.arr()?, i.arr()?);
        let mut secret = || i.arr().map(Key::new);
        let (call, sign, receive) = (secret()?, secret()?, secret()?);
        let keys = i.list(MAX_STATEMENTS, |i| i.arr().map(Key::new))?;
        let roster = Roster::from_vault(group, i.list(MAX_STATEMENTS, Statement::read)?).ok()?;
        let taken = i.list(MAX_ITEMS * 2, |i| {
            let it = i.arr()?;
            let kind = [Kind::Session, Kind::Login, Kind::Folder].into_iter().nth(i.u8()?.into())?;
            Some((it, Taken { kind, id: i.text(64)?, version: i.arr()?, stamp: i.u64()?, print: i.arr()? }))
        })?;
        i.end()?;
        Some(Self { me, call, sign, receive, keys: keys.into_iter().map(|k| (key_id(&k), k)).collect(), roster, taken: taken.into_iter().collect(), fresh, on, form })
    }
}
