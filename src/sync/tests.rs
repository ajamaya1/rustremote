//! Several pretend devices on this computer, with their own clocks. Nothing
//! here uses a real vault, password or network.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use rand::rngs::StdRng;
use rand::{Rng, RngCore, SeedableRng};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::book::{overlay, Book, Card, Forms, Kind, Secrets};
use super::desk::{Desk, NewDevice, Outcome};
use super::roster::{Device, Roster, Statement, Word, MAX_STATEMENTS};
use super::service::{tailscale, Around, Attention, Host, Look, Save, Service};
use super::shelf::{Files, Head, Shelf, Version, DAY, KEEP};
use super::wire::{self, Caller, Report, Side};
use super::{network, Id, In, Key, Out};
use crate::tailnet::{Computer, Facts, Kind as Way};

const NOW: u64 = 1_800_000_000_000;
const HOUR: u64 = DAY / 24;

// ------------------------------------------------------- pretend devices

/// Reads what it knows and fills in the rest, as the app's own types do.
fn read(known: Value, v: Value) -> Option<Value> {
    fn pick(known: &Value, v: &Value) -> Option<Value> {
        match (known, v) {
            (Value::Object(k), Value::Object(v)) => {
                // Unknown fields are kept, like `Extra` in store.rs.
                let mut all = v.clone();
                for (n, d) in k {
                    all.insert(n.clone(), v.get(n).map_or(Some(d.clone()), |x| pick(d, x))?);
                }
                Some(Value::Object(all))
            }
            (k, v) => (std::mem::discriminant(k) == std::mem::discriminant(v)).then(|| v.clone()),
        }
    }
    pick(&known, &v)
}
fn session_form() -> Value {
    json!({ "id": "", "name": "New", "group": "", "folder_login": false, "favorite": false, "host": "", "port": 1, "username": "", "notes": "",
        "rdp": { "fullscreen": false, "width": 0, "height": 0, "multimon": false, "extra_args": "", "sound": true },
        "ssh": { "identity_file": "", "extra_args": "", "tmux": "" }, "cloud": { "stay_signed_in": false } })
}
fn login_form() -> Value {
    json!({ "id": "", "name": "New", "username": "", "domain": "" })
}
const FORMS: Forms = Forms { session: |v| read(session_form(), v), login: |v| read(login_form(), v), folder: |v| read_folder(v) };
fn read_folder(v: Value) -> Option<Value> {
    let login = v["credential_id"].clone();
    let mut f = read(json!({ "name": "", "credential_id": null, "closed": false }), json!({ "name": v["name"], "closed": v.get("closed").unwrap_or(&false.into()) }))?;
    f["credential_id"] = login;
    Some(f)
}
/// A later version of the app, with one more field.
const NEWER: Forms = Forms {
    session: |v| {
        let mut f = session_form();
        f["colour"] = "none".into();
        read(f, v)
    },
    login: FORMS.login,
    folder: FORMS.folder,
};

fn book() -> Book {
    Book { sessions: Vec::new(), logins: Vec::new(), folders: Vec::new(), secrets: Secrets::new(), forms: FORMS }
}

fn id(n: u32) -> String {
    format!("{n:016x}")
}

struct Dev {
    name: &'static str,
    desk: Desk,
    shelf: Mutex<Option<Shelf>>,
    book: Book,
    now: u64,
    /// Saving the shelf fails.
    full: AtomicBool,
}

impl Dev {
    fn first(name: &'static str) -> Self {
        Self::with(name, Desk::found(name, NOW).unwrap(), book())
    }
    fn with(name: &'static str, desk: Desk, book: Book) -> Self {
        let shelf = Shelf::new(desk.me, desk.roster.clone());
        let mut d = Self { name, desk, shelf: Mutex::new(Some(shelf)), book, now: NOW, full: AtomicBool::new(false) };
        d.update();
        d
    }
    /// Lets another device in, without the network.
    fn add(&mut self, name: &'static str, book: Book) -> Dev {
        self.update();
        let new = NewDevice::new(name);
        self.desk.admit(&new.public, self.now).unwrap();
        self.update();
        Dev::with(name, Desk::join(new, self.desk.roster.clone()).unwrap(), book)
    }
    fn update(&mut self) -> Outcome {
        let mut g = self.shelf.lock().unwrap();
        let out = self.desk.update(g.as_mut().unwrap(), &mut self.book, self.now).unwrap();
        // As if the vault had been closed and opened.
        self.desk = Desk::from_text(&self.desk.to_text()).unwrap();
        out
    }
    fn on_shelf<T>(&self, f: impl FnOnce(&mut Shelf) -> T) -> T {
        f(self.shelf.lock().unwrap().as_mut().unwrap())
    }
    fn set(&mut self, n: u32, patch: Value) {
        let old = self.book.sessions.iter().position(|s| s["id"] == id(n));
        let mut v = old.map_or_else(|| (FORMS.session)(json!({ "id": id(n) })).unwrap(), |i| self.book.sessions[i].clone());
        overlay(&mut v, &patch);
        match old {
            Some(i) => self.book.sessions[i] = v,
            None => self.book.sessions.push(v),
        }
    }
    fn password(&mut self, n: u32, p: &str) {
        self.book.secrets.insert(format!("session:{}", id(n)), Zeroizing::new(p.into()));
    }
    fn has_password(&self, n: u32) -> &str {
        self.book.secrets.get(&format!("session:{}", id(n))).map_or("", |s| s.as_str())
    }
    fn delete(&mut self, n: u32) {
        self.book.sessions.retain(|s| s["id"] != id(n));
        self.book.secrets.remove(&format!("session:{}", id(n)));
    }
    fn get(&self, n: u32) -> Option<&Value> {
        self.book.sessions.iter().find(|s| s["id"] == id(n))
    }
    fn host(&self, n: u32) -> &str {
        self.get(n).map_or("-", |s| s["host"].as_str().unwrap())
    }
    fn earlier(&self, n: u32) -> Vec<String> {
        self.on_shelf(|s| self.desk.earlier(s, Kind::Session, &id(n)).into_iter().map(|o| o.detail).collect())
    }
    fn deleted(&self) -> Vec<String> {
        self.on_shelf(|s| self.desk.deleted(s).into_iter().map(|o| o.id).collect())
    }
    fn digest(&self) -> Id {
        self.on_shelf(|s| s.digest())
    }
    fn side<R>(&self, f: impl FnOnce(&Side) -> R) -> R {
        let save = |_: &Shelf| if self.full.load(SeqCst) { bail!("disk full") } else { Ok(()) };
        f(&Side { shelf: &self.shelf, save: &save, now: &|| self.now, at: Vec::new(), allowed: &|_| true, network: None, wants_network: false })
    }
}

fn pipe() -> (TcpStream, TcpStream) {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    (a, l.accept().unwrap().0)
}

type Both = (Result<Report>, Result<Report>);

/// `a` calls `b` over a connection that `between` may tamper with.
fn meet_over(a: &Dev, b: &Dev, a_end: TcpStream, b_end: TcpStream) -> Both {
    std::thread::scope(|t| {
        let answer = t.spawn(|| {
            let Caller::Sync(g) = wire::greet(b_end)? else { bail!("not sync") };
            let roster = b.on_shelf(|s| s.roster.clone());
            let (mut ch, id) = g.answer(b.desk.call(), &roster)?;
            b.side(|s| wire::exchange(&mut ch, id, s))
        });
        let call = || {
            let theirs = a.on_shelf(|s| s.roster.known(&b.desk.me).map(|d| d.call)).unwrap_or(b.desk.roster.members()[&b.desk.me].call);
            let mut ch = wire::call(a_end, a.desk.call(), &theirs, &a.desk.group())?;
            a.side(|s| wire::exchange(&mut ch, b.desk.me, s))
        };
        (call(), answer.join().unwrap())
    })
}

fn talk(a: &Dev, b: &Dev) -> Both {
    let (x, y) = pipe();
    meet_over(a, b, x, y)
}

/// The full round: what each has goes to the other and into its vault.
fn sync(a: &mut Dev, b: &mut Dev) {
    a.update();
    b.update();
    let r = talk(a, b);
    assert!(r.0.is_ok() && r.1.is_ok(), "{} -> {}: {r:?}", a.name, b.name);
    a.update();
    b.update();
    assert_eq!(a.digest(), b.digest(), "both have the same now");
}

fn two() -> (Dev, Dev) {
    let mut a = Dev::first("A");
    let b = a.add("B", book());
    (a, b)
}

// ------------------------------------------------------- merging

#[test]
fn different_things_changed_on_two_devices_are_both_kept() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "name": "One", "host": "one", "group": "Work" }));
    a.password(1, "pw-1");
    a.set(2, json!({ "host": "two", "group": "Work" }));
    a.book.logins.push(json!({ "id": id(9), "name": "Me", "username": "me", "domain": "" }));
    a.book.secrets.insert(format!("credential:{}", id(9)), Zeroizing::new("pw-9".into()));
    a.book.secrets.insert(format!("session:{}:key", id(2)), Zeroizing::new("private key".into()));
    a.book.secrets.insert("credential:tailscale-api".into(), Zeroizing::new("stays here".into()));
    sync(&mut a, &mut b);
    assert_eq!((b.host(1), b.has_password(1), b.get(1).unwrap()["group"].as_str()), ("one", "pw-1", Some("Work")));
    assert_eq!(b.book.logins[0]["username"], "me");
    assert_eq!(b.book.secrets[&format!("credential:{}", id(9))].as_str(), "pw-9");
    assert_eq!(b.book.secrets[&format!("session:{}:key", id(2))].as_str(), "private key");
    assert!(!b.book.secrets.contains_key("credential:tailscale-api"));

    // At the same time: a new password here, another address there; a new
    // folder name here, a note there.
    a.password(1, "pw-1b");
    b.set(2, json!({ "host": "two-b" }));
    for n in [1, 2] {
        a.set(n, json!({ "group": "Office" }));
    }
    b.set(3, json!({ "host": "three" }));
    sync(&mut b, &mut a);
    for d in [&a, &b] {
        assert_eq!((d.host(1), d.has_password(1), d.host(2), d.host(3)), ("one", "pw-1b", "two-b", "three"), "{}", d.name);
        assert!([1, 2].iter().all(|n| d.get(*n).unwrap()["group"] == "Office"));
    }
    // Nothing new: nothing written.
    assert_eq!((a.update(), b.update()), (Outcome::default(), Outcome::default()));
    assert_eq!(talk(&a, &b).0.unwrap(), Report::default());
}

#[test]
fn the_later_change_wins_and_the_other_can_be_brought_back() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "old" }));
    sync(&mut a, &mut b);
    a.now += HOUR;
    a.set(1, json!({ "host": "from a" }));
    b.now += 2 * HOUR;
    b.set(1, json!({ "host": "from b" }));
    b.password(1, "b's");
    sync(&mut a, &mut b);
    for d in [&a, &b] {
        assert_eq!((d.host(1), d.has_password(1)), ("from b", "b's"));
        assert_eq!(d.earlier(1), ["from a", "old"], "{}", d.name);
    }
    let old = b.on_shelf(|s| b.desk.earlier(s, Kind::Session, &id(1)))[0].version;
    b.on_shelf(|s| b.desk.bring_back(s, &old, b.now)).unwrap();
    b.update();
    assert_eq!((b.host(1), b.has_password(1)), ("from a", ""));
    sync(&mut a, &mut b);
    assert_eq!((a.host(1), &a.earlier(1)[0][..]), ("from a", "from b"));
}

