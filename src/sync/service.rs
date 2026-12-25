//! Runs sync in the background, and is what the screens talk to.
//!
//! The threads here only ever see encrypted items, so they work while the
//! vault is locked. Moving changes between the shelf and the vault is
//! `update`, which the app calls while the vault is open, on the thread that
//! owns the list on the screen: anywhere else, a list the screen still holds
//! could be saved over what just came in.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use rand::Rng;
use zeroize::Zeroizing;

use super::book::{Book, Kind};
use super::desk::{Desk, NewDevice, Old, Outcome};
use super::network::{self, Network};
use super::words::HERE_FIRST;
use super::shelf::{Files, Shelf, DAY};
use super::wire::{self, Caller, Chan, Refusal, Side, Welcome, DIGITS};
use super::{Id, In, Key, Out};
use crate::tailnet::Facts;

/// What to save after looking at the open vault.
#[derive(PartialEq, Clone, Copy)]
pub enum Save {
    Nothing,
    /// The sync secrets only.
    Desk,
    /// Those, and the sessions, logins and passwords, in one write.
    All,
}

/// The app around this: its vault, its folder, its computer.
pub trait Host: Send + Sync + 'static {
    /// Runs `f` on the open vault and saves what it says. If that fails, the
    /// vault is as before. `None` if the vault is locked.
    fn vault(&self, f: Look) -> Option<Result<()>>;
    /// Writes a file that only this user can read.
    fn write(&self, path: &Path, data: &[u8]) -> Result<()>;
    /// Encrypts something so that only this user on this computer can read it,
    /// also while the vault is locked. `None` where there is no such thing.
    fn protect(&self, data: &[u8]) -> Option<Vec<u8>>;
    fn unprotect(&self, data: &[u8]) -> Option<Zeroizing<Vec<u8>>>;
    /// What `protect` made is about to be deleted.
    fn forget(&self, _data: &[u8]) {}
    /// What Tailscale says here. May take a few seconds.
    fn around(&self) -> Around {
        Around::default()
    }
    /// True where apps can't ask Tailscale (iPad): then the other devices tell
    /// which computers they see, for `Service::network`.
    fn wants_network(&self) -> bool {
        false
    }
    /// May this address be called, or call? Tailscale's only.
    fn allowed(&self, ip: IpAddr) -> bool {
        tailscale(ip)
    }
    fn port(&self) -> u16 {
        super::PORT
    }
    /// Milliseconds since 1970.
    fn now(&self) -> u64 {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
    }
    /// Something changed: draw again, and see `needs_update`.
    fn changed(&self);
    /// For the security log.
    fn log(&self, event: &str, detail: &str);
}

#[derive(Default)]
pub struct Around {
    /// This computer's own addresses. None: other devices can't call it.
    pub addresses: Vec<IpAddr>,
    /// The computers on the network, this one included. `None`: can't tell.
    pub computers: Option<Vec<Facts>>,
}

pub type Look<'a> = &'a mut dyn FnMut(&mut Book, &mut Option<Desk>) -> Result<Save>;

/// 100.64.0.0/10 and fd7a:115c:a1e0::/48.
pub fn tailscale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64,
        IpAddr::V6(a) => a.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

const EVERY: Duration = Duration::from_secs(2 * 60);
const ADDRESSES_EVERY: Duration = Duration::from_secs(30);
const CONNECT: Duration = Duration::from_secs(4);
const INVITE: Duration = Duration::from_secs(5 * 60);
const TRIES: u32 = 3;
/// Conversations at the same time, and new ones per minute from one address.
const MAX_TALKS: usize = 8;
/// So that one computer can't keep the others out.
const MAX_FROM_ONE: usize = 3;
const MAX_PER_MINUTE: u32 = 60;
/// Deleting this many at once on another device is worth a word.
const MANY: usize = 5;
const CLOCK_OFF: u64 = 10 * 60 * 1000;
const QUIET: u64 = 14 * DAY;

struct Invite {
    code: Zeroizing<String>,
    until: Instant,
    tries: u32,
}

