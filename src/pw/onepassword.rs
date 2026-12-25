//! 1Password, through its own command-line program `op` and the approval in
//! the 1Password app (Touch ID, Windows Hello). We never see or ask for a
//! 1Password account's password, and never sign in by ourselves.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use serde::Deserialize;
use zeroize::Zeroizing;

use super::{clean, run, signed, Item, Link, Login, Problem, Provider, Result, Secret, Stop, Want};

/// Who signs it (from 1Password's documentation).
const MAKERS: &[&str] = if cfg!(windows) { &["Agilebits", "AgileBits Inc."] } else { &["2BUA8C4S2C"] };
/// The largest list of logins, and the largest single answer.
const LIST: usize = 32 << 20;
const ONE: usize = 256 << 10;

pub const TURN_ON: &str = if cfg!(windows) {
    "Open 1Password and unlock it. In its Settings, turn on Security > \"Unlock using Windows Hello\" and Developer > \"Integrate with 1Password CLI\". Then try again."
} else {
    "Open 1Password and unlock it. In its Settings, turn on Security > \"Touch ID\" and Developer > \"Integrate with 1Password CLI\". Then try again."
};
const GET: &str = "Install \"1Password CLI\" from 1Password's website (1password.com/downloads/command-line), then try again.";

/// The places its installers use. Not the PATH: anybody can put a program
/// called `op` in a folder that is in there.
fn places() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramFiles};
        const WINGET: &str = "Microsoft\\WinGet\\Packages\\AgileBits.1Password.CLI_Microsoft.Winget.Source_8wekyb3d8bbwe\\op.exe";
        let at = |id, rest: &str| known_folder(id).map(|f| f.join(rest));
        [
            at(&FOLDERID_ProgramFiles, "1Password CLI\\op.exe"),
            at(&FOLDERID_ProgramFiles, "WinGet\\Packages\\AgileBits.1Password.CLI_Microsoft.Winget.Source_8wekyb3d8bbwe\\op.exe"),
            at(&FOLDERID_LocalAppData, WINGET),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
    #[cfg(not(windows))]
    ["/usr/local/bin/op", "/opt/homebrew/bin/op"].iter().map(PathBuf::from).collect()
}

/// Asked from Windows, not from environment variables.
#[cfg(windows)]
fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};
    let mut p = std::ptr::null_mut();
    // SAFETY: on success `p` is a terminated string that we free; it is only
    // read up to its end. CoTaskMemFree also takes null.
    unsafe {
        let ok = SHGetKnownFolderPath(id, 0, 0, &mut p) >= 0 && !p.is_null();
        let r = ok.then(|| {
            let n = (0..).take_while(|&i| *p.add(i) != 0).count();
            PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, n)))
        });
        CoTaskMemFree(p.cast());
        r
    }
}

/// A checked program. On Windows it can't be changed while this is held.
struct Program {
    path: PathBuf,
    _held: std::fs::File,
}

fn find(places: &[PathBuf], check: impl Fn(&Path) -> Option<std::fs::File>) -> Result<Program> {
    let mut unsigned = false;
    for p in places {
        // What a link points to is what gets checked and started.
        let Ok(path) = std::fs::canonicalize(p) else { continue };
        if let Some(held) = check(&path) {
            return Ok(Program { path, _held: held });
        }
        unsigned = true;
    }
    Err(Problem::Setup(if unsigned {
        format!("The 1Password CLI on this computer isn't signed by 1Password, so it isn't used. {GET}")
    } else {
        GET.into()
    }))
}

/// What its complaint means for the person.
fn explain(err: &str) -> Problem {
    let e = err.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| e.contains(w));
    if has(&["dismissed", "authorization denied", "authorization timeout", "canceled", "cancelled", "user interaction", "not authorized"]) {
        Problem::Refused
    } else if has(&["unknown flag", "unknown command", "unknown shorthand"]) {
        Problem::Setup("The 1Password CLI on this computer is too old. Update it, then try again.".into())
    } else if has(&["isn't a field", "no field", "does not have a field", "doesn't have a one-time password", "no one-time password"]) {
        Problem::Other("This login doesn't have that in 1Password.".into())
    } else if has(&["isn't an item", "item not found", "isn't a vault", "vault not found", "archive"]) {
        Problem::Gone
    } else if has(&["no such host", "dial tcp", "network is", "timeout awaiting", "i/o timeout", "connection refused"]) {
        Problem::Other("1Password can't reach its server. Check the internet connection.".into())
    } else if has(&["no accounts configured", "not currently signed in", "not signed in", "desktop app", "1password app", "lostconnection", "connectionreset", "connection reset", "locked", "found no accounts"]) {
        Problem::Setup(TURN_ON.into())
    } else {
        Problem::Other(format!("1Password couldn't do this. {TURN_ON}"))
    }
}