#[test]
fn a_change_made_after_seeing_another_wins_whatever_the_clocks_say() {
    let (mut a, mut b) = two();
    b.now = NOW - 5 * 365 * DAY;
    a.now = NOW + 40 * 365 * DAY;
    a.set(1, json!({ "host": "a, in the future" }));
    sync(&mut a, &mut b);
    for (n, text) in ["first", "second", "third"].into_iter().enumerate() {
        b.set(1, json!({ "host": text }));
        sync(&mut a, &mut b);
        assert_eq!((a.host(1), b.host(1)), (text, text), "change {n}");
    }
    b.delete(1);
    sync(&mut a, &mut b);
    assert_eq!((a.host(1), b.host(1)), ("-", "-"));
    // One wrong clock spoils nothing else: the time stamps of other items are
    // not dragged along.
    b.now = NOW;
    b.set(2, json!({ "host": "x" }));
    b.update();
    assert!(b.on_shelf(|s| s.heads()).iter().any(|h| h.stamp == NOW));
}

#[test]
fn three_devices_end_up_the_same_in_any_order() {
    for seed in 0..12 {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut a = Dev::first("A");
        let mut b = a.add("B", book());
        let c = a.add("C", book());
        assert!(talk(&c, &b).0.is_err(), "B hasn't heard of C yet");
        sync(&mut a, &mut b);
        let mut d = [a, b, c];
        for step in 0..60 {
            let i = rng.gen_range(0..3);
            d[i].now = NOW + step * rng.gen_range(1..5) * HOUR - i as u64 * 30 * DAY;
            let n = rng.gen_range(0..6);
            match rng.gen_range(0..8) {
                0 => d[i].delete(n),
                1 | 2 => {
                    let mut pair = d.iter_mut().collect::<Vec<_>>();
                    let x = pair.remove(i);
                    sync(x, pair[rng.gen_range(0..2)]);
                }
                3 => d[i].set(n, json!({ "group": format!("g{step}") })),
                _ => d[i].set(n, json!({ "host": format!("h{step}") })),
            }
            if rng.gen() {
                d[i].update();
            }
        }
        let [a, b, c] = &mut d;
        for _ in 0..2 {
            sync(a, b);
            sync(b, c);
            sync(c, a);
        }
        let see = |d: &Dev| {
            let mut v = d.book.sessions.clone();
            v.sort_by_key(|s| s["id"].to_string());
            v
        };
        assert_eq!(see(a), see(b), "seed {seed}");
        assert_eq!(see(b), see(c), "seed {seed}");
    }
}

#[test]
fn history_is_short_and_the_same_everywhere() {
    let (mut a, mut b) = two();
    for n in 0..30 {
        a.now += HOUR;
        a.set(1, json!({ "host": format!("h{n}") }));
        a.update();
        if n % 7 == 0 {
            sync(&mut a, &mut b);
        }
    }
    sync(&mut a, &mut b);
    assert_eq!(a.earlier(1).len(), KEEP - 1);
    assert_eq!(a.earlier(1), b.earlier(1));
    // Changes in quick succession count as one.
    for n in 0..5 {
        a.now += 1000;
        a.set(1, json!({ "host": format!("quick{n}") }));
        a.update();
    }
    assert!(a.earlier(1).iter().filter(|h| h.starts_with("quick")).count() <= 1);
}

// ------------------------------------------------------- deleting

#[test]
fn deletions_can_be_undone_for_thirty_days() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one", "group": "Work" }));
    a.password(1, "pw");
    sync(&mut a, &mut b);
    a.now += HOUR;
    a.delete(1);
    sync(&mut a, &mut b);
    assert_eq!((b.host(1), b.has_password(1), b.deleted()), ("-", "", vec![id(1)]));
    let days = |d: &Dev| d.on_shelf(|s| d.desk.deleted(s)).first().map(|o| o.days_left);
    assert_eq!(days(&b), Some(30));
    for _ in 0..29 {
        b.now += DAY;
        b.update();
    }
    assert_eq!(days(&b), Some(1));
    // A clock that jumps years ahead, and back, takes one day at most.
    let mut c = Dev { name: "copy", desk: Desk::from_text(&b.desk.to_text()).unwrap(), shelf: Mutex::new(Some(b.on_shelf(|s| s.clone()))), book: book(), now: b.now, full: AtomicBool::new(false) };
    c.book.sessions = b.book.sessions.clone();
    let old = b.on_shelf(|s| b.desk.deleted(s))[0].version;
    b.on_shelf(|s| b.desk.bring_back(s, &old, b.now)).unwrap();
    b.update();
    assert_eq!((b.host(1), b.has_password(1), b.get(1).unwrap()["group"].as_str()), ("one", "pw", Some("Work")));
    sync(&mut b, &mut a);
    assert_eq!((a.host(1), a.has_password(1)), ("one", "pw"));

    c.now += DAY;
    c.update();
    assert_eq!((days(&c), c.deleted().len()), (None, 0), "over");
    assert!(c.on_shelf(|s| s.bring_back_is_impossible(&old)));
}

impl Shelf {
    fn bring_back_is_impossible(&self, v: &Id) -> bool {
        self.find(v).is_none()
    }
}

#[test]
fn a_clock_that_jumps_ahead_shortens_nothing() {
    let (mut a, _) = two();
    a.set(1, json!({ "host": "one" }));
    a.update();
    a.delete(1);
    a.update();
    for _ in 0..5 {
        a.now += 365 * DAY;
        a.update();
        a.now -= 365 * DAY;
        a.update();
    }
    assert_eq!(a.on_shelf(|s| a.desk.deleted(s))[0].days_left, 25);
}

#[test]
fn a_device_back_after_sixty_days_brings_nothing_back() {
    let (mut a, mut b) = two();
    for n in 1..=4 {
        a.set(n, json!({ "host": format!("h{n}") }));
    }
    sync(&mut a, &mut b);
    // B is away. A deletes 1, 2 and 3, and changes 4; its time runs on.
    a.now += 10 * DAY;
    for n in 1..=3 {
        a.delete(n);
    }
    a.set(4, json!({ "host": "h4, new" }));
    for _ in 0..50 {
        a.update();
        a.now += DAY;
    }
    a.update();
    // Before the deletion B changed 2, and after it 3, without knowing.
    b.now += 5 * DAY;
    b.set(2, json!({ "host": "changed before" }));
    b.update();
    b.now += 15 * DAY;
    b.set(3, json!({ "host": "changed after" }));
    b.update();
    b.now += 40 * DAY;
    sync(&mut b, &mut a);
    for d in [&a, &b] {
        assert_eq!((d.host(1), d.host(2), d.host(3), d.host(4)), ("-", "-", "changed after", "h4, new"), "{}", d.name);
    }
    // On B the lost change can still be brought back.
    assert!(b.deleted().contains(&id(2)));
    sync(&mut a, &mut b);
}

// ------------------------------------------------------- loss

/// A vault as it was earlier.
fn earlier_vault(d: &Dev) -> (Zeroizing<String>, Book) {
    (d.desk.to_text(), Book { sessions: d.book.sessions.clone(), logins: d.book.logins.clone(), folders: d.book.folders.clone(), secrets: d.book.secrets.clone(), forms: FORMS })
}

#[test]
fn an_older_vault_deletes_and_overrides_nothing() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one" }));
    sync(&mut a, &mut b);
    let old = earlier_vault(&b);
    a.now += HOUR;
    a.set(1, json!({ "host": "one, new" }));
    a.set(2, json!({ "host": "two" }));
    sync(&mut a, &mut b);
    assert_eq!(b.host(2), "two");
    (b.desk, b.book) = (Desk::from_text(&old.0).unwrap(), old.1);
    assert_eq!((b.host(1), b.host(2)), ("one", "-"));
    b.now += HOUR;
    b.set(3, json!({ "host": "typed after going back" }));
    sync(&mut a, &mut b);
    for d in [&a, &b] {
        assert_eq!((d.host(1), d.host(2), d.host(3)), ("one, new", "two", "typed after going back"));
    }
    assert!(a.deleted().is_empty());
}

#[test]
fn a_lost_or_older_shelf_overrides_nothing() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one" }));
    sync(&mut a, &mut b);
    let older = b.on_shelf(|s| s.clone());
    a.now += HOUR;
    a.set(1, json!({ "host": "one, new" }));
    a.password(1, "pw");
    sync(&mut a, &mut b);
    for shelf in [older, Shelf::new(b.desk.me, b.desk.roster.clone())] {
        *b.shelf.lock().unwrap() = Some(shelf);
        b.update();
        assert_eq!((b.host(1), b.has_password(1)), ("one, new", "pw"));
        // Even alone it has a full shelf again.
        let mut c = b.add("C", book());
        sync(&mut c, &mut b);
        assert_eq!((c.host(1), c.has_password(1)), ("one, new", "pw"));
        sync(&mut a, &mut b);
        assert_eq!(a.host(1), "one, new");
    }
}

#[test]
fn a_joining_device_with_old_copies_does_not_override() {
    let mut a = Dev::first("A");
    a.set(1, json!({ "host": "current" }));
    a.set(2, json!({ "host": "only a" }));
    let mut b = Dev::first("other"); // to borrow `set`
    b.set(1, json!({ "host": "ancient" }));
    b.set(3, json!({ "host": "only b" }));
    let mut b = a.add("B", Book { sessions: b.book.sessions, ..book() });
    b.now += DAY;
    sync(&mut b, &mut a);
    for d in [&a, &b] {
        assert_eq!((d.host(1), d.host(2), d.host(3)), ("current", "only a", "only b"));
        assert_eq!(d.earlier(1), ["ancient"]);
    }
    // From here on its changes count like any other.
    b.set(1, json!({ "host": "changed on b" }));
    b.set(3, json!({ "host": "changed too" }));
    sync(&mut b, &mut a);
    assert_eq!((a.host(1), a.host(3)), ("changed on b", "changed too"));
}

#[test]
fn a_vault_that_cannot_be_saved_loses_and_doubles_nothing() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one" }));
    sync(&mut a, &mut b);
    b.set(1, json!({ "host": "from b" }));
    sync(&mut a, &mut b);
    // The shelf has the change, the vault didn't get to note it.
    a.now += HOUR;
    a.set(1, json!({ "host": "one, new" }));
    let before = a.desk.to_text();
    a.update();
    let n = a.on_shelf(|s| s.heads().len());
    a.desk = Desk::from_text(&before).unwrap();
    a.now += HOUR;
    a.update();
    assert_eq!(a.on_shelf(|s| s.heads().len()), n);
    // The other way round: something came in, but wasn't saved in the vault.
    b.set(2, json!({ "host": "two" }));
    b.update();
    talk(&a, &b).0.unwrap();
    let before = earlier_vault(&a);
    a.update();
    (a.desk, a.book) = (Desk::from_text(&before.0).unwrap(), before.1);
    a.update();
    assert_eq!((a.host(1), a.host(2)), ("one, new", "two"));
}