/// Something the person should know. Shown small in the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Attention {
    RemovedBy(String),
    /// Minutes apart.
    Clock(String, u64),
    /// Days without reaching any other device.
    Quiet(u64),
    /// Items from a newer version of the app.
    Newer(usize),
    Deleted(usize),
    /// Three wrong codes were tried.
    WrongCodes,
    Problem(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub id: Id,
    pub name: String,
    pub this: bool,
    /// Milliseconds since 1970. 0 = not yet.
    pub last: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub on: bool,
    pub devices: Vec<Info>,
    /// Other devices can call this one.
    pub reachable: bool,
    /// Where: to type on a device that doesn't find this one by itself.
    pub address: Option<IpAddr>,
    /// The code to show, and for how many more seconds.
    pub code: Option<(String, u64)>,
    /// The device that was just added.
    pub added: Option<String>,
    pub attention: Option<Attention>,
    pub busy: bool,
    /// Items that can't be carried over.
    pub odd: usize,
}

#[derive(Default)]
struct State {
    listening: Vec<SocketAddr>,
    /// What this one sees on Tailscale, and since when.
    sees: Option<(Vec<Facts>, Instant)>,
    /// What another device told.
    told: Option<Network>,
    added: Option<String>,
    note: Option<Attention>,
    waiting: usize,
    odd: usize,
    busy: usize,
    callers: HashMap<IpAddr, (Instant, u32)>,
    talking: HashMap<IpAddr, usize>,
}

struct Inner {
    host: Arc<dyn Host>,
    files: Files,
    shelf: Mutex<Option<Shelf>>,
    call: Mutex<Option<Key>>,
    invite: Mutex<Option<Invite>>,
    state: Mutex<State>,
    /// Set to call the others now.
    kick: (Mutex<bool>, Condvar),
    /// The shelf has something for the vault.
    dirty: AtomicBool,
    running: AtomicBool,
    stop: AtomicBool,
    /// `lived` and `worth` of the shelf as it was last written.
    saved: Mutex<(u64, Id)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Stops when dropped.
pub struct Service(Arc<Inner>);

impl Drop for Service {
    fn drop(&mut self) {
        self.0.stop.store(true, SeqCst);
        self.0.wake();
    }
}

/// The file with the key that this device calls with.
fn key_file(dir: &Path) -> PathBuf {
    dir.join("device.key")
}

impl Service {
    /// `dir` is the data folder. Starts nothing unless sync was turned on.
    pub fn open(dir: &Path, host: Arc<dyn Host>) -> Self {
        let files = Files { dir: dir.join("sync") };
        let inner = Inner {
            host,
            files,
            shelf: Default::default(),
            call: Default::default(),
            invite: Default::default(),
            state: Default::default(),
            kick: Default::default(),
            dirty: AtomicBool::new(true),
            running: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            saved: Default::default(),
        };
        let s = Self(Arc::new(inner));
        s.0.load();
        s
    }

    /// Is there something for `update` to do? The app also calls it after each
    /// save. Wait a few seconds between calls: after an error this stays true.
    pub fn needs_update(&self) -> bool {
        self.0.dirty.load(SeqCst)
    }

    /// Brings vault and shelf up to date with each other. `None`: locked.
    pub fn update(&self) -> Option<Result<Outcome>> {
        self.0.update()
    }

    pub fn turn_on(&self, name: &str) -> Result<()> {
        let (i, now) = (&self.0, self.0.host.now());
        i.open_vault(&mut |_, desk| {
            match desk {
                Some(d) => d.on = true,
                None => *desk = Some(Desk::found(name, now)?),
            }
            Ok(Save::Desk)
        })?;
        i.host.log("sync.on", "");
        self.update().ok_or_else(locked)??;
        i.wake();
        Ok(())
    }

    /// Nothing is sent or received any more. The devices stay known.
    pub fn turn_off(&self) -> Result<()> {
        let i = &self.0;
        *lock(&i.invite) = None;
        i.open_vault(&mut |_, desk| {
            desk.iter_mut().for_each(|d| d.on = false);
            Ok(Save::Desk)
        })?;
        self.update().ok_or_else(locked)??;
        i.host.log("sync.off", "");
        Ok(())
    }

    /// Forgets the other devices, to start again. The sessions stay.
    pub fn start_over(&self) -> Result<()> {
        let i = &self.0;
        i.open_vault(&mut |_, desk| {
            *desk = None;
            Ok(Save::Desk)
        })?;
        i.stop_sharing();
        i.host.log("sync.start_over", "");
        Ok(())
    }

    pub fn sync_now(&self) {
        self.0.wake();
    }

