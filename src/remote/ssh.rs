//! Fits `ssh_core` to the app.

use std::path::PathBuf;
use std::sync::Arc;

use rustremote::policy::Policies;
use rustremote::remote::{Answer, Login, Press, Remote, Tell, View};
use rustremote::store::Session;
use serde_json::{json, Value};
use zeroize::Zeroizing;

use crate::ssh_core::{self as core, Color, Line, Mods, Question, Status, TermKey};

/// Most lines handed over at once; the rest of a longer history is skipped.
const MOST_LINES: u64 = 2000;

/// A saved session as the engine wants it, below the administrator's rules.
pub fn options(s: &Session, login: Login, key: Option<Zeroizing<String>>, view: View, known_hosts: PathBuf, rules: &Policies) -> Result<core::Options, String> {
    let o = &s.ssh;
    if rules.no_legacy_ssh && !o.jump_host.trim().is_empty() {
        return Err("Jump hosts aren't allowed by your organization's policy. Remove them from the session.".into());
    }
    let (cols, rows) = if view.cols == 0 || view.rows == 0 { (80, 24) } else { (view.cols, view.rows) };
    Ok(core::Options {
        host: s.host.clone(),
        port: s.port,
        username: login.username,
        password: login.password,
        // A key file named in the session is on the user's computer.
        key: key.map(core::Key::Text),
        known_hosts,
        jump_host: o.jump_host.clone(),
        forwards: o.forwards.clone(),
        compression: o.compression,
        keepalive: o.keepalive,
        auto_reconnect: o.auto_reconnect,
        tmux_session: o.tmux_session.clone(),
        legacy_algorithms: o.legacy_algorithms && !rules.no_legacy_ssh,
        remote_command: o.remote_command.clone(),
        forward_agent: o.forward_agent,
        extra_args: o.extra_args.clone(),
        cols,
        rows,
    })
}

struct Ssh(core::Session);
struct News(Arc<dyn Tell>);

pub fn start(o: core::Options, tell: Arc<dyn Tell>) -> Result<Box<dyn Remote>, String> {
    Ok(Box::new(Ssh(core::connect(o, News(tell))?)))
}

impl core::Callbacks for News {
    fn changed(&self) {
        self.0.picture();
    }

    fn status(&self, s: Status) {
        self.0.ask(None); // whatever was asked is over
        match s {
            Status::Connecting => self.0.status("connecting", None),
            Status::Connected => self.0.status("connected", None),
            Status::Reconnecting(attempt) => self.0.status("reconnecting", Some(attempt)),
            Status::Closed(why) => self.0.status("closed", why),
        }
    }

    fn ask(&self, id: u64, q: Question) {
        let mut j = match q {
            Question::HostKey { server, kind, fingerprint } => json!({ "type": "host_key", "server": server, "kind": kind, "fingerprint": fingerprint }),
            Question::Username { server } => json!({ "type": "username", "server": server }),
            Question::Passphrase { again } => json!({ "type": "passphrase", "again": again }),
            Question::Login { prompt, note, echo, again } => json!({ "type": "login", "prompt": prompt, "note": note, "echo": echo, "again": again }),
        };
        j["id"] = id.into();
        self.0.ask(Some(j));
    }
}

/// Keys that don't simply type text, by USB HID usage.
fn special(usage: u16) -> Option<TermKey> {
    Some(match usage {
        0x28 | 0x58 => TermKey::Enter,
        0x29 => TermKey::Escape,
        0x2a => TermKey::Backspace,
        0x2b => TermKey::Tab,
        0x3a..=0x45 => TermKey::F((usage - 0x39) as u8),
        0x49 => TermKey::Insert,
        0x4a => TermKey::Home,
        0x4b => TermKey::PageUp,
        0x4c => TermKey::Delete,
        0x4d => TermKey::End,
        0x4e => TermKey::PageDown,
        0x4f => TermKey::Right,
        0x50 => TermKey::Left,
        0x51 => TermKey::Down,
        0x52 => TermKey::Up,
        _ => return None,
    })
}

/// -1 the usual colour, 0 to 255 from the table, else 0x1RRGGBB.
fn color(c: Color) -> i64 {
    match c {
        Color::Default => -1,
        Color::Idx(i) => i.into(),
        Color::Rgb(r, g, b) => 0x100_0000 | i64::from(r) << 16 | i64::from(g) << 8 | i64::from(b),
    }
}

/// `[runs on, [column, cells, text, colour, background, marks], ...]`. The
/// marks: 1 bold, 2 dim, 4 italic, 8 underlined, 32 swapped.
fn line(l: &Line) -> Value {
    let runs = l.runs.iter().map(|r| {
        let s = &r.style;
        let marks = s.bold as u8 | (s.dim as u8) << 1 | (s.italic as u8) << 2 | (s.underline as u8) << 3 | (s.inverse as u8) << 5;
        json!([r.col, r.cells, r.text, color(s.fg), color(s.bg), marks])
    });
    std::iter::once(Value::from(l.continues)).chain(runs).collect()
}

impl Remote for Ssh {
    fn press(&self, k: &Press) {
        if !k.down || k.mods.cmd {
            return;
        }
        let mods = Mods { shift: k.mods.shift, alt: k.mods.alt, ctrl: k.mods.ctrl };
        if let Some(key) = special(k.usage) {
            self.0.key(key, mods);
            return;
        }
        let typed = Zeroizing::new(k.typed.chars().filter(|c| !c.is_control()).collect::<String>());
        let base = k.base.chars().next();
        // Option+L is "@" on a German keyboard: that is typing. Otherwise Option is Alt.
        let is_sign = typed.len() == 1 && typed.chars().all(|c| c.is_ascii_punctuation()) && typed.chars().next() != base;
        match base {
            Some(c) if mods.ctrl => {
                self.0.key(TermKey::Ctrl(c), mods);
            }
            Some(c) if mods.alt && !is_sign => {
                let c = if mods.shift { c.to_ascii_uppercase() } else { c };
                self.0.write(Zeroizing::new(format!("\x1b{c}")).as_bytes());
            }
            _ => {
                self.0.write(typed.as_bytes());
            }
        }
    }

    fn text(&self, text: &str) {
        self.0.write(Zeroizing::new(text.replace("\r\n", "\r").replace('\n', "\r")).as_bytes());
    }

    fn paste(&self, text: &str) -> bool {
        self.0.paste(text)
    }

    fn resize(&self, v: View) {
        if v.cols > 0 && v.rows > 0 {
            self.0.resize(v.cols, v.rows);
        }
    }

    fn answer(&self, question: u64, answer: Answer, text: Zeroizing<String>) -> bool {
        // A key is accepted with "yes", everything else with text; an empty
        // one is an answer too.
        self.0.answer(question, match answer {
            Answer::No => core::Answer::Cancel,
            Answer::Yes => core::Answer::Text(text),
            Answer::Always => core::Answer::Yes,
        })
    }

    fn terminal(&self, since: u64) -> Value {
        let s = self.0.screen();
        let since = since.max(s.history.start).max(s.history.end.saturating_sub(MOST_LINES));
        let (_, older) = self.0.history(since..s.history.end);
        json!({
            "cols": s.cols,
            "rows": s.rows,
            "lines": s.lines.iter().map(line).collect::<Value>(),
            "cursor": s.cursor.map(|(row, col)| [row, col]),
            "history_end": s.history.end,
            "older": older.iter().map(line).collect::<Value>(),
            "full_screen": s.full_screen_program,
        })
    }
}