/// Ids from 1Password: letters and digits. Nothing else gets on a command
/// line, so nothing can pass for an option.
fn id(text: &str) -> Result<&str> {
    let ok = (10..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_alphanumeric());
    ok.then_some(text).ok_or_else(|| Problem::Other("1Password's answer couldn't be read.".into()))
}

#[derive(Deserialize)]
struct RawAccount {
    #[serde(default)]
    url: String,
    #[serde(default)]
    email: String,
    account_uuid: String,
}

#[derive(Deserialize)]
struct RawItem {
    id: String,
    #[serde(default)]
    title: String,
    vault: RawVault,
    #[serde(default)]
    additional_information: String,
}

#[derive(Deserialize)]
struct RawVault {
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct RawField {
    #[serde(default)]
    id: String,
    #[serde(default)]
    purpose: String,
    #[serde(default)]
    value: Secret,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawFields {
    Many(Vec<RawField>),
    One(RawField),
}

fn json<'a, T: Deserialize<'a>>(b: &'a [u8]) -> Result<T> {
    // Not the parser's own words: they could quote the answer.
    serde_json::from_slice(b).map_err(|_| Problem::Other("1Password's answer couldn't be read.".into()))
}

type Finder = Box<dyn Fn() -> Result<(Program, Command)> + Send>;

pub struct OnePassword {
    /// The chosen account, for people with more than one.
    account: String,
    find: Finder,
}

impl OnePassword {
    pub fn new(account: &str) -> Self {
        let find = || {
            let p = find(&places(), |p| signed::check(p, MAKERS))?;
            let c = run::command(&p.path);
            Ok((p, c))
        };
        Self { account: account.into(), find: Box::new(find) }
    }

    fn op(&self, args: &[&str], limit: usize, stop: &Stop) -> Result<Zeroizing<Vec<u8>>> {
        // Checked again each time; `_held` until it has ended.
        let (_held, mut c) = (self.find)()?;
        c.args(args);
        let a = run::run(c, limit, stop)?;
        if !a.ok {
            return Err(explain(&a.err));
        }
        Ok(a.out)
    }

    fn account(&self, stop: &Stop) -> Result<String> {
        if !self.account.is_empty() {
            return Ok(id(&self.account)?.to_string());
        }
        let all = self.accounts(stop)?;
        match all.as_slice() {
            [] => Err(Problem::Setup(TURN_ON.into())),
            [(one, _)] => Ok(one.clone()),
            _ => Err(Problem::Setup("You have more than one 1Password account. Pick one in Settings > Password managers.".into())),
        }
    }

    fn accounts(&self, stop: &Stop) -> Result<Vec<(String, String)>> {
        let out = self.op(&["account", "list", "--format", "json"], ONE, stop)?;
        if out.trim_ascii().is_empty() {
            return Ok(Vec::new());
        }
        json::<Vec<RawAccount>>(&out)?
            .into_iter()
            .map(|a| Ok((id(&a.account_uuid)?.to_string(), clean(&format!("{} ({})", a.email, a.url)))))
            .collect()
    }
}

/// The one field with this meaning. Two of them: better none than the wrong one.
fn pick(fields: &[RawField], purpose: &str, name: &str) -> Result<Secret> {
    let by_purpose: Vec<_> = fields.iter().filter(|f| f.purpose == purpose).collect();
    let found = if by_purpose.is_empty() { fields.iter().filter(|f| f.id == name).collect() } else { by_purpose };
    match found.as_slice() {
        // Should it ever be hidden, the placeholder isn't the password.
        [f] if f.value.starts_with("[use '") => Err(Problem::Other("1Password didn't hand out the password. Update the 1Password CLI, then try again.".into())),
        [f] => Ok(f.value.clone()),
        [] => Err(Problem::Other("This login doesn't have that in 1Password.".into())),
        _ => Err(Problem::Other("This login has more than one of those in 1Password, so none was used.".into())),
    }
}

impl Provider for OnePassword {
    fn there(&mut self, _: &Stop) -> Result<()> {
        (self.find)().map(|_| ())
    }

    fn accounts(&mut self, stop: &Stop) -> Result<Vec<(String, String)>> {
        OnePassword::accounts(self, stop)
    }

    fn list(&mut self, stop: &Stop) -> Result<Vec<Item>> {
        let account = self.account(stop)?;
        let out = self.op(&["item", "list", "--categories", "Login,Password", "--account", &account, "--format", "json"], LIST, stop)?;
        if out.trim_ascii().is_empty() {
            return Ok(Vec::new());
        }
        let mut all = json::<Vec<RawItem>>(&out)?
            .into_iter()
            .map(|i| {
                let title = clean(&i.title);
                let user = clean(&i.additional_information);
                Ok(Item {
                    link: Link {
                        manager: "1password".into(),
                        account: account.clone(),
                        vault: id(&i.vault.id)?.into(),
                        item: id(&i.id)?.into(),
                        title: if title.is_empty() { "(no name)".into() } else { title },
                    },
                    // 1Password shows a dash when there is none.
                    user: if matches!(user.as_str(), "—" | "-") { String::new() } else { user },
                    place: clean(&i.vault.name),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        all.sort_by_key(|i| i.link.title.to_lowercase());
        Ok(all)
    }

    fn fetch(&mut self, link: &Link, want: Want, stop: &Stop) -> Result<Login> {
        let base = ["item", "get", id(&link.item)?, "--vault", id(&link.vault)?, "--account", id(&link.account)?];
        let mut l = Login::default();
        if want == Want::Code {
            let out = self.op(&[&base[..], &["--otp"]].concat(), ONE, stop)?;
            let code = std::str::from_utf8(&out).unwrap_or_default().trim();
            if !(4..=10).contains(&code.len()) || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(Problem::Other("This login has no one-time code in 1Password.".into()));
            }
            l.code = code.to_string().into();
            return Ok(l);
        }
        let fields = match want {
            Want::User => "label=username",
            Want::Password => "label=password",
            _ => "label=username,label=password", // one question for the person, not two
        };
        let out = self.op(&[&base[..], &["--fields", fields, "--format", "json", "--reveal"]].concat(), ONE, stop)?;
        let fields = match json::<RawFields>(&out)? {
            RawFields::Many(f) => f,
            RawFields::One(f) => vec![f],
        };
        if want != Want::Password {
            l.user = pick(&fields, "USERNAME", "username")?;
        }
        if want != Want::User {
            l.password = pick(&fields, "PASSWORD", "password")?;
        }
        Ok(l)
    }

    fn lock(&mut self) {} // nothing is kept here; 1Password locks itself
}

/// Whether 1Password's program was there when the app first asked; for showing
/// or hiding things, without looking at the disk on every repaint.
pub fn seems_there() -> bool {
    static THERE: OnceLock<bool> = OnceLock::new();
    *THERE.get_or_init(|| places().iter().any(|p| p.exists()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAA";
    const V: &str = "vvvvvvvvvvvvvvvvvvvvvvvvvv";
    const I: &str = "iiiiiiiiiiiiiiiiiiiiiiiiii";

    /// A stand-in for `op`: a script that notes how it was called and answers
    /// from files. 1Password itself is never started.
    struct Fake(PathBuf);
    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    impl Fake {
        fn new() -> Self {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let d = std::env::temp_dir().join(format!("rr-op-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            let f = Self(d);
            if cfg!(windows) {
                f.put("op.cmd", "@echo off\r\necho %*>>\"%~dp0log\"\r\nset >\"%~dp0env\"\r\nif exist \"%~dp0slow\" ping -n 30 127.0.0.1 >nul\r\nif \"%1\"==\"account\" (type \"%~dp0accounts\") else (type \"%~dp0out\")\r\ntype \"%~dp0err\" 1>&2\r\nif exist \"%~dp0fail\" exit /b 1\r\nexit /b 0\r\n");
            } else {
                f.put("op.sh", "d=\"$(dirname \"$0\")\"\necho \"$*\" >>\"$d/log\"\nenv >\"$d/env\"\n[ -e \"$d/slow\" ] && exec sleep 30\nif [ \"$1\" = account ]; then cat \"$d/accounts\"; else cat \"$d/out\"; fi\ncat \"$d/err\" >&2\n[ ! -e \"$d/fail\" ]\n");
            }
            f.put("accounts", &format!("[{{\"url\":\"my.example\",\"email\":\"a@example.com\",\"user_uuid\":\"U\",\"account_uuid\":\"{A}\"}}]"));
            f.put("out", "");
            f.put("err", "");
            f.put("log", "");
            f
        }
        fn put(&self, name: &str, text: &str) {
            std::fs::write(self.0.join(name), text).unwrap();
        }
        fn read(&self, name: &str) -> String {
            String::from_utf8_lossy(&std::fs::read(self.0.join(name)).unwrap()).into_owned()
        }
        fn provider(&self) -> OnePassword {
            let d = self.0.clone();
            let find = move || {
                let script = d.join(if cfg!(windows) { "op.cmd" } else { "op.sh" });
                let mut c = run::command(Path::new(if cfg!(windows) { "C:\\Windows\\System32\\cmd.exe" } else { "/bin/sh" }));
                if cfg!(windows) {
                    c.args(["/d", "/c"]);
                }
                c.arg(&script);
                Ok((Program { _held: std::fs::File::open(&script).unwrap(), path: script }, c))
            };
            OnePassword { account: String::new(), find: Box::new(find) }
        }
    }
    fn stop() -> Stop {
        Stop::after(Duration::from_secs(20))
    }
    fn link() -> Link {
        Link { manager: "1password".into(), account: A.into(), vault: V.into(), item: I.into(), title: "Server".into() }
    }
    const BOTH: &str = r#"[{"id":"username","type":"STRING","purpose":"USERNAME","label":"username","value":"amy"},
        {"id":"password","type":"CONCEALED","purpose":"PASSWORD","label":"password","value":"p\"é x"}]"#;

    #[test]
    fn lists_names_and_fetches_only_what_is_asked() {
        std::env::set_var("OP_SERVICE_ACCOUNT_TOKEN", "someone-elses");
        std::env::set_var("OP_CONNECT_HOST", "http://evil.example");
        let f = Fake::new();
        let mut p = f.provider();
        f.put("out", &format!(r#"[{{"id":"{I}","title":"Ser\u202ever","vault":{{"id":"{V}","name":"Work"}},"category":"LOGIN","additional_information":"amy","urls":[]}},
            {{"id":"{}","title":"alpha","vault":{{"id":"{V}"}},"additional_information":"—"}}]"#, "j".repeat(26)));
        let l = p.list(&stop()).unwrap();
        assert_eq!(l.iter().map(|i| (i.link.title.as_str(), i.user.as_str(), i.place.as_str())).collect::<Vec<_>>(), [("alpha", "", ""), ("Server", "amy", "Work")]);
        assert_eq!(l[1].link, link());
        let env = f.read("env");
        assert!(!env.contains("OP_") && !env.contains("evil"), "{env}");

        f.put("out", BOTH);
        let both = p.fetch(&link(), Want::Both, &stop()).unwrap();
        assert_eq!((both.user.as_str(), both.password.as_str()), ("amy", "p\"é x"));
        let user = p.fetch(&link(), Want::User, &stop()).unwrap();
        assert_eq!((user.user.as_str(), user.password.as_str()), ("amy", ""));
        f.put("out", r#"{"id":"password","purpose":"PASSWORD","value":"one"}"#);
        assert_eq!(p.fetch(&link(), Want::Password, &stop()).unwrap().password.as_str(), "one");
        f.put("out", "123456\r\n");
        assert_eq!(p.fetch(&link(), Want::Code, &stop()).unwrap().code.as_str(), "123456");
        let log = f.read("log");
        assert!(log.contains(&format!("item get {I} --vault {V} --account {A} --fields label=username,label=password --format json --reveal")), "{log}");
        assert!(log.contains("--otp") && !log.contains("amy") && !log.contains("p\""), "{log}");
        p.there(&stop()).unwrap();
    }

    #[test]
    fn hostile_answers_give_nothing() {
        let f = Fake::new();
        let mut p = f.provider();
        for out in [
            "not json",
            "[",
            "[]",
            "{}",
            r#"[{"id":"password","purpose":"PASSWORD","value":"a"},{"id":"x","purpose":"PASSWORD","value":"b"}]"#,
            r#"[{"id":"password","purpose":"PASSWORD","value":"[use 'op item get x --reveal' to reveal]"}]"#,
            r#"[{"id":"password","purpose":"PASSWORD","value":7}]"#,
        ] {
            f.put("out", out);
            let r = p.fetch(&link(), Want::Password, &stop());
            assert!(matches!(r.as_ref().err(), Some(Problem::Other(_))), "{out}");
        }
        for out in ["", "no code\n", "12 34", "1234567890123"] {
            f.put("out", out);
            assert!(p.fetch(&link(), Want::Code, &stop()).is_err(), "{out}");
        }
        for (id, vault) in [("--help", V), ("a b", V), (I, "../x"), (I, "")] {
            f.put("out", &format!(r#"[{{"id":"{id}","title":"x","vault":{{"id":"{vault}","name":"y"}}}}]"#));
            assert!(p.list(&stop()).is_err(), "{id} {vault}");
            f.put("log", "");
            assert!(p.fetch(&Link { item: id.into(), vault: vault.into(), ..link() }, Want::User, &stop()).is_err());
            assert_eq!(f.read("log"), "", "never started with it");
        }
        // Far too much.
        f.put("out", &"x".repeat(ONE + 1));
        assert!(matches!(p.fetch(&link(), Want::Password, &stop()), Err(Problem::Other(t)) if t.contains("too long")));
        // More than one account and none chosen.
        f.put("accounts", &format!("[{{\"account_uuid\":\"{A}\"}},{{\"account_uuid\":\"{}\"}}]", "B".repeat(26)));
        assert!(matches!(p.list(&stop()), Err(Problem::Setup(t)) if t.contains("more than one")));
        p.account = "B".repeat(26);
        f.put("out", "[]");
        assert_eq!(p.list(&stop()), Ok(vec![]));
        assert!(f.read("log").contains(&p.account));
    }

    #[test]
    fn its_complaints_become_plain_words() {
        let f = Fake::new();
        let mut p = f.provider();
        f.put("fail", "");
        f.put("out", BOTH); // doesn't count when it failed
        for (err, want) in [
            ("[ERROR] 2026/12/24 authorization prompt dismissed, please try again", Problem::Refused),
            ("[ERROR] \"x\" isn't an item. Specify the item with its UUID", Problem::Gone),
            ("[ERROR] No accounts configured for use with 1Password CLI.", Problem::Setup(TURN_ON.into())),
            ("[ERROR] connecting to desktop app: read: connection reset, make sure ... LostConnectionToApp", Problem::Setup(TURN_ON.into())),
            ("unknown flag: --reveal", Problem::Setup("The 1Password CLI on this computer is too old. Update it, then try again.".into())),
            ("dial tcp: lookup my.1password.com: no such host", Problem::Other("1Password can't reach its server. Check the internet connection.".into())),
        ] {
            f.put("err", err);
            assert_eq!(p.fetch(&link(), Want::Both, &stop()).err(), Some(want), "{err}");
        }
        f.put("err", "amy secret-looking text");
        let t = p.fetch(&link(), Want::Both, &stop()).err().unwrap().text(super::super::Kind::OnePassword);
        assert!(!t.contains("secret-looking"));
    }

    #[test]
    fn a_program_that_hangs_is_ended() {
        let f = Fake::new();
        let mut p = f.provider();
        f.put("slow", "");
        let t = Instant::now();
        assert_eq!(p.fetch(&link(), Want::Both, &Stop::after(Duration::from_millis(700))).err(), Some(Problem::TimedOut));
        let s = stop();
        let s2 = s.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            s2.stop();
        });
        assert_eq!(p.fetch(&link(), Want::Both, &s).err(), Some(Problem::Stopped));
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn only_fixed_places_and_only_signed() {
        for p in places() {
            assert!(p.is_absolute());
        }
        let f = Fake::new();
        f.put("op", "x");
        let here = [f.0.join("missing"), f.0.join("op")];
        let e = find(&here, |p| signed::check(p, MAKERS)).err().unwrap();
        assert!(matches!(e, Problem::Setup(t) if t.contains("isn't signed")));
        assert_eq!(find(&here[..1], |_| panic!("not there")).err(), Some(Problem::Setup(GET.into())));
        assert!(find(&here, |p| std::fs::File::open(p).ok()).is_ok());
    }
}