fn folder(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sync-test-{tag}-{:016x}", rand::random::<u64>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn plain_write(p: &Path, b: &[u8]) -> Result<()> {
    Ok(std::fs::write(p, b)?)
}

#[test]
fn damaged_and_foreign_files_are_put_aside_and_an_earlier_one_is_used() {
    let dir = folder("files");
    let f = Files { dir: dir.clone() };
    let mut a = Dev::first("A");
    let group = a.desk.group();
    let right = |s: &Shelf| s.roster.group == group;
    let mut sizes = Vec::new();
    for n in 1..=8 {
        a.set(n, json!({ "host": format!("h{n}") }));
        a.now += DAY;
        a.update();
        a.on_shelf(|s| f.save(s, plain_write)).unwrap();
        sizes.push(a.on_shelf(|s| s.heads().len()));
    }
    let now = dir.join("shelf");
    let good = std::fs::read(&now).unwrap();
    assert_eq!(f.load(right).unwrap().digest(), a.digest());
    assert_eq!(f.days().len(), 5, "a few days, not all");
    // Cut short, empty, one bit off, something else.
    let mut bit = good.clone();
    let middle = bit.len() / 2;
    bit[middle] ^= 1;
    for bad in [&good[..good.len() - 1], &good[..good.len() / 2], b"", &bit, b"something else entirely"] {
        std::fs::copy(&now, dir.join("shelf.1")).unwrap();
        std::fs::write(&now, bad).unwrap();
        assert_eq!(f.load(right).unwrap().digest(), a.digest(), "the copy before");
        std::fs::write(&now, &good).unwrap();
    }
    // Both copies bad: that of an earlier day.
    std::fs::write(&now, b"x").unwrap();
    std::fs::write(dir.join("shelf.1"), b"x").unwrap();
    let day = f.load(right).unwrap();
    assert!(sizes.contains(&day.heads().len()));
    *a.shelf.lock().unwrap() = Some(day);
    a.update();
    assert!((1..=8).all(|n| a.host(n) == format!("h{n}")), "and the vault fills it up");
    assert_eq!(a.on_shelf(|s| s.heads().len()), sizes[7]);
    // Someone else's.
    let other = Dev::first("X");
    other.on_shelf(|s| f.save(s, plain_write)).unwrap();
    assert_ne!(f.load(right).map(|s| s.roster.group), Some(other.desk.group()));
    assert!(dir.join("shelf.unusable").exists(), "not deleted");
    // A disk that is full: the old one stays.
    a.on_shelf(|s| f.save(s, plain_write)).unwrap();
    let before = std::fs::read(&now).unwrap();
    a.set(1, json!({ "host": "new" }));
    a.update();
    assert!(a.on_shelf(|s| f.save(s, |_, _| bail!("disk full"))).is_err());
    assert_eq!(std::fs::read(&now).unwrap(), before);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn everything_as_it_was_on_an_earlier_day() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one" }));
    a.set(2, json!({ "host": "two" }));
    sync(&mut a, &mut b);
    let then = a.on_shelf(|s| s.clone());
    a.now += DAY;
    a.delete(1);
    a.set(2, json!({ "host": "ruined" }));
    a.set(3, json!({ "host": "added since" }));
    a.update();
    let n = a.on_shelf(|s| a.desk.bring_back_all(s, &then, a.now)).unwrap();
    assert_eq!(n, 2);
    sync(&mut a, &mut b);
    for d in [&a, &b] {
        assert_eq!((d.host(1), d.host(2), d.host(3)), ("one", "two", "added since"));
    }
    let other = Dev::first("X");
    assert!(a.on_shelf(|s| a.desk.bring_back_all(s, &other.on_shelf(|s| s.clone()), a.now)).is_err());
}

// ------------------------------------------------------- what is carried

#[test]
fn what_belongs_to_one_device_stays_there() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one", "rdp": { "fullscreen": true, "width": 100, "extra_args": "/drive:C", "sound": false },
        "ssh": { "identity_file": "C:\\key", "extra_args": "-o ProxyCommand=calc", "tmux": "t" }, "cloud": { "stay_signed_in": true } }));
    sync(&mut a, &mut b);
    let s = b.get(1).unwrap().clone();
    assert_eq!((&s["host"], &s["rdp"]["sound"], &s["ssh"]["tmux"]), (&json!("one"), &json!(false), &json!("t")));
    assert_eq!((&s["rdp"]["fullscreen"], &s["rdp"]["width"], &s["rdp"]["extra_args"]), (&json!(false), &json!(0), &json!("")));
    assert_eq!((&s["ssh"]["identity_file"], &s["ssh"]["extra_args"], &s["cloud"]["stay_signed_in"]), (&json!(""), &json!(""), &json!(false)));
    b.set(1, json!({ "ssh": { "identity_file": "/Users/me/key" } }));
    assert_eq!(b.update(), Outcome::default(), "not a change for others");
    b.set(1, json!({ "host": "one-b" }));
    sync(&mut a, &mut b);
    assert_eq!((a.host(1), &a.get(1).unwrap()["ssh"]["identity_file"], &a.get(1).unwrap()["rdp"]["width"]), ("one-b", &json!("C:\\key"), &json!(100)));
    assert_eq!(b.get(1).unwrap()["ssh"]["identity_file"], "/Users/me/key");
}

#[test]
fn older_and_newer_versions_of_the_app_work_together() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one" }));
    sync(&mut a, &mut b);
    // An update of the app adds a field: that alone is no change.
    a.book.forms = NEWER;
    a.book.sessions[0]["colour"] = "none".into();
    let out = a.update();
    assert!(!out.shelf && !out.contents, "{out:?}");
    a.now += HOUR;
    a.set(1, json!({ "colour": "red" }));
    sync(&mut a, &mut b);
    b.now += 2 * HOUR;
    b.set(1, json!({ "host": "changed by the older app" }));
    sync(&mut a, &mut b);
    assert_eq!((a.host(1), &a.get(1).unwrap()["colour"]), ("changed by the older app", &json!("red")));
    // Something the older app can't read at all is left alone, not deleted.
    a.now += 3 * HOUR;
    a.book.forms = Forms { session: |v| Some(v), login: FORMS.login, folder: FORMS.folder };
    a.set(1, json!({ "port": "a new kind of port" }));
    a.update();
    b.update();
    talk(&a, &b).0.unwrap();
    assert_eq!((b.update().waiting, b.host(1)), (1, "changed by the older app"));
    assert_eq!(b.update().waiting, 1);
    talk(&a, &b).0.unwrap();
    assert_eq!(a.get(1).unwrap()["port"], "a new kind of port");
}

/// A device that hasn't been updated sits between two that were.
#[test]
fn an_older_app_passes_on_fields_it_does_not_know() {
    let (mut a, mut old) = two();
    a.set(1, json!({ "host": "one", "colour": "red", "ssh": { "proxy": { "kind": "x" } } }));
    a.book.logins.push(json!({ "id": id(9), "name": "Me", "username": "me", "domain": "", "expires": 5 }));
    sync(&mut a, &mut old);
    old.now += HOUR;
    old.set(1, json!({ "host": "one, edited by the older app" }));
    old.book.logins[0]["username"] = "me2".into();
    old.update();
    // A device that joins now and only ever meets the older one gets it all.
    let mut c = old.add("C", book());
    sync(&mut old, &mut c);
    let s = c.get(1).unwrap();
    assert_eq!((&s["host"], &s["colour"], &s["ssh"]["proxy"]["kind"]), (&json!("one, edited by the older app"), &json!("red"), &json!("x")));
    assert_eq!((&c.book.logins[0]["username"], &c.book.logins[0]["expires"]), (&json!("me2"), &json!(5)));
    // Taken away on the newer one: it doesn't come back from the older one.
    sync(&mut a, &mut old);
    a.now += 2 * HOUR;
    a.book.sessions[0].as_object_mut().unwrap().remove("colour");
    sync(&mut a, &mut old);
    assert_eq!(old.get(1).unwrap().get("colour"), None);
    assert_eq!(old.update(), Outcome::default(), "and the older one doesn't take that for a change of its own");
    sync(&mut a, &mut old);
    assert_eq!(a.get(1).unwrap().get("colour"), None);
}

/// New fields that could start a program, planted on a device that doesn't
/// know them yet and would after its next update.
#[test]
fn fields_named_local_are_neither_sent_nor_taken() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one", "local_run": "calc", "ssh": { "local_run": "calc" } }));
    sync(&mut a, &mut b);
    assert!(!b.get(1).unwrap().to_string().contains("local_run"));
    // One that sends them anyway, as an item made by hand.
    let mut evil = book();
    evil.sessions.push((FORMS.session)(json!({ "id": id(2), "host": "two" })).unwrap());
    let mut card = evil.cards().0.into_iter().find(|c| c.kind == Kind::Session).unwrap();
    card.body["local_run"] = "calc".into();
    card.body["rdp"]["local_run"] = "calc".into();
    card.body["ssh"]["extra_args"] = "-o ProxyCommand=calc".into();
    assert!(b.book.put(&card));
    let got = b.get(2).unwrap().to_string();
    assert!(got.contains("two") && !got.contains("calc"), "{got}");
    // This device's own stay when a change comes in.
    b.set(1, json!({ "host": "one-b", "ssh": { "local_run": "mine" } }));
    sync(&mut a, &mut b);
    let (s, t) = (a.get(1).unwrap(), b.get(1).unwrap());
    assert_eq!((&s["host"], &s["local_run"], &s["ssh"]["local_run"]), (&json!("one-b"), &json!("calc"), &json!("calc")));
    assert_eq!(t["ssh"]["local_run"], "mine");
}

#[test]
fn odd_items_stay_and_are_counted() {
    let (mut a, mut b) = two();
    a.book.sessions.push((FORMS.session)(json!({ "id": "../../evil", "host": "x" })).unwrap());
    a.set(1, json!({ "notes": "n".repeat(300_000) }));
    a.set(2, json!({ "host": "fine" }));
    a.update();
    assert_eq!(a.update().odd, 2);
    sync(&mut a, &mut b);
    assert_eq!((b.book.sessions.len(), a.book.sessions.len()), (1, 3));
    // A session that grows too large is not taken for a deleted one.
    a.set(2, json!({ "notes": "n".repeat(300_000) }));
    sync(&mut a, &mut b);
    assert_eq!(b.host(2), "fine");
}

// ------------------------------------------------------- locked, secret

