//! Password managers: one small interface for all of them. The app asks for
//! the names of logins, and for the one value a person picked, right when it
//! is needed. Values are wiped when dropped and never written down.
//!
//! Asking can take long (a person has to approve it), so it happens on a
//! thread of its own, can be stopped, and has a time limit.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

pub mod keepass;
#[cfg(any(windows, target_os = "macos"))]
pub mod onepassword;
#[cfg(any(windows, target_os = "macos"))]
pub mod run;
#[cfg(any(windows, target_os = "macos"))]
pub mod signed;
pub mod totp;

pub type Secret = Zeroizing<String>;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    OnePassword,
    KeePass,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::OnePassword => "1Password",
            Kind::KeePass => "KeePass",
        }
    }
}

/// What to do when 1Password's program finds no account.
pub const TURN_ON_1PASSWORD: &str = if cfg!(windows) {
    "Open 1Password and unlock it. In its Settings, turn on Security > \"Unlock using Windows Hello\" and Developer > \"Integrate with 1Password CLI\". Then try again."
} else {
    "Open 1Password and unlock it. In its Settings, turn on Security > \"Touch ID\" and Developer > \"Integrate with 1Password CLI\". Then try again."
};

/// Which managers are used, and where they are on this computer.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub one_password: bool,
    /// The chosen account's id, for people with more than one.
    pub account: String,
    pub keepass: String,
    pub key_file: String,
}

impl Config {
    pub fn on(&self, kind: Kind) -> bool {
        match kind {
            Kind::OnePassword => self.one_password,
            Kind::KeePass => !self.keepass.trim().is_empty(),
        }
    }

    /// Nothing changed that matters to this manager.
    pub fn same(&self, other: &Self, kind: Kind) -> bool {
        match kind {
            Kind::OnePassword => self.account == other.account,
            Kind::KeePass => (&self.keepass, &self.key_file) == (&other.keepass, &other.key_file),
        }
    }

    /// None if it doesn't exist on this kind of computer.
    pub fn manager(&self, kind: Kind) -> Option<Manager> {
        match kind {
            #[cfg(any(windows, target_os = "macos"))]
            Kind::OnePassword => Some(Manager::new(onepassword::OnePassword::new(&self.account))),
            #[cfg(not(any(windows, target_os = "macos")))]
            Kind::OnePassword => None,
            Kind::KeePass => {
                let key = Some(self.key_file.trim()).filter(|k| !k.is_empty()).map(Into::into);
                Some(Manager::new(keepass::KeePassFile::new(self.keepass.trim().into(), key)))
            }
        }
    }
}

/// Which login in which manager. Saved in the vault; holds no secret.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    /// A name, so that a manager from a newer version doesn't make the vault unreadable.
    pub manager: String,
    pub account: String,
    pub vault: String,
    pub item: String,
    /// Shown to the user; not used to find it.
    pub title: String,
}

impl Link {
    pub fn kind(&self) -> Option<Kind> {
        match self.manager.as_str() {
            "1password" => Some(Kind::OnePassword),
            "keepass" => Some(Kind::KeePass),
            _ => None,
        }
    }
}

/// A login as shown in the list. No secrets.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Item {
    pub link: Link,
    pub user: String,
    /// The vault or folder it is in.
    pub place: String,
}

impl Item {
    /// Every word typed is in the name, user name or place.
    pub fn matches(&self, query: &str) -> bool {
        let all = format!("{} {} {}", self.link.title, self.user, self.place).to_lowercase();
        query.to_lowercase().split_whitespace().all(|w| all.contains(w))
    }
}