    /// A new code for another device to type.
    pub fn invite(&self) -> Result<String> {
        let i = &self.0;
        ensure!(self.status().on, "Turn this on first.");
        let n = rand::rngs::OsRng.gen_range(0..10u32.pow(DIGITS as u32));
        let code = Zeroizing::new(format!("{n:0width$}", width = DIGITS));
        *lock(&i.invite) = Some(Invite { code: code.clone(), until: Instant::now() + INVITE, tries: 0 });
        let mut st = lock(&i.state);
        st.added = None;
        if st.note == Some(Attention::WrongCodes) {
            st.note = None;
        }
        Ok(code.to_string())
    }

    pub fn cancel_invite(&self) {
        *lock(&self.0.invite) = None;
        lock(&self.0.state).added = None;
    }

    /// Joins the devices of the one at `at`, which shows the code. Takes a few
    /// seconds: not on the main thread. `name` is what the others will see.
    pub fn join(&self, at: IpAddr, code: &str, name: &str) -> Result<()> {
        let r = self.0.join(SocketAddr::new(at, self.0.host.port()), code, name);
        self.0.host.log("sync.join", if r.is_ok() { "result=ok" } else { "result=failed" });
        r
    }

    #[cfg(test)]
    pub(crate) fn join_at(&self, at: SocketAddr, code: &str, name: &str) -> Result<()> {
        self.0.join(at, code, name)
    }
    #[cfg(test)]
    pub(crate) fn listening(&self) -> Vec<SocketAddr> {
        lock(&self.0.state).listening.clone()
    }
    #[cfg(test)]
    pub(crate) fn talks(&self) -> usize {
        lock(&self.0.state).talking.values().sum()
    }
    #[cfg(test)]
    pub(crate) fn point_all_at(&self, at: &[SocketAddr]) {
        if let Some(s) = lock(&self.0.shelf).as_mut() {
            s.contacts.values_mut().for_each(|c| c.at = at.to_vec());
        }
    }

    pub fn remove(&self, id: Id) -> Result<()> {
        let (i, now) = (&self.0, self.0.host.now());
        i.open_vault(&mut |_, desk| {
            i.with_shelf(|s| desk.as_mut().context("Sync is off.")?.roster.merge(s.roster.statements().cloned().collect()))?;
            desk.as_mut().context("Sync is off.")?.remove_device(id, now)?;
            Ok(Save::Desk)
        })?;
        i.host.log("sync.device_removed", "");
        self.update().ok_or_else(locked)??;
        i.wake();
        Ok(())
    }

    pub fn dismiss(&self) {
        lock(&self.0.state).note = None;
    }

    pub fn status(&self) -> Status {
        let i = &self.0;
        let code = {
            let mut g = lock(&i.invite);
            if g.as_ref().is_some_and(|v| v.until <= Instant::now()) {
                *g = None;
            }
            g.as_ref().map(|v| (v.code.to_string(), v.until.saturating_duration_since(Instant::now()).as_secs()))
        };
        let g = lock(&i.shelf);
        let st = lock(&i.state);
        let Some(s) = g.as_ref() else { return Status { attention: st.note.clone(), ..Default::default() } };
        let devices = s.roster.members().iter().map(|(id, d)| Info { id: *id, name: d.name.clone(), this: *id == s.me, last: s.contacts.get(id).map_or(0, |c| c.last) });
        let mut devices: Vec<Info> = devices.collect();
        devices.sort_by_key(|d| (!d.this, d.name.to_lowercase(), d.id));
        let name = |id: &Id| s.roster.known(id).map_or("another device".to_string(), |d| d.name.clone());
        let attention = || {
            if let Some(by) = s.roster.removed_by(&s.me) {
                return Some(Attention::RemovedBy(name(by)));
            }
            if !s.on {
                return None;
            }
            if st.note.is_some() {
                return st.note.clone();
            }
            let others = || s.roster.members().keys().filter(|id| **id != s.me).filter_map(|id| Some((id, s.contacts.get(id)?)));
            let clock = others().filter(|(_, c)| c.last != 0).max_by_key(|(_, c)| c.clock.unsigned_abs());
            if let Some((id, c)) = clock.filter(|(_, c)| c.clock.unsigned_abs() > CLOCK_OFF) {
                return Some(Attention::Clock(name(id), c.clock.unsigned_abs() / 60_000));
            }
            if st.waiting > 0 {
                return Some(Attention::Newer(st.waiting));
            }
            let last = others().map(|(_, c)| c.last).max().unwrap_or(0);
            (last != 0 && i.host.now().saturating_sub(last) > QUIET).then(|| Attention::Quiet((i.host.now() - last) / DAY))
        };
        Status { on: s.on, reachable: !st.listening.is_empty(), address: st.listening.iter().map(|a| a.ip()).min_by_key(|a| a.is_ipv6()), code, added: st.added.clone(), attention: attention(), busy: st.busy > 0, odd: st.odd, devices }
    }