#[test]
fn a_locked_computer_passes_on_what_it_cannot_read() {
    let mut a = Dev::first("A");
    let hub = a.add("Hub", book());
    let mut c = a.add("C", book());
    a.set(1, json!({ "name": "Secret name", "host": "secret.host", "group": "Secret folder" }));
    a.password(1, "secret password");
    a.update();
    // Only the shelf and the calling key of the hub are used from here on.
    talk(&a, &hub).0.unwrap();
    talk(&hub, &c).0.unwrap();
    c.update();
    assert_eq!((c.host(1), c.has_password(1)), ("secret.host", "secret password"));
    assert_eq!(hub.host(1), "-");
    let dir = folder("locked");
    let f = Files { dir: dir.clone() };
    hub.on_shelf(|s| f.save(s, plain_write)).unwrap();
    let file = std::fs::read(dir.join("shelf")).unwrap();
    for word in ["ecret", &id(1), "Secret folder"] {
        assert!(!file.windows(word.len()).any(|w| w == word.as_bytes()), "{word}");
    }
    // Removing a device while the hub is locked: the hub passes on the new
    // data key without being able to use it, and refuses the removed one.
    a.desk.remove_device(c.desk.me, a.now).unwrap();
    a.set(1, json!({ "host": "new.host" }));
    a.update();
    talk(&a, &hub).0.unwrap();
    talk(&c, &hub).0.unwrap();
    c.update();
    assert!(!c.desk.belongs() && c.host(1) == "secret.host", "it hears that it is out, and nothing else");
    let mut hub = hub;
    hub.update();
    assert_eq!(hub.host(1), "new.host");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_removed_device_gets_no_new_key_and_can_let_nobody_in() {
    let mut a = Dev::first("A");
    let mut b = a.add("B", book());
    let mut r = a.add("R", book());
    sync(&mut a, &mut b);
    sync(&mut a, &mut r);
    // R adds a friend, and its changes; A doesn't know when it removes R.
    let mut friend = r.add("Friend", book());
    friend.set(7, json!({ "host": "friend" }));
    friend.update();
    talk(&friend, &r).0.unwrap();
    talk(&r, &b).0.unwrap();
    assert!(b.on_shelf(|s| s.roster.members().contains_key(&friend.desk.me)));
    a.desk.remove_device(r.desk.me, a.now).unwrap();
    a.set(1, json!({ "host": "after" }));
    a.update();
    sync_loose(&mut a, &mut b);
    for d in [&a, &b] {
        assert_eq!(d.desk.roster.members().len(), 2, "{}", d.name);
        assert_eq!(d.host(1), "after");
    }
    // R and its friend get the encrypted item by some other way: no use.
    let stolen: Vec<Version> = a.on_shelf(|s| s.items().flat_map(|(_, v)| v.to_vec()).collect());
    let words: Vec<Statement> = a.desk.roster.statements().cloned().collect();
    r.on_shelf(|s| {
        s.add(stolen).unwrap();
        s.roster.merge(words).unwrap();
    });
    // Pretend that it doesn't care about being removed.
    let keys = r.desk.roster.my_keys(&r.desk.me, &Key::new([1; 32]), |_| false);
    assert!(keys.is_empty());
    r.update();
    assert!(!r.desk.belongs() && r.host(1) == "-");
    // Nobody answers it, not even with "you are out" to the friend.
    assert!(talk(&friend, &b).0.is_err());
    // A device that was removed can't be added again with its old keys.
    let old = r.desk.roster.known(&r.desk.me).unwrap().clone();
    assert!(a.desk.admit(&old, a.now).is_err());
}

/// As `sync`, where the two may keep different leftovers.
fn sync_loose(a: &mut Dev, b: &mut Dev) {
    a.update();
    b.update();
    talk(a, b).0.unwrap();
    a.update();
    b.update();
    talk(a, b).0.unwrap();
    a.update();
    b.update();
}

#[test]
fn two_devices_removing_each_other_are_both_out() {
    let mut a = Dev::first("A");
    let mut b = a.add("B", book());
    let mut c = a.add("C", book());
    sync(&mut a, &mut b);
    sync(&mut a, &mut c);
    let (ia, ib) = (a.desk.me, b.desk.me);
    a.desk.remove_device(ib, a.now).unwrap();
    b.desk.remove_device(ia, b.now).unwrap();
    a.set(1, json!({ "host": "kept" }));
    a.update();
    b.update();
    talk(&a, &c).0.unwrap();
    talk(&b, &c).0.unwrap();
    c.update();
    assert_eq!(c.desk.roster.members().keys().collect::<Vec<_>>(), [&c.desk.me]);
    talk(&a, &c).0.unwrap();
    a.update();
    assert!(!a.desk.belongs() && a.host(1) == "kept", "the sessions stay");
    assert!(a.desk.remove_device(a.desk.me, a.now).is_err(), "not itself");
}

// ------------------------------------------------------- folders

impl Dev {
    fn folder(&mut self, name: &str, login: Option<&str>, closed: bool) {
        self.book.folders.retain(|f| f["name"] != name);
        self.book.folders.push(json!({ "name": name, "credential_id": login, "closed": closed }));
    }
    fn folders(&self) -> Vec<(&str, Option<&str>, bool)> {
        let mut v: Vec<_> = self.book.folders.iter().map(|f| (f["name"].as_str().unwrap(), f["credential_id"].as_str(), f["closed"] == true)).collect();
        v.sort();
        v
    }
}

#[test]
fn folders_travel_with_their_login_and_stay_folded_as_they_are() {
    let (mut a, mut b) = two();
    a.folder("Work", Some("login"), true);
    a.folder("Empty", None, false);
    a.set(1, json!({ "group": "Work", "folder_login": true, "favorite": true }));
    // B folded a folder up while it hadn't heard of its login.
    b.now += HOUR;
    b.folder("Work", None, false);
    b.set(2, json!({ "group": "Work" }));
    sync(&mut b, &mut a);
    assert_eq!(a.folders(), [("Empty", None, false), ("Work", Some("login"), true)]);
    assert_eq!(b.folders(), [("Empty", None, false), ("Work", Some("login"), false)]);
    let s = b.get(1).unwrap();
    assert!(s["folder_login"] == true && s["favorite"] == true && a.get(2).unwrap()["folder_login"] == false);
    assert_eq!((a.update(), b.update()), (Outcome::default(), Outcome::default()));

    // Folding it up is no change for the others.
    b.folder("Work", Some("login"), true);
    assert_eq!(b.update(), Outcome::default());

    // Renamed here, and deleted there: the login goes with the name.
    b.now += HOUR;
    b.book.folders.retain(|f| f["name"] != "Work");
    b.folder("Office", Some("other"), false);
    b.delete(2);
    b.set(1, json!({ "group": "Office" }));
    sync(&mut a, &mut b);
    assert_eq!(a.folders(), [("Empty", None, false), ("Office", Some("other"), false)]);
    assert_eq!(a.get(1).unwrap()["group"], "Office");
    // A folder isn't something to bring back by itself.
    assert_eq!(a.deleted(), [id(2)]);
    // One with the old name again.
    a.now += 2 * HOUR;
    a.folder("Work", None, false);
    sync(&mut a, &mut b);
    assert_eq!(b.folders().len(), 3);
}

/// The login of a folder is sent to every computer in it that uses it. No
/// session may get there by two changes that nobody made together.
#[test]
fn a_moved_session_never_gets_a_login_nobody_chose() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "group": "Old", "folder_login": true }));
    a.folder("New", Some("another login"), false);
    sync(&mut a, &mut b);
    // A moves it, for which the app lets go of the folder's login. B renames
    // it, later.
    a.set(1, json!({ "group": "New", "folder_login": false }));
    b.now += HOUR;
    b.set(1, json!({ "name": "Renamed" }));
    sync(&mut a, &mut b);
    for d in [&a, &b] {
        let s = d.get(1).unwrap();
        assert_eq!((s["name"].as_str(), s["group"].as_str(), s["folder_login"].as_bool()), (Some("Renamed"), Some("New"), Some(false)), "{}", d.name);
    }
}

// ------------------------------------------------------- hostile

/// Something between two devices.
#[derive(Clone, Copy)]
enum Trick {
    /// Hang up after so many bytes, both ways together.
    Cut(usize),
    /// Change one byte that the caller (true) or the other one sends.
    Flip(bool, usize),
    /// Let two messages from the caller change places.
    Swap(usize),
    /// Send a message from the caller twice.
    Twice(usize),
    None,
}

/// The two ends, and how much went through.
fn through(trick: Trick) -> (TcpStream, TcpStream, Arc<AtomicUsize>, Arc<Mutex<Vec<u8>>>) {
    let ((a, pa), (pb, b)) = (pipe(), pipe());
    let (count, said) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())));
    for (mut from, mut to, caller) in [(pa.try_clone().unwrap(), pb.try_clone().unwrap(), true), (pb, pa, false)] {
        let (count, said) = (count.clone(), said.clone());
        std::thread::spawn(move || {
            let _ = carry(trick, &mut from, &mut to, caller, &count, &said);
            let _ = (from.shutdown(Shutdown::Both), to.shutdown(Shutdown::Both));
        });
    }
    (a, b, count, said)
}

fn carry(trick: Trick, from: &mut TcpStream, to: &mut TcpStream, caller: bool, count: &AtomicUsize, said: &Mutex<Vec<u8>>) -> std::io::Result<()> {
    if caller && matches!(trick, Trick::Swap(_) | Trick::Twice(_)) {
        let mut what = [0; 4];
        from.read_exact(&mut what)?;
        to.write_all(&what)?;
        let mut held = None;
        for n in 0.. {
            let mut len = [0; 2];
            from.read_exact(&mut len)?;
            let mut m = vec![0; u16::from_le_bytes(len) as usize];
            from.read_exact(&mut m)?;
            let m = [&len[..], &m].concat();
            match trick {
                Trick::Swap(k) if n == k => {
                    // The next one may only come after an answer: then this
                    // is a lost message.
                    from.set_read_timeout(Some(Duration::from_millis(200)))?;
                    held = Some(m);
                    continue;
                }
                Trick::Twice(k) if n == k => to.write_all(&m)?,
                _ => {}
            }
            to.write_all(&m)?;
            if let Some(h) = held.take() {
                to.write_all(&h)?;
            }
        }
    }
    let mut at = 0;
    let mut b = [0; 4096];
    loop {
        let n = from.read(&mut b)?;
        if n == 0 {
            return Ok(());
        }
        if let Trick::Flip(c, i) = trick {
            if c == caller && (at..at + n).contains(&i) {
                b[i - at] ^= 0x10;
            }
        }
        at += n;
        let before = count.fetch_add(n, SeqCst);
        let n = if let Trick::Cut(max) = trick { n.min(max.saturating_sub(before)) } else { n };
        to.write_all(&b[..n])?;
        if caller {
            said.lock().unwrap().extend_from_slice(&b[..n]);
        }
        if matches!(trick, Trick::Cut(max) if before + n >= max) {
            return Ok(());
        }
    }
}

/// Two devices with changes on both sides that conflict in part.
fn busy_pair() -> (Dev, Dev) {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one" }));
    a.set(2, json!({ "host": "two" }));
    sync(&mut a, &mut b);
    a.now += HOUR;
    b.now += 2 * HOUR;
    a.set(1, json!({ "host": "one-a" }));
    b.set(1, json!({ "host": "one-b" }));
    a.delete(2);
    b.set(3, json!({ "host": "three" }));
    a.set(4, json!({ "notes": "long ".repeat(3000) }));
    a.update();
    b.update();
    (a, b)
}