/// Text from elsewhere, for one line on the screen: nothing that hides or
/// reverses parts of it, and not endlessly long.
pub fn clean(text: &str) -> String {
    let hidden = |c: &char| {
        c.is_control() || matches!(*c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{061c}' | '\u{00ad}')
    };
    text.chars().map(|c| if c == '\n' || c == '\t' { ' ' } else { c }).filter(|c| !hidden(c)).take(120).collect::<String>().trim().to_string()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Want {
    User,
    Password,
    Both,
    /// The one-time code, as it is right now.
    Code,
}

/// What was asked for; the rest stays empty.
#[derive(Default, Clone)]
pub struct Login {
    pub user: Secret,
    pub password: Secret,
    pub code: Secret,
}

/// Why it didn't work.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Problem {
    /// Not there or not set up: what to do about it.
    Setup(String),
    /// Needs its password first.
    Locked,
    WrongPassword,
    /// The person said no, or closed the question.
    Refused,
    /// The login isn't there any more.
    Gone,
    Stopped,
    TimedOut,
    Other(String),
}

impl Problem {
    pub fn text(&self, kind: Kind) -> String {
        let n = kind.name();
        match self {
            Problem::Setup(t) | Problem::Other(t) => t.clone(),
            Problem::Locked => format!("{n} is locked."),
            Problem::WrongPassword => "That password or key file isn't right.".into(),
            Problem::Refused => format!("{n} didn't allow it."),
            Problem::Gone => format!("This login isn't in {n} any more."),
            Problem::Stopped => "Stopped.".into(),
            Problem::TimedOut => format!("{n} didn't answer in time."),
        }
    }
}

pub type Result<T> = std::result::Result<T, Problem>;

/// Asked to stop, or out of time.
#[derive(Clone)]
pub struct Stop {
    flag: Arc<AtomicBool>,
    until: Instant,
}

impl Stop {
    pub fn after(limit: Duration) -> Self {
        Self { flag: Default::default(), until: Instant::now() + limit }
    }
    pub fn stop(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }
    pub fn check(&self) -> Result<()> {
        if self.flag.load(Ordering::SeqCst) {
            Err(Problem::Stopped)
        } else if Instant::now() > self.until {
            Err(Problem::TimedOut)
        } else {
            Ok(())
        }
    }
}

/// A password manager. Everything here may take long: call it through `Manager`.
pub trait Provider: Send {
    /// Is it there and set up? Opens nothing and asks nobody.
    fn there(&mut self, stop: &Stop) -> Result<()>;
    /// (id, name) of the accounts to choose from, for managers that have several.
    fn accounts(&mut self, _: &Stop) -> Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }
    /// Only for managers that take their password from us.
    fn unlock(&mut self, _password: &str, _stop: &Stop) -> Result<()> {
        Ok(())
    }
    /// The names and user names of all logins.
    fn list(&mut self, stop: &Stop) -> Result<Vec<Item>>;
    /// One login's values, only the ones asked for.
    fn fetch(&mut self, link: &Link, want: Want, stop: &Stop) -> Result<Login>;
    fn lock(&mut self);
}

/// How long a person may take to approve something in the other app.
pub const PATIENCE: Duration = Duration::from_secs(90);
/// What reading the largest file may use: it recurses into folders.
const STACK: usize = 16 << 20;

/// Runs a password manager on other threads, one request at a time.
#[derive(Clone)]
pub struct Manager(Arc<Mutex<Box<dyn Provider>>>);

/// A request that is running. Dropping it stops it.
pub struct Job<T> {
    rx: Receiver<Result<T>>,
    stop: Stop,
}

impl<T> Job<T> {
    /// The answer, once, when it is there.
    pub fn poll(&self) -> Option<Result<T>> {
        match self.rx.try_recv() {
            Ok(r) => Some(self.stop.check().and(r)),
            // It should have noticed by itself; it isn't waited for any longer.
            Err(TryRecvError::Empty) if Instant::now() > self.stop.until + Duration::from_secs(2) => Some(Err(Problem::TimedOut)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(Problem::Other("Something went wrong while asking for the login.".into()))),
        }
    }
}

impl<T> Drop for Job<T> {
    fn drop(&mut self) {
        self.stop.stop();
    }
}

impl Manager {
    pub fn new(p: impl Provider + 'static) -> Self {
        Self(Arc::new(Mutex::new(Box::new(p))))
    }