    /// The computers on Tailscale as the last device that was reached saw them.
    /// In memory only: drop the service, or call `forget_network`, on locking.
    pub fn network(&self) -> Option<Network> {
        let member = self.0.with_shelf(|s| Ok(s.on && s.roster.members().contains_key(&s.me))).unwrap_or(false);
        lock(&self.0.state).told.clone().filter(|_| member)
    }
    pub fn forget_network(&self) {
        lock(&self.0.state).told = None;
    }

    // ------------------------------------------------------- ways back

    fn read<T>(&self, mut f: impl FnMut(&Desk, &Shelf) -> Result<T>) -> Result<T> {
        let i = &self.0;
        let mut out = None;
        i.open_vault(&mut |_, desk| {
            out = Some(i.with_shelf(|s| f(desk.as_ref().context("Sync is off.")?, s))?);
            Ok(Save::Nothing)
        })?;
        out.context("Sync is off.")
    }

    pub fn deleted(&self) -> Result<Vec<Old>> {
        self.read(|d, s| Ok(d.deleted(s)))
    }
    pub fn earlier(&self, kind: Kind, id: &str) -> Result<Vec<Old>> {
        self.read(|d, s| Ok(d.earlier(s, kind, id)))
    }

    /// Days with a copy of everything, the latest first (in days since 1970).
    pub fn days(&self) -> Vec<u64> {
        self.0.files.days().into_iter().rev().map(|d| d.0).collect()
    }

    pub fn bring_back(&self, version: Id) -> Result<()> {
        self.0.rewrite(|d, s, now| d.bring_back(s, &version, now))
    }
    /// Gives back how many items changed.
    pub fn bring_back_day(&self, day: u64) -> Result<usize> {
        let then = self.0.files.load_day(day).context("That copy can't be read.")?;
        self.0.rewrite(|d, s, now| d.bring_back_all(s, &then, now))
    }
}

fn locked() -> anyhow::Error {
    anyhow!("Unlock the vault first.")
}

impl Inner {
    fn open_vault(&self, f: Look) -> Result<()> {
        self.host.vault(f).ok_or_else(locked)?
    }

    fn with_shelf<T>(&self, f: impl FnOnce(&Shelf) -> Result<T>) -> Result<T> {
        f(lock(&self.shelf).as_ref().context("Sync is off.")?)
    }

    fn save(&self, s: &Shelf) -> Result<()> {
        self.files.save(s, |p, b| self.host.write(p, b))?;
        *lock(&self.saved) = (s.lived(), s.worth());
        Ok(())
    }

    fn wake(&self) {
        *lock(&self.kick.0) = true;
        self.kick.1.notify_all();
    }

    /// At the start, perhaps with a locked vault.
    fn load(self: &Arc<Self>) {
        let read = |b: &[u8]| {
            let mut i = In(b);
            Some((Key::new(i.arr()?), i.arr::<16>()?, i.arr::<16>()?))
        };
        let raw = std::fs::read(key_file(&self.files.dir)).ok().and_then(|b| self.host.unprotect(&b));
        let Some((call, group, me)) = raw.and_then(|r| read(&r)) else { return };
        if let Some(s) = self.files.load(|s| s.roster.group == group && s.me == me) {
            *lock(&self.saved) = (s.lived(), s.worth());
            *lock(&self.shelf) = Some(s);
            *lock(&self.call) = Some(call);
            self.run();
        }
    }

    fn drop_call_key(&self) {
        let path = key_file(&self.files.dir);
        if let Ok(b) = std::fs::read(&path) {
            self.host.forget(&b);
            let _ = std::fs::remove_file(path);
        }
        *lock(&self.call) = None;
    }

    fn stop_sharing(&self) {
        *lock(&self.shelf) = None;
        *lock(&self.invite) = None;
        self.drop_call_key();
        self.files.set_aside();
    }

    /// Keeps the calling key where it can be read while the vault is locked.
    fn keep_call_key(&self, desk: &Desk) {
        let path = key_file(&self.files.dir);
        let known = lock(&self.call).as_ref().is_some_and(|k| **k == **desk.call());
        if known && path.exists() {
            return;
        }
        self.drop_call_key();
        *lock(&self.call) = Some(desk.call().clone());
        let mut o = Out(Vec::with_capacity(64));
        o.raw(&desk.call()[..]).raw(&desk.group()).raw(&desk.me);
        if let Some(b) = self.host.protect(&Zeroizing::new(o.0)) {
            let _ = std::fs::create_dir_all(&self.files.dir).map_err(anyhow::Error::from).and_then(|()| self.host.write(&path, &b));
        }
    }