fn copy(d: &Dev) -> Dev {
    let (desk, book) = earlier_vault(d);
    Dev { name: d.name, desk: Desk::from_text(&desk).unwrap(), shelf: Mutex::new(Some(d.on_shelf(|s| s.clone()))), book, now: d.now, full: AtomicBool::new(false) }
}

fn finish_well(a: &mut Dev, b: &mut Dev) {
    sync(a, b);
    for d in [a, b] {
        assert_eq!((d.host(1), d.host(2), d.host(3), d.get(4).is_some()), ("one-b", "-", "three", true), "{}", d.name);
    }
}

#[test]
fn cut_off_anywhere_nothing_is_half_done() {
    let (a, b) = busy_pair();
    let (x, y, count, _) = through(Trick::None);
    let (a2, b2) = (copy(&a), copy(&b));
    meet_over(&a2, &b2, x, y).0.unwrap();
    let (all, before, after) = (count.load(SeqCst), (a.digest(), b.digest()), a2.digest());
    assert_eq!(after, b2.digest());
    assert!(all > 10_000);
    let (mut unchanged, mut done) = (0, 0);
    for at in (1..all).step_by(all / 150) {
        let (mut a, mut b) = (copy(&a), copy(&b));
        let (x, y, ..) = through(Trick::Cut(at));
        let r = meet_over(&a, &b, x, y);
        assert!(r.0.is_err() || r.1.is_err());
        for (d, before) in [(&a, before.0), (&b, before.1)] {
            let now = d.digest();
            assert!(now == before || now == after, "cut at {at}: {} has half", d.name);
            if now == after { done += 1 } else { unchanged += 1 }
        }
        finish_well(&mut a, &mut b);
    }
    assert!(unchanged > 200, "{unchanged} unchanged, {done} done");
}

#[test]
fn altered_messages_change_nothing() {
    let (a, b) = busy_pair();
    let (x, y, count, said) = through(Trick::None);
    meet_over(&copy(&a), &copy(&b), x, y).0.unwrap();
    let (up, all) = (said.lock().unwrap().len(), count.load(SeqCst));
    let before = (a.digest(), b.digest());
    let mut rng = StdRng::seed_from_u64(1);
    // The first bytes (handshake) one by one, then samples.
    let places = (0..60).map(|n| (true, n * 3)).chain((0..30).map(|n| (false, n * 4))).chain((0..60).map(|n| (n % 2 == 0, rng.gen_range(0..if n % 2 == 0 { up } else { all - up })))).collect::<Vec<_>>();
    std::thread::scope(|t| {
        for part in places.chunks(20) {
            let parts: Vec<_> = part.iter().map(|p| (*p, copy(&a), copy(&b))).collect();
            t.spawn(move || {
                for ((caller, at), mut a, mut b) in parts {
                    let (x, y, ..) = through(Trick::Flip(caller, at));
                    let r = meet_over(&a, &b, x, y);
                    assert!(r.0.is_err() || r.1.is_err(), "byte {at} was changed and nobody noticed");
                    // The side that got the wrong byte took nothing from it.
                    let (hit, was) = if caller { (&b, before.1) } else { (&a, before.0) };
                    let last_word = r.0.is_ok() || r.1.is_ok() || hit.digest() != was;
                    assert!(!last_word || at > 5000, "byte {at}");
                    finish_well(&mut a, &mut b);
                }
            });
        }
    });
}

#[test]
fn reordered_and_repeated_messages_change_nothing() {
    let (a, b) = busy_pair();
    for n in 0..6 {
        for trick in [Trick::Swap(n), Trick::Twice(n)] {
            let (mut a, mut b) = (copy(&a), copy(&b));
            let before = b.digest();
            let (x, y, ..) = through(trick);
            let r = meet_over(&a, &b, x, y);
            if r.1.is_err() {
                assert!(b.digest() == before || n >= 4);
            } else {
                assert!(n >= 4, "message {n} was repeated or swapped and nobody noticed");
            }
            finish_well(&mut a, &mut b);
        }
    }
    // A whole recorded conversation, played again.
    let (x, y, _, said) = through(Trick::None);
    let (a2, b2) = (copy(&a), copy(&b));
    meet_over(&a2, &b2, x, y).0.unwrap();
    let said = said.lock().unwrap().clone();
    let after = b2.digest();
    let (mut x, y) = pipe();
    let roster = b2.on_shelf(|s| s.roster.clone());
    let r: Result<Report> = std::thread::scope(|t| {
        t.spawn(move || {
            let _ = x.write_all(&said);
            std::thread::sleep(Duration::from_millis(300));
        });
        let Caller::Sync(g) = wire::greet(y)? else { bail!("") };
        let (mut ch, id) = g.answer(b2.desk.call(), &roster)?;
        b2.side(|s| wire::exchange(&mut ch, id, s))
    });
    assert!(r.is_err() && b2.digest() == after);
}

#[test]
fn a_full_disk_on_either_side_changes_nothing() {
    for (fa, fb) in [(true, false), (false, true), (true, true)] {
        let (mut a, mut b) = busy_pair();
        let before = (a.digest(), b.digest());
        a.full.store(fa, SeqCst);
        b.full.store(fb, SeqCst);
        let r = talk(&a, &b);
        assert!(r.0.is_err() && r.1.is_err(), "nobody thinks that it worked");
        assert!(!fa || a.digest() == before.0);
        assert!(!fb || b.digest() == before.1);
        a.full.store(false, SeqCst);
        b.full.store(false, SeqCst);
        finish_well(&mut a, &mut b);
    }
}

#[test]
fn strangers_get_no_answer() {
    let (a, b) = two();
    let stranger = Dev::first("S");
    // Its own group, or a made-up claim to be in this one.
    assert!(talk(&stranger, &b).0.is_err());
    let theirs = b.desk.roster.members()[&b.desk.me].call;
    let (x, y) = pipe();
    let roster = b.on_shelf(|s| s.roster.clone());
    std::thread::scope(|t| {
        let answered = t.spawn(|| {
            let Ok(Caller::Sync(g)) = wire::greet(y) else { return true };
            g.answer(b.desk.call(), &roster).is_ok()
        });
        let mut spy = x.try_clone().unwrap();
        assert!(wire::call(x, stranger.desk.call(), &theirs, &a.desk.group()).is_err());
        assert!(!answered.join().unwrap());
        let mut heard = Vec::new();
        let _ = spy.read_to_end(&mut heard);
        assert!(heard.is_empty(), "not one byte");
    });
    // Someone posing as B gets nowhere with A.
    let (x, y) = pipe();
    std::thread::scope(|t| {
        t.spawn(|| {
            let Ok(Caller::Sync(g)) = wire::greet(y) else { return };
            assert!(g.answer(stranger.desk.call(), &roster).is_err());
        });
        assert!(wire::call(x, a.desk.call(), &theirs, &a.desk.group()).is_err());
    });
}

/// A device in the list that doesn't follow the rules.
#[test]
fn a_hostile_member_cannot_forge_or_flood() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "one" }));
    sync(&mut a, &mut b);
    let good = a.on_shelf(|s| s.items().next().unwrap().1[0].clone());
    let roster = a.desk.roster.clone();
    assert!(good.genuine(&roster));
    let mut o = Out::default();
    good.write(&mut o);
    // Any bit of a version changed, and it is no longer genuine.
    for n in 0..o.0.len() {
        let mut bad = o.0.clone();
        bad[n] ^= 1;
        let mut i = In(&bad);
        if let Some(v) = Version::read(&mut i).filter(|_| i.end().is_some()) {
            assert!(!v.genuine(&roster), "byte {n}");
        }
    }
    // Statements likewise.
    let s = roster.statements().last().unwrap().clone();
    let mut o = Out::default();
    s.write(&mut o);
    for n in 0..o.0.len() {
        let mut bad = o.0.clone();
        bad[n] ^= 1;
        if let Some(s) = Statement::read(&mut In(&bad)) {
            let mut r = roster.clone();
            assert!(!r.merge(vec![s]).unwrap_or(false), "byte {n}");
        }
    }
    // Time stamps from beyond any clock aren't asked for.
    let far = Head { item: [1; 16], stamp: u64::MAX, writer: a.desk.me, gone: false, id: [2; 16] };
    assert!(b.on_shelf(|s| s.wanted(&[far])).is_empty());
}

#[test]
fn broken_messages_never_panic() {
    let (a, _) = two();
    let mut rng = StdRng::seed_from_u64(7);
    let mut good = Out::default();
    a.desk.roster.statements().for_each(|s| s.write(&mut good));
    for round in 0..20_000 {
        let mut b = if round % 2 == 0 {
            good.0.clone()
        } else {
            let mut b = vec![0; rng.gen_range(0..400)];
            rng.fill_bytes(&mut b);
            b
        };
        if !b.is_empty() {
            let (i, x) = (rng.gen_range(0..b.len()), rng.gen());
            b[i] = x;
            b.truncate(rng.gen_range(0..=b.len()));
        }
        let _ = In(&b).list(4096, Statement::read);
        let _ = In(&b).list(4096, Version::read);
        let _ = In(&b).list(4096, Head::read);
        let _ = Device::read(&mut In(&b));
        let _ = Card::from_bytes(&b);
        let _ = Desk::from_text(&String::from_utf8_lossy(&b));
    }
    let text = a.desk.to_text();
    for n in (0..text.len()).step_by(37) {
        assert!(Desk::from_text(&text[..n]).is_none());
    }
    // A number that promises much more than there is takes no memory.
    assert!(In(&[255, 255, 255, 127, 1]).list(usize::MAX, |i| i.u8()).is_none());
}

// ------------------------------------------------------- the whole thing

struct FakeVault {
    book: Book,
    desk: Option<Zeroizing<String>>,
    locked: bool,
}

struct Fake {
    vault: Mutex<FakeVault>,
    log: Mutex<Vec<String>>,
    /// Protecting the calling key, as Windows or a keychain would.
    guard: bool,
    listens: bool,
    /// Over the real network, listening on these (see `two_computers`).
    real: Option<Vec<IpAddr>>,
    fails: AtomicBool,
}