    /// `wake` is called when the answer is there.
    pub fn start<T: Send + 'static>(
        &self,
        limit: Duration,
        wake: impl FnOnce() + Send + 'static,
        f: impl FnOnce(&mut dyn Provider, &Stop) -> Result<T> + Send + 'static,
    ) -> Job<T> {
        let (tx, rx) = mpsc::channel();
        let stop = Stop::after(limit);
        let (at, s) = (self.0.clone(), stop.clone());
        let _ = std::thread::Builder::new().name("password manager".into()).stack_size(STACK).spawn(move || {
            let r = {
                let mut p = at.lock().unwrap_or_else(|e| e.into_inner());
                // Its turn may only come when nobody waits for it any more.
                s.check().and_then(|()| {
                    catch_unwind(AssertUnwindSafe(|| f(p.as_mut(), &s))).unwrap_or_else(|_| {
                        p.lock();
                        Err(Problem::Other("The answer couldn't be read.".into()))
                    })
                })
            };
            let _ = tx.send(r);
            wake();
        });
        Job { rx, stop }
    }

    /// Forgets everything that was opened. Never waits: if a request is still
    /// running, it happens right after it.
    pub fn lock(&self) {
        match self.0.try_lock() {
            Ok(mut p) => p.lock(),
            Err(TryLockError::Poisoned(e)) => e.into_inner().lock(),
            Err(TryLockError::WouldBlock) => {
                let at = self.0.clone();
                std::thread::spawn(move || at.lock().unwrap_or_else(|e| e.into_inner()).lock());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Does whatever the test says.
    struct Odd(fn(&Stop) -> Result<Vec<Item>>, Arc<AtomicBool>);
    impl Provider for Odd {
        fn there(&mut self, _: &Stop) -> Result<()> {
            Ok(())
        }
        fn list(&mut self, stop: &Stop) -> Result<Vec<Item>> {
            (self.0)(stop)
        }
        fn fetch(&mut self, _: &Link, _: Want, _: &Stop) -> Result<Login> {
            Err(Problem::Gone)
        }
        fn lock(&mut self) {
            self.1.store(true, Ordering::SeqCst);
        }
    }
    fn wait<T>(j: &Job<T>) -> Result<T> {
        let t = Instant::now();
        loop {
            if let Some(r) = j.poll() {
                return r;
            }
            assert!(t.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn list(m: &Manager, ms: u64) -> Job<Vec<Item>> {
        m.start(Duration::from_millis(ms), || {}, |p, s| p.list(s))
    }

    #[test]
    fn slow_crashing_and_stopped_requests() {
        let locked = Arc::new(AtomicBool::new(false));
        // Never answers and ignores that it should stop.
        let m = Manager::new(Odd(|_| { std::thread::sleep(Duration::from_secs(8)); Ok(vec![]) }, locked.clone()));
        let t = Instant::now();
        assert_eq!(wait(&list(&m, 100)), Err(Problem::TimedOut));
        m.lock(); // doesn't wait for it
        assert!(t.elapsed() < Duration::from_secs(5) && !locked.load(Ordering::SeqCst));
        while !locked.load(Ordering::SeqCst) {
            assert!(t.elapsed() < Duration::from_secs(20), "locked once the request is over");
            std::thread::sleep(Duration::from_millis(20));
        }

        let m = Manager::new(Odd(|_| panic!("hostile answer"), Default::default()));
        assert!(matches!(wait(&list(&m, 5000)), Err(Problem::Other(_))));
        assert!(matches!(wait(&list(&m, 5000)), Err(Problem::Other(_))), "still usable");

        // An answer after the limit doesn't count, nor does one after stopping.
        let m = Manager::new(Odd(|_| { std::thread::sleep(Duration::from_millis(300)); Ok(vec![]) }, Default::default()));
        assert_eq!(wait(&list(&m, 100)), Err(Problem::TimedOut));
        let j = list(&m, 5000);
        j.stop.stop();
        assert_eq!(wait(&j), Err(Problem::Stopped));
    }

    #[test]
    fn names_from_elsewhere_are_harmless() {
        assert_eq!(clean("a\u{202e}b\nc\u{200b}\0d "), "ab cd");
        assert_eq!(clean(&"x".repeat(9999)).len(), 120);
        let i = Item { link: Link { title: "Office Mac".into(), ..Default::default() }, user: "amy".into(), place: "Work".into() };
        assert!(i.matches("") && i.matches("mac AMY") && !i.matches("mac bob"));
    }

    #[test]
    fn a_link_from_a_newer_version_is_kept() {
        let l: Link = serde_json::from_str(r#"{"manager":"future","item":"x","more":1}"#).unwrap();
        assert_eq!((l.kind(), l.item.as_str()), (None, "x"));
    }
}