    fn update(self: &Arc<Self>) -> Option<Result<Outcome>> {
        self.dirty.store(false, SeqCst);
        let mut out = Outcome::default();
        let now = self.host.now();
        let r = self.host.vault(&mut |book, desk| {
            let Some(desk) = desk.as_mut() else {
                // Another vault than the one this shelf belongs to.
                if lock(&self.shelf).is_some() {
                    self.stop_sharing();
                }
                return Ok(Save::Nothing);
            };
            let mut g = lock(&self.shelf);
            if g.as_ref().is_none_or(|s| s.roster.group != desk.group() || s.me != desk.me) {
                *g = self.files.load(|s| s.roster.group == desk.group() && s.me == desk.me);
            }
            if !desk.on {
                if let Some(s) = g.as_mut().filter(|s| s.on) {
                    s.on = false;
                    self.save(s)?;
                }
                self.drop_call_key();
                return Ok(Save::Nothing);
            }
            let lost = g.is_none();
            let mut s = g.clone().unwrap_or_else(|| Shelf::new(desk.me, desk.roster.clone()));
            out = desk.update(&mut s, book, now)?;
            // The shelf first: the vault then never points at what isn't there.
            if out.shelf || lost {
                self.save(&s)?;
            }
            *g = Some(s);
            self.keep_call_key(desk);
            Ok(if out.contents { Save::All } else if out.vault { Save::Desk } else { Save::Nothing })
        })?;
        let mut st = lock(&self.state);
        if let Err(e) = r {
            self.dirty.store(true, SeqCst);
            st.note = Some(Attention::Problem(format!("Changes couldn't be saved: {e:#}")));
            return Some(Err(e));
        }
        if matches!(st.note, Some(Attention::Problem(_))) {
            st.note = None;
        }
        (st.waiting, st.odd) = (out.waiting, out.odd);
        if out.removed >= MANY {
            st.note = Some(Attention::Deleted(out.removed));
        }
        drop(st);
        self.run();
        if out.shelf {
            self.wake();
        }
        Some(Ok(out))
    }

    fn rewrite<T>(self: &Arc<Self>, f: impl Fn(&Desk, &mut Shelf, u64) -> Result<T>) -> Result<T> {
        // What was typed last goes on the shelf first, so it isn't lost.
        self.update().ok_or_else(locked)??;
        let mut out = None;
        self.open_vault(&mut |_, desk| {
            let mut g = lock(&self.shelf);
            let mut s = g.clone().context("Sync is off.")?;
            out = Some(f(desk.as_ref().context("Sync is off.")?, &mut s, self.host.now())?);
            self.save(&s)?;
            *g = Some(s);
            Ok(Save::Nothing)
        })?;
        self.dirty.store(true, SeqCst);
        self.wake();
        out.context("Sync is off.")
    }

    // --------------------------------------------------------- threads

    fn on(&self) -> bool {
        lock(&self.shelf).as_ref().is_some_and(|s| s.on) && lock(&self.call).is_some()
    }

    /// Starts the threads once sync is on.
    fn run(self: &Arc<Self>) {
        if self.on() && !self.running.swap(true, SeqCst) {
            let (a, b) = (self.clone(), self.clone());
            std::thread::spawn(move || a.listen());
            std::thread::spawn(move || b.dial());
        }
    }

    fn listen(self: Arc<Self>) {
        let mut open: Vec<(SocketAddr, TcpListener)> = Vec::new();
        let mut asked: Option<Instant> = None;
        while !self.stop.load(SeqCst) {
            let on = self.on() && lock(&self.shelf).as_ref().is_some_and(|s| s.roster.members().contains_key(&s.me));
            if !on {
                open.clear();
                asked = None;
                let mut st = lock(&self.state);
                st.listening.clear();
                (st.sees, st.told) = (None, None);
                drop(st);
            } else if asked.is_none_or(|t| t.elapsed() >= ADDRESSES_EVERY) {
                let port = self.host.port();
                let around = self.host.around();
                lock(&self.state).sees = around.computers.map(|c| (c, Instant::now()));
                let want: Vec<SocketAddr> = around.addresses.into_iter().filter(|a| self.host.allowed(*a)).map(|a| SocketAddr::new(a, port)).collect();
                open.retain(|(a, _)| want.contains(a));
                for a in want {
                    if !open.iter().any(|o| o.0 == a) {
                        open.extend(bind(a).ok().map(|l| (a, l)));
                    }
                }
                asked = Some(Instant::now());
                lock(&self.state).listening = open.iter().filter_map(|o| o.1.local_addr().ok()).collect();
            }
            for (_, l) in &open {
                while let Ok((s, from)) = l.accept() {
                    self.clone().take_call(s, from.ip());
                }
            }
            std::thread::sleep(Duration::from_millis(if on { 200 } else { 1000 }));
        }
    }