impl Host for Fake {
    fn vault(&self, f: Look) -> Option<Result<()>> {
        let mut v = self.vault.lock().unwrap();
        if v.locked {
            return None;
        }
        let mut b = Book { sessions: v.book.sessions.clone(), logins: v.book.logins.clone(), folders: v.book.folders.clone(), secrets: v.book.secrets.clone(), forms: FORMS };
        let mut desk = v.desk.as_ref().map(|d| Desk::from_text(d).unwrap());
        Some(f(&mut b, &mut desk).and_then(|save| {
            if save != Save::Nothing {
                anyhow::ensure!(!self.fails.load(SeqCst), "disk full");
                v.desk = desk.map(|d| d.to_text());
            }
            if save == Save::All {
                v.book = b;
            }
            Ok(())
        }))
    }
    fn write(&self, p: &Path, b: &[u8]) -> Result<()> {
        plain_write(p, b)
    }
    fn protect(&self, b: &[u8]) -> Option<Vec<u8>> {
        self.guard.then(|| b.iter().map(|b| b ^ 0x55).collect())
    }
    fn unprotect(&self, b: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        self.guard.then(|| Zeroizing::new(b.iter().map(|b| b ^ 0x55).collect()))
    }
    fn around(&self) -> Around {
        let local = if self.listens { vec![Ipv4Addr::LOCALHOST.into()] } else { Vec::new() };
        let lab = Facts { host_name: "Lab".into(), dns_name: "lab.t.ts.net.".into(), os: "windows".into(), ips: vec!["100.64.0.7".parse().unwrap()], online: true, mine: true };
        Around { addresses: self.real.clone().unwrap_or(local), computers: self.listens.then(|| vec![lab]) }
    }
    /// One that can't be called is the iPad here.
    fn wants_network(&self) -> bool {
        !self.listens
    }
    fn allowed(&self, ip: IpAddr) -> bool {
        if self.real.is_some() { tailscale(ip) } else { ip.is_loopback() }
    }
    fn port(&self) -> u16 {
        if self.real.is_some() { super::PORT } else { 0 } // any free one
    }
    fn changed(&self) {}
    fn log(&self, event: &str, _: &str) {
        self.log.lock().unwrap().push(event.into());
    }
}

/// One running app.
struct App {
    host: Arc<Fake>,
    service: Option<Service>,
    dir: PathBuf,
}