    /// A mistake in here must not end sync without a word.
    fn guard(&self, f: impl FnOnce()) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
            lock(&self.state).note = Some(Attention::Problem("Something went wrong with one of your other devices. It is tried again by itself.".into()));
            self.host.log("sync.failed", "");
            self.host.changed();
        }
    }

    /// Not more at once, or per minute, than devices of one person need.
    fn take_call(self: Arc<Self>, s: TcpStream, from: IpAddr) {
        {
            let mut st = lock(&self.state);
            st.callers.retain(|_, c| c.0.elapsed() < Duration::from_secs(60));
            let n = st.callers.len();
            let c = st.callers.entry(from).or_insert((Instant::now(), 0));
            c.1 += 1;
            if n > 1000 || c.1 > MAX_PER_MINUTE || !self.host.allowed(from) {
                return;
            }
            let (all, one) = (st.talking.values().sum::<usize>(), st.talking.entry(from).or_insert(0));
            if all >= MAX_TALKS || *one >= MAX_FROM_ONE {
                return;
            }
            *one += 1;
        }
        std::thread::spawn(move || {
            // An answer that fails is the caller's problem: it calls again.
            self.guard(|| drop(self.answer(s, from)));
            let mut st = lock(&self.state);
            if let Some(n) = st.talking.get_mut(&from) {
                *n -= 1;
            }
            st.talking.retain(|_, n| *n > 0);
        });
    }

    fn answer(self: &Arc<Self>, s: TcpStream, from: IpAddr) -> Result<()> {
        let caller = wire::greet(s)?;
        let mine = lock(&self.call).clone().context("off")?;
        match caller {
            Caller::Sync(g) => {
                let roster = self.with_shelf(|s| Ok(s.roster.clone()))?;
                let (mut ch, id) = g.answer(&mine, &roster)?;
                self.talk(&mut ch, id).map(|_| ())
            }
            Caller::Pair(g) => {
                let code = lock(&self.invite).as_ref().filter(|v| v.until > Instant::now()).map(|v| v.code.clone()).context("no code is shown")?;
                match g.pair(&code, &mine)? {
                    Some(ch) => self.let_in(ch, &code, from),
                    None => {
                        self.wrong_code(&code);
                        Ok(())
                    }
                }
            }
        }
    }

    fn wrong_code(&self, code: &str) {
        let mut g = lock(&self.invite);
        let Some(v) = g.as_mut().filter(|v| *v.code == code) else { return };
        v.tries += 1;
        if v.tries >= TRIES {
            *g = None;
            lock(&self.state).note = Some(Attention::WrongCodes);
        }
        drop(g);
        self.host.log("sync.wrong_code", "");
        self.host.changed();
    }

    /// The caller typed the right code.
    fn let_in(self: &Arc<Self>, mut ch: Chan, code: &str, from: IpAddr) -> Result<()> {
        // Each code lets one device in, even if two know it.
        {
            let mut g = lock(&self.invite);
            ensure!(g.as_ref().is_some_and(|v| *v.code == code), "the code is used up");
            *g = None;
        }
        let i = ch.hear()?;
        let (now, id) = (self.host.now(), i.device.id());
        let mut answer = Welcome::No(Refusal::Locked);
        let looked = self.host.vault(&mut |_, desk| {
            let desk = desk.as_mut().context("off")?;
            self.with_shelf(|s| desk.roster.merge(s.roster.statements().cloned().collect()))?;
            answer = match i.group {
                Some(g) if g == desk.group() && desk.roster.members().contains_key(&id) => Welcome::Known,
                Some(_) if desk.roster.members().len() > 1 => Welcome::No(Refusal::BothInGroups),
                Some(_) => Welcome::No(Refusal::OtherWayRound),
                None => {
                    // Not saved until the other side says it is ready.
                    desk.admit(&i.device, now)?;
                    Welcome::In(desk.roster.clone())
                }
            };
            Ok(Save::Nothing)
        });
        if let Some(r) = looked {
            r?;
        }
        ch.welcome(&answer)?;
        let Welcome::In(roster) = answer else {
            let why = match answer {
                Welcome::No(Refusal::BothInGroups) => "That one already shares with other devices. Start over there first.",
                Welcome::No(Refusal::OtherWayRound) => "That one already shares with others. Show the code there and type it here.",
                Welcome::No(Refusal::Locked) => "The vault was locked. Try again.",
                _ => return Ok(()),
            };
            lock(&self.state).note = Some(Attention::Problem(why.into()));
            self.host.changed();
            return Ok(());
        };
        ch.expect(b"ready")?;
        self.open_vault(&mut |_, desk| {
            desk.as_mut().context("off")?.roster.merge(roster.statements().cloned().collect())?;
            let mut g = lock(&self.shelf);
            let mut s = g.clone().context("off")?;
            s.roster.merge(roster.statements().cloned().collect())?;
            self.save(&s)?;
            *g = Some(s);
            Ok(Save::Desk)
        })?;
        ch.say(b"go")?;
        lock(&self.state).added = Some(i.device.name.clone());
        self.host.log("sync.device_added", &format!("address={}", if from.is_loopback() { "own" } else { "tailscale" }));
        self.dirty.store(true, SeqCst);
        self.host.changed();
        Ok(())
    }

    fn join(self: &Arc<Self>, at: SocketAddr, code: &str, name: &str) -> Result<()> {
        ensure!(self.host.allowed(at.ip()), "That isn't a Tailscale address.");
        let code: Zeroizing<String> = Zeroizing::new(code.chars().filter(|c| !c.is_whitespace() && *c != '-').collect());
        ensure!(code.len() == DIGITS && code.bytes().all(|b| b.is_ascii_digit()), "The code has {DIGITS} digits.");
        // Alone in a group is as good as in none.
        let mut existing = None;
        self.open_vault(&mut |_, desk| {
            existing = desk.as_ref().filter(|d| d.roster.members().len() > 1 && d.belongs()).and_then(|d| Some((d.call().clone(), d.roster.members().get(&d.me)?.clone(), d.group())));
            Ok(Save::Nothing)
        })?;
        let new = NewDevice::new(name);
        let (call, device, group) = match &existing {
            Some((k, d, g)) => (k, d, Some(*g)),
            None => (wire::joining_key(&new), &new.public, None),
        };
        let s = TcpStream::connect_timeout(&at, CONNECT).map_err(|_| anyhow!("Can't reach that computer. Is \"Your devices\" turned on there, and Tailscale on both?"))?;
        let mut ch = wire::pair_call(s, &code, call).map_err(|_| anyhow!("That didn't work. Check the code and the computer. After three wrong tries you need a new code."))?;
        let their_key = ch.their_key()?;
        match ch.introduce(device, group)? {
            Welcome::Known => {
                let (g, now) = (group.context("it made no sense")?, self.host.now());
                let mut shelf = lock(&self.shelf);
                if let Some(s) = shelf.as_mut().filter(|s| s.roster.group == g) {
                    if let Some((id, _)) = s.roster.by_call_key(&their_key) {
                        s.met(id, &[at], now, 0);
                    }
                }
                drop(shelf);
                self.wake();
                Ok(())
            }
            Welcome::No(Refusal::BothInGroups) => bail!("Both already share with others. Choose \"Start over\" on one of them, then add it again."),
            Welcome::No(Refusal::OtherWayRound) => bail!("{HERE_FIRST} already shares with others. Show the code here and type it there."),
            Welcome::No(Refusal::Locked) => bail!("The vault there is locked. Unlock it and try again."),
            Welcome::In(roster) => {
                let host_id = roster.by_call_key(&their_key).context("it made no sense")?.0;
                let mut desk = Some(Desk::join(new, roster)?);
                ch.say(b"ready")?;
                ch.expect(b"go").map_err(|_| anyhow!("The connection broke. Nothing changed. Try again with a new code."))?;
                self.open_vault(&mut |_, d| {
                    *d = desk.take();
                    Ok(Save::Desk)
                })?;
                // The old group had only this device; the new shelf fills up
                // from the vault and from the others.
                self.stop_sharing();
                let mut s = None;
                self.open_vault(&mut |_, d| {
                    let d = d.as_ref().context("off")?;
                    let mut new = Shelf::new(d.me, d.roster.clone());
                    new.met(host_id, &[at], self.host.now(), 0);
                    s = Some(new);
                    Ok(Save::Nothing)
                })?;
                let s = s.context("off")?;
                self.save(&s)?;
                *lock(&self.shelf) = Some(s);
                self.dirty.store(true, SeqCst);
                self.host.changed();
                Ok(())
            }
        }
    }

    fn talk(self: &Arc<Self>, ch: &mut Chan, peer: Id) -> Result<bool> {
        let (at, network) = {
            let st = lock(&self.state);
            (st.listening.clone(), st.sees.as_ref().map(|(c, t)| network::pack(c, t.elapsed())))
        };
        // Noted while the shelf is held: the connection may break after this.
        let news = AtomicBool::new(false);
        let save = |s: &Shelf| {
            if self.save_sometimes(s)? {
                news.store(true, SeqCst);
                self.dirty.store(true, SeqCst);
            }
            Ok(())
        };
        let now = || self.host.now();
        let r = wire::exchange(ch, peer, &Side { shelf: &self.shelf, save: &save, now: &now, at, allowed: &|a| self.host.allowed(a.ip()), network, wants_network: self.host.wants_network() });
        if news.load(SeqCst) {
            self.host.changed();
            // This one may be the go-between for others.
            self.wake();
        }
        let r = r?;
        if let Some(n) = &r.network {
            let name = self.with_shelf(|s| Ok(s.roster.members().get(&peer).map(|d| d.name.clone()))).ok().flatten();
            if let Some(n) = name.and_then(|name| network::unpack(n, self.host.now(), name)) {
                self.hear_network(n);
            }
        }
        Ok(r.more)
    }

    /// The newer list counts, whichever device it is from.
    fn hear_network(&self, n: Network) {
        let mut st = lock(&self.state);
        if st.told.as_ref().is_none_or(|o| o.from == n.from || n.seen >= o.seen) {
            st.told = Some(n);
        }
        drop(st);
        self.host.changed();
    }

    /// Most exchanges only show that nothing is new. That is noted on the disk
    /// once an hour. True if there was something new.
    fn save_sometimes(&self, s: &Shelf) -> Result<bool> {
        const HOUR: u64 = 60 * 60 * 1000;
        let (lived, worth) = *lock(&self.saved);
        let new = worth != s.worth();
        if new || s.lived().saturating_sub(lived) >= HOUR {
            self.save(s)?;
        }
        Ok(new)
    }

    fn dial(self: Arc<Self>) {
        while !self.stop.load(SeqCst) {
            if self.on() {
                lock(&self.state).busy += 1;
                self.host.changed();
                self.guard(|| self.round());
                lock(&self.state).busy -= 1;
                self.host.changed();
            }
            let mut g = lock(&self.kick.0);
            if !*g {
                g = self.kick.1.wait_timeout(g, EVERY).unwrap_or_else(|e| e.into_inner()).0;
            }
            *g = false;
            drop(g);
            // Several changes at once make one round.
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// Calls every device whose address is known.
    fn round(self: &Arc<Self>) {
        let list = self.with_shelf(|s| {
            let known = s.roster.members().iter().filter(|(id, _)| **id != s.me && s.roster.members().contains_key(&s.me));
            Ok(known.map(|(id, d)| (*id, d.call, s.contacts.get(id).map(|c| c.at.clone()).unwrap_or_default(), s.roster.group)).collect::<Vec<_>>())
        });
        for (id, call, at, group) in list.unwrap_or_default() {
            for a in at {
                // Until everything is over, but not forever.
                let done = (0..20).try_for_each(|_| match self.call_one(&a, id, &call, &group) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(true),
                    Err(_) => Err(false),
                });
                if self.stop.load(SeqCst) || done != Err(false) {
                    break;
                }
            }
        }
    }

    fn call_one(self: &Arc<Self>, a: &SocketAddr, id: Id, theirs: &[u8; 32], group: &Id) -> Result<bool> {
        ensure!(self.host.allowed(a.ip()), "not allowed");
        let mine = lock(&self.call).clone().context("off")?;
        let s = TcpStream::connect_timeout(a, CONNECT)?;
        self.talk(&mut wire::call(s, &mine, theirs, group)?, id)
    }
}

/// On one address only, never on all of them.
fn bind(a: SocketAddr) -> Result<TcpListener> {
    ensure!(!a.ip().is_unspecified(), "not on every address");
    let l = TcpListener::bind(a)?;
    l.set_nonblocking(true)?;
    Ok(l)
}