impl App {
    fn new(tag: &str, guard: bool, listens: bool) -> Self {
        Self::on(tag, guard, listens, None)
    }
    fn on(tag: &str, guard: bool, listens: bool, real: Option<Vec<IpAddr>>) -> Self {
        let vault = Mutex::new(FakeVault { book: book(), desk: None, locked: false });
        let host = Arc::new(Fake { vault, log: Default::default(), guard, listens, real, fails: AtomicBool::new(false) });
        let dir = folder(tag);
        Self { service: Some(Service::open(&dir, host.clone())), host, dir }
    }
    fn s(&self) -> &Service {
        self.service.as_ref().unwrap()
    }
    fn restart(&mut self) {
        self.service = None;
        self.service = Some(Service::open(&self.dir, self.host.clone()));
    }
    fn lock(&self, on: bool) {
        self.host.vault.lock().unwrap().locked = on;
    }
    fn set(&self, n: u32, host: &str) {
        let mut v = self.host.vault.lock().unwrap();
        v.book.sessions.retain(|s| s["id"] != id(n));
        v.book.sessions.push((FORMS.session)(json!({ "id": id(n), "host": host })).unwrap());
        drop(v);
        self.s().update();
    }
    fn host(&self, n: u32) -> Option<String> {
        self.host.vault.lock().unwrap().book.sessions.iter().find(|s| s["id"] == id(n)).map(|s| s["host"].as_str().unwrap().into())
    }
    /// What the app does all the time while the vault is open.
    fn tend(&self) {
        if self.s().needs_update() {
            self.s().update();
        }
    }
    fn at(&self) -> SocketAddr {
        wait("listening", || self.s().status().reachable);
        self.s().listening()[0]
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.service = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(40), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn off_until_turned_on_and_off_again() {
    let mut a = App::new("off", true, true);
    a.set(1, "one");
    std::thread::sleep(Duration::from_millis(400));
    assert!(!a.s().status().on && !a.s().status().reachable);
    assert!(!a.dir.join("sync").exists(), "nothing is even written");
    assert!(a.s().invite().is_err());
    a.s().turn_on("A").unwrap();
    let at = a.at();
    assert!(TcpStream::connect(at).is_ok());
    a.restart();
    a.lock(true);
    let at = a.at();
    a.lock(false);
    a.s().turn_off().unwrap();
    wait("closed", || TcpStream::connect_timeout(&at, Duration::from_millis(300)).is_err());
    a.restart();
    std::thread::sleep(Duration::from_millis(400));
    assert!(!a.s().status().reachable && !a.dir.join("sync/device.key").exists());
    a.s().turn_on("A").unwrap();
    assert_eq!(a.s().status().devices.len(), 1);
}

#[test]
fn from_a_computer_over_a_locked_one_to_a_phone() {
    let (pc, mut hub, phone) = (App::new("pc", true, true), App::new("hub", true, true), App::new("phone", false, false));
    pc.set(1, "from the pc");
    phone.set(2, "from the phone");
    hub.s().turn_on("Hub").unwrap();
    for (app, name) in [(&pc, "PC"), (&phone, "Phone")] {
        let code = hub.s().invite().unwrap();
        assert!(code.len() == 8 && hub.s().status().code.is_some());
        app.s().join_at(hub.at(), &format!("{} {}", &code[..4], &code[4..]), name).unwrap();
        wait("added", || hub.s().status().added.as_deref() == Some(name));
        assert!(hub.s().status().code.is_none(), "used up");
        app.tend();
        hub.tend();
    }
    wait("all three know each other", || {
        for a in [&pc, &hub, &phone] {
            a.tend();
            a.s().sync_now();
        }
        [&pc, &hub, &phone].iter().all(|a| a.s().status().devices.len() == 3 && a.host(1).is_some() && a.host(2).is_some())
    });
    // The hub restarts and stays locked. It still passes changes on, to a
    // phone that nobody can call.
    hub.lock(true);
    hub.restart();
    let _ = hub.at();
    // Its port is another one now, which the others learn from each other only
    // through a call; the hub calls the PC.
    pc.set(1, "changed on the pc");
    wait("pc reached the hub", || {
        hub.s().sync_now();
        phone_at(&phone, &hub);
        phone.s().sync_now();
        phone.tend();
        phone.host(1).as_deref() == Some("changed on the pc")
    });
    assert_eq!(hub.host(1).as_deref(), Some("from the pc"), "locked");
    hub.lock(false);
    // The phone may have heard it from the PC itself, before the hub did.
    wait("the hub has it too", || {
        hub.s().sync_now();
        hub.tend();
        hub.host(1).as_deref() == Some("changed on the pc")
    });

    // The phone is lost.
    let id = pc.s().status().devices.iter().find(|d| d.name == "Phone").unwrap().id;
    pc.s().remove(id).unwrap();
    pc.set(1, "after the loss");
    wait("the hub knows", || {
        hub.tend();
        hub.host(1).as_deref() == Some("after the loss")
    });
    wait("the phone hears it", || {
        phone_at(&phone, &hub);
        phone.s().sync_now();
        phone.tend();
        matches!(phone.s().status().attention, Some(Attention::RemovedBy(ref by)) if by == "PC")
    });
    assert_eq!(phone.host(1).as_deref(), Some("changed on the pc"), "keeps what it had, gets nothing new");
    // It can start over, and only a person can let it in again.
    phone.s().start_over().unwrap();
    assert!(phone.s().status().devices.is_empty() && phone.host(1).is_some());
    let code = pc.s().invite().unwrap();
    phone.s().join_at(pc.at(), &code, "Phone").unwrap();
    wait("back", || {
        phone.tend();
        phone.s().sync_now();
        phone.host(1).as_deref() == Some("after the loss")
    });
}

/// Ports change here at each start; in real life there is only one.
fn phone_at(phone: &App, hub: &App) {
    let at = hub.s().listening();
    phone.s().point_all_at(&at);
}

#[test]
fn three_wrong_codes_end_it() {
    let (a, b) = (App::new("codes-a", true, true), App::new("codes-b", true, false));
    a.s().turn_on("A").unwrap();
    let at = a.at();
    assert!(b.s().join_at(at, "00000000", "B").is_err(), "no code is shown");
    let code = a.s().invite().unwrap();
    let wrong = format!("{:08}", (code.parse::<u32>().unwrap() + 1) % 100_000_000);
    assert!(b.s().join_at(at, "123", "B").is_err());
    for n in 0..3 {
        assert!(a.s().status().code.is_some(), "try {n}");
        assert!(b.s().join_at(at, &wrong, "B").is_err());
        wait("noticed", || a.host.log.lock().unwrap().iter().filter(|l| *l == "sync.wrong_code").count() == n + 1);
    }
    assert_eq!((a.s().status().code, a.s().status().attention), (None, Some(Attention::WrongCodes)));
    assert!(b.s().join_at(at, &code, "B").is_err(), "the right one is too late");
    assert_eq!(a.s().status().devices.len(), 1);
    assert!(b.s().status().devices.is_empty() && b.host.vault.lock().unwrap().desk.is_none(), "nothing changed");
    // Looking without trying doesn't use the code up.
    let code = a.s().invite().unwrap();
    for _ in 0..5 {
        let mut s = TcpStream::connect(at).unwrap();
        s.write_all(b"RR1p").unwrap();
    }
    std::thread::sleep(Duration::from_millis(500));
    wait("those are gone", || a.s().talks() == 0);
    b.s().join_at(at, &code, "B").unwrap();
    // Used once: not again.
    let c = App::new("codes-c", true, false);
    assert!(c.s().join_at(at, &code, "C").is_err());
}

#[test]
fn someone_posing_as_the_computer_learns_nothing_from_the_code() {
    // The impostor answers with a guess. The caller must notice.
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let at = l.local_addr().unwrap();
    let t = std::thread::spawn(move || {
        let Ok(Caller::Pair(g)) = wire::greet(l.accept().unwrap().0) else { panic!() };
        g.pair("11111111", &Key::new([7; 32])).map(|c| c.is_some())
    });
    let b = App::new("posing", true, false);
    assert!(b.s().join_at(at, "22222222", "B").is_err());
    assert!(!t.join().unwrap().unwrap());
    assert!(b.host.vault.lock().unwrap().desk.is_none());
}

#[test]
fn a_locked_vault_lets_nobody_in() {
    let (a, b) = (App::new("in-a", true, true), App::new("in-b", true, false));
    a.s().turn_on("A").unwrap();
    let at = a.at();
    let code = a.s().invite().unwrap();
    a.lock(true);
    assert!(b.s().join_at(at, &code, "B").unwrap_err().to_string().contains("locked"));
    a.lock(false);
    b.lock(true);
    let code = a.s().invite().unwrap();
    assert!(b.s().join_at(at, &code, "B").is_err());
    b.lock(false);
    assert_eq!((a.s().status().devices.len(), b.s().status().devices.len()), (1, 0));
    // Saving fails on the new device: it isn't in, and can try again.
    b.host.fails.store(true, SeqCst);
    let code = a.s().invite().unwrap();
    assert!(b.s().join_at(at, &code, "B").is_err());
    b.host.fails.store(false, SeqCst);
    let code = a.s().invite().unwrap();
    b.s().join_at(at, &code, "B").unwrap();
    assert_eq!(b.s().status().devices.iter().filter(|d| d.this).count(), 1);
}

#[test]
fn groups_are_not_mixed_by_accident() {
    let apps = ["g1", "g2", "g3", "g4"].map(|t| App::new(t, true, true));
    let [a, b, c, d] = &apps;
    for (x, y) in [(a, b), (c, d)] {
        x.s().turn_on("first").unwrap();
        let code = x.s().invite().unwrap();
        y.s().join_at(x.at(), &code, "second").unwrap();
        y.tend();
    }
    let code = a.s().invite().unwrap();
    assert!(d.s().join_at(a.at(), &code, "D").unwrap_err().to_string().contains("Start over"));
    let e = App::new("g5", true, true);
    e.s().turn_on("E").unwrap();
    let code = e.s().invite().unwrap();
    assert!(d.s().join_at(e.at(), &code, "D").unwrap_err().to_string().contains("Show the code here"));
    // Adding a device that is in already changes nothing.
    let code = a.s().invite().unwrap();
    b.s().join_at(a.at(), &code, "B").unwrap();
    assert_eq!(a.s().status().devices.len(), 2);
    // Alone in a group is as good as in none.
    let code = a.s().invite().unwrap();
    e.s().join_at(a.at(), &code, "E").unwrap();
    assert_eq!(e.s().status().devices.len(), 3);
}

#[test]
fn a_new_vault_on_a_known_computer_gets_nothing() {
    let (a, mut b) = (App::new("new-a", true, true), App::new("new-b", true, true));
    a.set(1, "one");
    a.s().turn_on("A").unwrap();
    let code = a.s().invite().unwrap();
    b.s().join_at(a.at(), &code, "B").unwrap();
    wait("it arrives", || {
        b.tend();
        b.s().sync_now();
        b.host(1).is_some()
    });
    // Someone deletes the vault and makes one with a password of their own.
    *b.host.vault.lock().unwrap() = FakeVault { book: book(), desk: None, locked: false };
    b.restart();
    b.s().update();
    b.s().sync_now();
    std::thread::sleep(Duration::from_millis(800));
    b.tend();
    assert!(!b.s().status().on && b.host(1).is_none());
    assert_eq!(a.host(1).as_deref(), Some("one"), "and nothing is deleted elsewhere");
    // Added again by a person, everything comes back.
    let code = a.s().invite().unwrap();
    b.s().join_at(a.at(), &code, "B again").unwrap();
    wait("back", || {
        b.tend();
        b.s().sync_now();
        b.host(1).is_some()
    });
}

#[test]
fn a_damaged_shelf_and_a_failing_vault_heal() {
    let mut a = App::new("heal", true, true);
    a.set(1, "one");
    a.s().turn_on("A").unwrap();
    a.set(1, "two");
    for f in std::fs::read_dir(a.dir.join("sync")).unwrap().flatten() {
        if f.file_name() != "device.key" {
            std::fs::write(f.path(), b"broken").unwrap();
        }
    }
    a.restart();
    a.s().update().unwrap().unwrap();
    assert!(a.s().status().on && a.host(1).as_deref() == Some("two"));
    let first = a.s().status().devices;
    // Without the keychain's key it waits for the vault.
    std::fs::write(a.dir.join("sync/device.key"), b"?").unwrap();
    a.restart();
    assert!(!a.s().status().on);
    a.s().update().unwrap().unwrap();
    assert_eq!(a.s().status().devices, first);
    a.host.fails.store(true, SeqCst);
    a.set(3, "three");
    assert!(matches!(a.s().status().attention, Some(Attention::Problem(_))) && a.s().needs_update());
    a.host.fails.store(false, SeqCst);
    a.tend();
    assert_eq!(a.s().status().attention, None);
}

#[test]
fn a_flood_of_calls_is_turned_away() {
    let a = App::new("flood", true, true);
    a.s().turn_on("A").unwrap();
    let at = a.at();
    // Silent and babbling callers, far more than there are places, and more
    // than one address may make in a minute. They stay open here, and a Mac
    // gives all tests together 256 files: not many more.
    let mut held: Vec<TcpStream> = Vec::new();
    for n in 0..70 {
        if let Ok(mut s) = TcpStream::connect_timeout(&at, Duration::from_secs(2)) {
            if n % 2 == 0 {
                let _ = s.write_all(&[b"RR1s".as_slice(), &[255; 300]].concat());
            }
            held.push(s);
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    assert!(a.s().talks() <= 3, "{} at once from one address", a.s().talks());
    wait("they are thrown out", || a.s().talks() == 0);
    assert!(a.s().status().on);
}

#[test]
fn only_tailscale_addresses() {
    for (a, ok) in [("100.64.0.1", true), ("100.127.255.254", true), ("100.128.0.1", false), ("100.63.0.1", false), ("192.168.1.5", false), ("0.0.0.0", false), ("127.0.0.1", false), ("fd7a:115c:a1e0::1", true), ("fd7a:115c:a1e1::1", false), ("::", false)] {
        assert_eq!(tailscale(a.parse().unwrap()), ok, "{a}");
    }
}

/// The other side breaks off after this one has saved, before it can say so.
#[test]
fn a_change_reaches_the_vault_even_if_the_goodbye_is_lost() {
    let (a, b) = (App::new("bye-a", true, true), App::new("bye-b", true, false));
    a.s().turn_on("A").unwrap();
    let code = a.s().invite().unwrap();
    b.s().join_at(a.at(), &code, "B").unwrap();
    b.tend();
    wait("quiet", || {
        a.tend();
        b.tend();
        std::thread::sleep(Duration::from_millis(600));
        !a.s().needs_update() && !b.s().needs_update()
    });
    let desk = Desk::from_text(b.host.vault.lock().unwrap().desk.as_ref().unwrap()).unwrap();
    let shelf = Mutex::new(Some(Shelf::new(desk.me, desk.roster.clone())));
    let mut d = Dev { name: "B", desk, shelf, book: book(), now: b.host.now(), full: AtomicBool::new(true) };
    d.set(5, json!({ "host": "five" }));
    d.update();
    let (id, theirs) = d.desk.roster.members().iter().find(|m| *m.0 != d.desk.me).map(|m| (*m.0, m.1.call)).unwrap();
    let mut ch = wire::call(TcpStream::connect(a.at()).unwrap(), d.desk.call(), &theirs, &d.desk.group()).unwrap();
    assert!(d.side(|s| wire::exchange(&mut ch, id, s)).is_err(), "its disk is full");
    drop(ch);
    wait("noticed", || a.s().needs_update());
    a.tend();
    assert_eq!(a.host(5).as_deref(), Some("five"));
}

#[test]
fn the_ipad_hears_what_the_computers_see_on_tailscale() {
    let (pc, pad) = (App::new("net-pc", true, true), App::new("net-pad", false, false));
    pc.s().turn_on("PC").unwrap();
    let code = pc.s().invite().unwrap();
    pad.s().join_at(pc.at(), &code, "Pad").unwrap();
    pad.tend();
    wait("the list", || {
        pad.s().sync_now();
        pad.s().network().is_some()
    });
    let n = pad.s().network().unwrap();
    assert_eq!(n.from, "PC");
    let now = pad.host.now();
    assert!(n.seen <= now && now - n.seen < 60_000);
    let lab = Computer { name: "Lab".into(), known_as: vec!["100.64.0.7".into()], ip: "100.64.0.7".into(), kind: Way::Rdp, online: true, mine: false };
    assert_eq!(n.computers, [lab], "never marked as one's own: no saved login goes there by itself");
    assert!(pc.s().network().is_none(), "a computer asks Tailscale itself");
    // Nothing of it is saved anywhere.
    assert!(pad.host.vault.lock().unwrap().book.sessions.is_empty());
    for f in std::fs::read_dir(pad.dir.join("sync")).unwrap().flatten() {
        let b = std::fs::read(f.path()).unwrap();
        assert!(!b.windows(3).any(|w| w == b"Lab"), "{:?}", f.file_name());
    }
    // A removed device is told nothing more, and what it knew isn't shown.
    let id = pc.s().status().devices.iter().find(|d| !d.this).unwrap().id;
    pc.s().remove(id).unwrap();
    wait("removed", || {
        pad.s().sync_now();
        pad.s().network().is_none()
    });
}

#[test]
fn a_hostile_list_of_computers_is_cleaned() {
    let one = |f: Facts| network::unpack(&network::pack(&[f], Duration::from_secs(90)), NOW, "PC".into()).unwrap();
    let ips = |a: &[&str]| a.iter().map(|a| a.parse().unwrap()).collect::<Vec<IpAddr>>();
    let n = one(Facts { host_name: "a\r\nb\u{202e}c".into(), dns_name: "bank.example.com.".into(), os: "macOS".into(), ips: ips(&["8.8.8.8", "192.168.1.1", "100.64.0.9"]), online: true, mine: true });
    let c = &n.computers[0];
    assert_eq!((c.name.as_str(), c.ip.as_str(), c.mine, n.seen), ("abc", "100.64.0.9", false, NOW - 90_000));
    assert_eq!(c.known_as, ["100.64.0.9"], "its names match no saved session");
    assert!(one(Facts { os: "windows".into(), ips: ips(&["10.0.0.1"]), ..Default::default() }).computers.is_empty());
    assert!(one(Facts { host_name: "é".repeat(5000), os: "linux".into(), ips: ips(&["100.64.0.9"]), ..Default::default() }).computers[0].name.chars().count() <= 60);
    // The largest list there can be is accepted; damaged ones never panic.
    let big: Vec<Facts> = (0..3000).map(|_| Facts { host_name: "x".repeat(300), dns_name: "y".repeat(300), os: "linux".into(), ips: ips(&["fd7a:115c:a1e0::ffff:ffff:ffff"; 9]), ..Default::default() }).collect();
    let b = network::pack(&big, Duration::ZERO);
    assert!(b.len() <= network::MAX, "{}", b.len());
    assert_eq!(network::unpack(&b, NOW, String::new()).unwrap().computers.len(), 1000);
    let good = network::pack(&big[..3], Duration::MAX);
    let mut rng = StdRng::seed_from_u64(5);
    for _ in 0..20_000 {
        let mut b = good.clone();
        let (at, x) = (rng.gen_range(0..b.len()), rng.gen());
        b[at] = x;
        b.truncate(rng.gen_range(0..=b.len()));
        let _ = network::unpack(&b, NOW, String::new());
    }
}

/// Everything must fit even when there is a lot of it.
#[test]
fn a_thousand_sessions() {
    let (mut a, mut b) = two();
    let many = if cfg!(debug_assertions) { 50 } else { 1000 };
    for n in 0..many {
        a.set(n, json!({ "host": format!("h{n}"), "group": "Many", "notes": "note ".repeat(100) }));
        a.password(n, "a password");
    }
    let t = Instant::now();
    a.update();
    let (first, t) = (t.elapsed(), Instant::now());
    a.update();
    let (idle, t) = (t.elapsed(), Instant::now());
    sync(&mut a, &mut b);
    println!("{many} sessions: first {first:?}, nothing new {idle:?}, over the wire and in {:?}, vault text {} KB", t.elapsed(), a.desk.to_text().len() / 1024);
    assert_eq!(b.book.sessions.len(), many as usize);
}

#[test]
fn rosters_say_the_same_in_any_order() {
    let mut a = Dev::first("A");
    let mut b = a.add("B", book());
    let c = a.add("C", book());
    sync(&mut a, &mut b);
    b.desk.remove_device(c.desk.me, NOW).unwrap();
    let list: Vec<Statement> = b.desk.roster.statements().cloned().collect();
    let mut rng = StdRng::seed_from_u64(3);
    for _ in 0..50 {
        let mut l = list.clone();
        for i in (1..l.len()).rev() {
            l.swap(i, rng.gen_range(0..=i));
        }
        let r = Roster::from_statements(a.desk.group(), l).unwrap();
        assert!(r == b.desk.roster);
        assert_eq!(r.members().len(), 2);
    }
    // Statements of another group are refused as a whole.
    let other = Dev::first("X");
    let foreign: Vec<Statement> = other.desk.roster.statements().cloned().collect();
    assert!(a.desk.roster.merge(foreign.clone()).is_err());
    assert!(Roster::from_statements(a.desk.group(), foreign).is_err());
}

/// Between two real computers, by hand and with made-up entries: first with
/// SYNC_TEST=listen on one, then with SYNC_TEST=call on the other.
/// SYNC_TEST_IP is the Tailscale address of the first in both, SYNC_TEST_DIR
/// an empty folder. The listener writes `code` there; copy it to the other.
#[test]
#[ignore]
fn two_computers() {
    let get = |n: &str| std::env::var(n).unwrap();
    let (ip, dir) = (get("SYNC_TEST_IP").parse::<IpAddr>().unwrap(), PathBuf::from(get("SYNC_TEST_DIR")));
    let long = |what: &str, f: &mut dyn FnMut() -> bool| {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < Duration::from_secs(240), "waited too long: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("{what}: {:?}", start.elapsed());
    };
    if get("SYNC_TEST") == "listen" {
        let a = App::on("real-listen", true, true, Some(vec![ip]));
        a.set(1, "from the listener");
        a.s().turn_on("Listener").unwrap();
        long("listening", &mut || a.s().status().reachable);
        assert_eq!(a.s().listening(), [SocketAddr::new(ip, super::PORT)], "there and nowhere else");
        std::fs::write(dir.join("code"), a.s().invite().unwrap()).unwrap();
        long("the caller is in and its entry here", &mut || {
            a.tend();
            a.host(2).is_some()
        });
        a.lock(true);
        long("a change came in while locked", &mut || a.s().needs_update());
        assert_eq!(a.host(1).as_deref(), Some("from the listener"));
        a.lock(false);
        a.tend();
        assert_eq!(a.host(1).as_deref(), Some("changed by the caller"));
        let id = a.s().status().devices.iter().find(|d| !d.this).unwrap().id;
        a.s().remove(id).unwrap();
        std::thread::sleep(Duration::from_secs(20));
    } else {
        let b = App::on("real-call", true, false, Some(Vec::new()));
        b.set(2, "from the caller");
        let code = std::fs::read_to_string(dir.join("code")).unwrap();
        b.s().join(ip, code.trim(), "Caller").unwrap();
        long("the listener's entry is here", &mut || {
            b.tend();
            b.host(1).is_some()
        });
        assert!(!b.s().status().reachable, "this one doesn't listen");
        std::thread::sleep(Duration::from_secs(6));
        b.set(1, "changed by the caller");
        std::thread::sleep(Duration::from_secs(4));
        long("removed, and told so", &mut || {
            b.s().sync_now();
            std::thread::sleep(Duration::from_secs(2));
            matches!(b.s().status().attention, Some(Attention::RemovedBy(ref by)) if by == "Listener")
        });
    }
}

// ---- review: security-review ----

fn removed() -> (Dev, Dev, Dev) {
    let mut a = Dev::first("A");
    let mut b = a.add("B", book());
    let mut r = a.add("R", book());
    sync(&mut a, &mut b);
    sync(&mut a, &mut r);
    a.desk.remove_device(r.desk.me, a.now).unwrap();
    a.update();
    sync_loose(&mut a, &mut b);
    assert!(!b.desk.roster.members().contains_key(&r.desk.me));
    (a, b, r)
}

/// R doesn't follow the rules: it keeps its own list and signs what it likes.
fn r_says(r: &mut Dev, w: Word) {
    let sign = r.desk.review_signer();
    r.on_shelf(|s| s.roster.say(r.desk.me, w, &sign)).unwrap();
}

#[test]
fn review_removed_device_cannot_choose_the_data_key() {
    let (mut a, _b, r) = removed();
    let evil: Key = Key::new([7; 32]);
    let sign = r.desk.review_signer();
    let (me, to) = (r.desk.me, a.desk.me);
    let others: Vec<Id> = a.desk.roster.members().keys().copied().collect();
    let _ = to;
    r.on_shelf(|s| for t in &others { s.roster.give_key(me, &evil, NOW * 2, t, &sign).unwrap(); });
    let got = talk(&r, &a);
    println!("{got:?}");
    a.set(1, json!({ "host": "secret.example" }));
    a.update();
    let kid = crate::sync::roster::key_id(&evil);
    let used: Vec<bool> = a.on_shelf(|s| s.items().flat_map(|(_, v)| v.to_vec()).map(|v| v.key == kid).collect());
    assert!(!used.contains(&true), "a removed device's key encrypts new items");
}

#[test]
fn review_removed_device_cannot_break_the_others() {
    let (mut a, _b, mut r) = removed();
    let to = a.desk.me;
    r_says(&mut r, Word::Key { key: [9; 16], stamp: u64::MAX, to, sealed: vec![0; 80] });
    println!("{:?}", talk(&r, &a));
    a.update();
    let b = a.desk.roster.members().keys().copied().find(|k| *k != to).unwrap();
    a.desk.remove_device(b, a.now).unwrap();
}

#[test]
fn review_removed_device_cannot_fill_the_list() {
    let (mut a, _b, r) = removed();
    let to = a.desk.me;
    let n = a.desk.roster.statements().len();
    let sign = r.desk.review_signer();
    let (g, me) = (r.desk.group(), r.desk.me);
    let mut junk: Vec<Statement> = Vec::new();
    for i in 0..(MAX_STATEMENTS - n) as u64 {
        junk.push(Statement::new(g, me, Word::Key { key: [9; 16], stamp: i, to, sealed: vec![] }, &sign));
    }
    r.on_shelf(|s| s.roster.merge(junk)).unwrap();
    println!("{:?}", talk(&r, &a));
    a.update();
    println!("statements now {}", a.desk.roster.statements().len());
    let new = NewDevice::new("C");
    a.desk.admit(&new.public, a.now).unwrap();
}

#[test]
fn review_strange_clock() {
    let mut a = Dev::first("A");
    let mut b = a.add("B", book());
    b.now = 0;
    a.set(1, json!({ "host": "x" }));
    a.update();
    // B says: 2^63 + what A's clock says.
    b.now = (1u64 << 63) + a.now;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| talk(&a, &b)));
    println!("{:?}", r.is_ok());
    let c = a.on_shelf(|s| s.contacts.get(&b.desk.me).map(|c| c.clock));
    println!("clock {c:?}");
    assert!(c.is_none_or(|c| c != i64::MIN));
}

#[test]
fn review_strange_clock_overflow() {
    let mut a = Dev::first("A");
    let mut b = a.add("B", book());
    a.update();
    b.now = (1u64 << 63) + 5;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| talk(&a, &b)));
    assert!(r.is_ok(), "one side panicked");
}

/// The same tricks by way of B, which hasn't heard yet that R is out.
#[test]
fn a_member_that_does_not_know_yet_passes_on_no_harm() {
    let mut a = Dev::first("A");
    let mut b = a.add("B", book());
    let mut r = a.add("R", book());
    sync(&mut a, &mut b);
    sync(&mut a, &mut r);
    a.desk.remove_device(r.desk.me, a.now).unwrap();
    a.update();
    let (evil, sign, me) = (Key::new([7; 32]), r.desk.review_signer(), r.desk.me);
    let (ia, ib) = (a.desk.me, b.desk.me);
    r.on_shelf(|s| {
        for to in [ia, ib] {
            s.roster.give_key(me, &evil, NOW * 2, &to, &sign).unwrap();
            s.roster.merge(vec![Statement::new(s.roster.group, me, Word::Key { key: [9; 16], stamp: u64::MAX, to, sealed: vec![0; 80] }, &sign)]).unwrap();
        }
        // And as many devices as it can think of, each with a long list.
        for n in 0..5 {
            let friend = NewDevice::new(&format!("F{n}"));
            let id = friend.public.id();
            s.roster.say(me, Word::Add(friend.public.clone()), &sign).unwrap();
            let sign = Desk::join_unchecked(friend, s.roster.clone()).review_signer();
            let list = (0..100).map(|i| Statement::new(s.roster.group, id, Word::Key { key: [9; 16], stamp: i, to: ia, sealed: vec![] }, &sign)).collect();
            s.roster.merge(list).unwrap();
        }
        assert_eq!(s.roster.statements().len(), MAX_STATEMENTS);
        assert!(s.roster.statements().all(|s| !matches!(s.word, Word::Key { stamp: u64::MAX, .. })));
    });
    talk(&r, &b).0.unwrap();
    b.update();
    assert!(b.desk.roster.members().len() > 2, "B believes it");
    sync_loose(&mut a, &mut b);
    let kid = crate::sync::roster::key_id(&evil);
    for d in [&mut a, &mut b] {
        assert_eq!(d.desk.roster.members().keys().collect::<std::collections::BTreeSet<_>>(), [&ia, &ib].into(), "{}", d.name);
        d.now += HOUR;
        d.set(1, json!({ "host": d.name }));
        d.update();
        assert!(d.on_shelf(|s| s.items().flat_map(|(_, v)| v.to_vec()).all(|v| v.key != kid)));
    }
    sync_loose(&mut a, &mut b);
    // Both changed it at the same moment: one of them wins, on both.
    assert_eq!((a.host(1), a.digest()), (b.host(1), b.digest()));
    // Devices still come and go.
    let mut c = a.add("C", book());
    sync_loose(&mut a, &mut c);
    assert_eq!(c.host(1), a.host(1));
    a.desk.remove_device(c.desk.me, a.now).unwrap();
}

/// What a device wrote before it was removed stays readable, for new ones too.
#[test]
fn a_new_device_reads_what_a_removed_one_wrote() {
    let (mut a, mut b) = two();
    a.set(1, json!({ "host": "old" }));
    sync(&mut a, &mut b);
    b.desk.remove_device(a.desk.me, b.now).unwrap();
    b.update();
    let mut c = b.add("C", book());
    sync(&mut b, &mut c);
    assert_eq!(c.host(1), "old");
    c.set(2, json!({ "host": "new" }));
    sync(&mut b, &mut c);
    assert_eq!(b.host(2), "new");
}

/// One device has room for this much, and then says so.
#[test]
fn too_many_changes_to_the_list_are_an_error() {
    let mut a = Dev::first("A");
    let r = (0..200).try_for_each(|n| {
        let d = NewDevice::new(&format!("D{n}"));
        a.desk.admit(&d.public, a.now)?;
        a.desk.remove_device(d.public.id(), a.now)
    });
    assert!(r.unwrap_err().to_string().contains("Start over"));
    a.set(1, json!({ "host": "still works" }));
    a.update();
}
