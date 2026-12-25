//! Settings > "Your devices", and what runs sync in the desktop app.

use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use eframe::egui;
use rustremote::sync::book::Kind as Item;
use rustremote::sync::desk::Old;
use rustremote::sync::service::{Around, Attention, Host, Info, Look, Service, Status};
use rustremote::sync::{Id, PORT};
use zeroize::Zeroizing;

use crate::announce::Announcement;
use crate::store::{self, Store};
use crate::tailscale::{State, Tailscale};
use crate::theme::{self, Button, Icon, Kind, NAME};
use crate::{audit, sync_vault, vault, winsec};

/// Several changes in a row go out together.
const SETTLE: Duration = Duration::from_secs(2);

struct Desktop {
    ctx: egui::Context,
}

impl Host for Desktop {
    fn vault(&self, f: Look) -> Option<Result<()>> {
        vault::with(|v| v.sync(f))
    }
    fn write(&self, path: &Path, data: &[u8]) -> Result<()> {
        winsec::write_private(path, data)
    }
    fn protect(&self, data: &[u8]) -> Option<Vec<u8>> {
        vault::dpapi_protect(data).ok()
    }
    fn unprotect(&self, data: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        vault::dpapi_unprotect(data).ok()
    }
    fn forget(&self, data: &[u8]) {
        vault::dpapi_forget_blob(data);
    }
    fn around(&self) -> Around {
        crate::tailscale::around()
    }
    fn changed(&self) {
        self.ctx.request_repaint();
    }
    fn log(&self, event: &str, detail: &str) {
        audit::log(event, detail);
    }
}

/// What other devices will call this one, unless the user types another name.
fn computer_name() -> String {
    #[cfg(windows)]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    #[cfg(not(windows))]
    let name = {
        let mut b = [0u8; 256];
        // SAFETY: the length passed is the buffer's, and the last byte stays 0.
        unsafe { libc::gethostname(b.as_mut_ptr().cast(), b.len() - 1) };
        let end = b.iter().position(|c| *c == 0).unwrap_or(0);
        String::from_utf8_lossy(&b[..end]).trim_end_matches(".local").to_string()
    };
    let name = rustremote::tailnet::shown(&name);
    if name.is_empty() { "This computer".into() } else { name }
}

/// Which part of the screen is open.
#[derive(Default, PartialEq, Clone)]
enum Page {
    #[default]
    None,
    Join,
    Remove(Id, String),
    StartOver,
    Day(u64),
}

#[derive(Default)]
pub struct Sync {
    service: Option<Arc<Service>>,
    /// `vault::WRITES` at the last update.
    seen: u64,
    changed: Option<Instant>,
    tried: Option<Instant>,

    page: Page,
    name: String,
    computer: String,
    code: String,
    joining: Option<Receiver<Result<(), String>>>,
    message: Option<(String, bool)>,
    /// Lists that need the vault, read again now and then.
    old: Option<(Instant, Vec<Old>)>,
    item: Option<(Item, String, String)>,
    versions: Vec<Old>,
    /// While a code is shown. `None` inside: the system can't.
    announced: Option<Option<Announcement>>,
    #[cfg(test)]
    pretended: Option<Status>,
}

impl Sync {
    /// Every frame, also while the vault is locked. Gives back the new
    /// contents when something came in.
    pub fn tick(&mut self, ctx: &egui::Context, unlocked: bool) -> Option<Store> {
        if !sync_vault::allowed() {
            return None;
        }
        let service = self.service.get_or_insert_with(|| Arc::new(Service::open(&store::data_dir(), Arc::new(Desktop { ctx: ctx.clone() }))));
        if !unlocked {
            (self.changed, self.old, self.item) = (None, None, None);
            self.versions.clear();
            self.code.clear();
            self.announced = None;
            // A code nobody sees any more shouldn't work either.
            service.cancel_invite();
            return None;
        }
        let st = service.status();
        match (st.code.is_some(), st.address) {
            (true, Some(at)) if self.announced.is_none() => {
                let name = st.devices.iter().find(|d| d.this).map_or("", |d| &d.name);
                self.announced = Some(Announcement::new(name, at, PORT));
            }
            (false, _) => self.announced = None,
            _ => {}
        }
        if st.code.is_some() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        let writes = vault::WRITES.load(Ordering::Relaxed);
        if writes != self.seen {
            (self.seen, self.changed) = (writes, Some(Instant::now()));
        }
        let waited = |t: Option<Instant>| t.is_none_or(|t| t.elapsed() >= SETTLE);
        let due = service.needs_update() || self.changed.is_some();
        if !due {
            return None;
        }
        if !waited(self.changed) || !waited(self.tried) {
            ctx.request_repaint_after(SETTLE);
            return None;
        }
        let out = service.update();
        (self.changed, self.tried) = (None, Some(Instant::now()));
        self.seen = vault::WRITES.load(Ordering::Relaxed);
        self.old = None;
        let out = out?.ok()?;
        if out.contents {
            audit::log("sync.received", "");
            return vault::with(|v| v.store().clone());
        }
        None
    }

    /// For pictures: nothing really runs.
    #[cfg(test)]
    pub fn pretend(&mut self, joining: bool, st: Option<Status>) {
        self.name = "Office PC".into();
        self.page = if joining { Page::Join } else { Page::None };
        self.pretended = st;
    }

    fn status(&self) -> Status {
        #[cfg(test)]
        if let Some(s) = &self.pretended {
            return s.clone();
        }
        self.service.as_ref().map(|s| s.status()).unwrap_or_default()
    }

    /// Small, and only when something needs attention. True when clicked.
    pub fn badge(&self, ui: &mut egui::Ui) -> bool {
        let Some(a) = self.status().attention else { return false };
        ui.add(Button::new(Kind::Quiet, "Your devices").icon(Icon::Warning).lesser()).on_hover_text(words(&a)).clicked()
    }

    /// Settings > "Your devices".
    pub fn section(&mut self, ui: &mut egui::Ui, store: &Store, tailscale: &Tailscale) {
        theme::section(ui, "Your devices");
        if !sync_vault::allowed() {
            theme::small(ui, "Your organization doesn't allow sharing passwords between devices.");
            return;
        }
        self.joined(ui.ctx());
        let st = self.status();
        ui.scope(|ui| {
            theme::wrap(ui);
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(a) = &st.attention {
                theme::warn(ui, words(a));
                if matches!(a, Attention::Deleted(_) | Attention::WrongCodes) && theme::button(ui, Kind::Quiet, "OK").clicked() {
                    self.act(|s| {
                        s.dismiss();
                        Ok(())
                    }, "");
                }
            }
            if matches!(st.attention, Some(Attention::RemovedBy(_))) {
                self.start_over(ui);
            } else if st.on {
                self.devices(ui, &st);
                self.invite(ui, &st);
            } else {
                self.off(ui, &st, tailscale);
            }
            if let Some((m, bad)) = &self.message {
                theme::result(ui, m, *bad);
            }
            ui.add_space(8.0);
            if st.on && theme::fold(ui, "Bring something back") {
                self.ways_back(ui, store);
            }
        });
        theme::line(ui);
    }

    fn act(&mut self, f: impl FnOnce(&Service) -> Result<()>, done: &str) {
        let Some(s) = &self.service else { return };
        self.message = match f(s) {
            Ok(()) if done.is_empty() => None,
            Ok(()) => Some((done.into(), false)),
            Err(e) => Some((format!("{e:#}"), true)),
        };
    }

    /// The answer to "Join".
    fn joined(&mut self, ctx: &egui::Context) {
        let Some(r) = self.joining.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.joining = None;
        match r {
            Ok(()) => {
                (self.page, self.message) = (Page::None, Some(("Done. Your sessions and logins are on their way.".into(), false)));
                self.code.clear();
            }
            Err(e) => self.message = Some((e, true)),
        }
        ctx.request_repaint();
    }

    fn off(&mut self, ui: &mut egui::Ui, st: &Status, tailscale: &Tailscale) {
        ui.label("Have the same sessions and logins on all your devices. They send changes directly to each other over Tailscale, encrypted. No account needed.");
        let system = if cfg!(windows) { "Windows" } else { "Your Mac" };
        theme::small(ui, format!("{system} may ask if {NAME} may accept connections. Allow it, so that your other devices can reach this computer."));
        theme::small(ui, "SSH key files, extra command options, screen sizes and app settings stay on each device.");
        if self.name.is_empty() {
            self.name = computer_name();
        }
        theme::above(ui, "Name of this device");
        theme::Field::new(&mut self.name, "Name of this device").width(260.0).show(ui);
        self.name = self.name.chars().take(60).collect();
        let busy = self.joining.is_some();
        ui.horizontal(|ui| {
            if theme::button_if(ui, !busy && !self.name.trim().is_empty(), Kind::Main, "Turn on").clicked() {
                let name = self.name.clone();
                self.page = Page::None;
                self.act(|s| s.turn_on(&name), "");
            }
            if st.devices.len() < 2 && theme::button_if(ui, !busy, Kind::Normal, "I have a code").clicked() {
                (self.page, self.message) = (Page::Join, None);
            }
        });
        if self.page == Page::Join {
            self.join(ui, tailscale);
        }
    }

    fn join(&mut self, ui: &mut egui::Ui, tailscale: &Tailscale) {
        ui.add_space(6.0);
        ui.label("On a device that already has your sessions, open Settings > Your devices > Add a device. Then choose it here and type its code.");
        let list: Vec<(String, String)> = match tailscale.state(ui.ctx()).0 {
            State::On(d) => d.into_iter().filter(|d| d.mine && d.online).map(|d| (d.name, d.ip)).collect(),
            _ => Vec::new(),
        };
        let chosen = list.iter().find(|d| d.1 == self.computer).map_or("Choose a computer", |d| &d.0);
        theme::pick_box(ui, "Computer", chosen, 260.0, |ui| {
            for (name, ip) in &list {
                if theme::item(ui, *ip == self.computer, name).clicked() {
                    self.computer = ip.clone();
                }
            }
        });
        theme::Field::new(&mut self.computer, "Tailscale address").hint("or type its Tailscale address").width(260.0).show(ui);
        let busy = self.joining.is_some();
        let r = theme::Field::new(&mut self.code, "Code").hint("Code, like 1234 5678").width(260.0).show(ui);
        self.code = self.code.chars().take(12).collect();
        let ready = !busy && self.code.bytes().filter(u8::is_ascii_digit).count() == 8;
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if busy {
            theme::working(ui, "Joining…");
            return;
        }
        ui.horizontal(|ui| {
            if theme::button_if(ui, ready, Kind::Main, "Join").clicked() || enter && ready {
                self.start_join(ui.ctx());
            }
            if theme::button(ui, Kind::Normal, "Cancel").clicked() {
                self.page = Page::None;
                self.code.clear();
            }
        });
    }

    fn start_join(&mut self, ctx: &egui::Context) {
        let Ok(at) = self.computer.trim().parse::<IpAddr>() else {
            self.message = Some(("Choose the computer first, or type its Tailscale address (100.…).".into(), true));
            return;
        };
        let Some(s) = self.service.clone() else { return };
        let (tx, rx) = channel();
        let (code, name, ctx) = (self.code.clone(), self.name.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(s.join(at, &code, &name).map_err(|e| format!("{e:#}")));
            ctx.request_repaint();
        });
        (self.joining, self.message) = (Some(rx), None);
    }

    fn devices(&mut self, ui: &mut egui::Ui, st: &Status) {
        for d in &st.devices {
            theme::row(ui, &d.name, &contact(d, now()), 100.0, |ui| {
                if !d.this && theme::button(ui, Kind::Danger, "Remove").clicked() {
                    self.page = Page::Remove(d.id, d.name.clone());
                }
            });
            theme::line(ui);
        }
        if let Page::Remove(id, name) = self.page.clone() {
            theme::warn(ui, format!("Remove \"{name}\"? It gets no more changes, but keeps what it already has. If it was lost or stolen, also change the passwords it had."));
            ui.horizontal(|ui| {
                if theme::button(ui, Kind::Danger, "Yes, remove it").clicked() {
                    self.page = Page::None;
                    self.act(|s| s.remove(id), &format!("\"{name}\" is removed. If it was lost or stolen, change the passwords it had."));
                }
                if theme::button(ui, Kind::Normal, "Cancel").clicked() {
                    self.page = Page::None;
                }
            });
        }
        theme::small(ui, if st.reachable {
            "Your other devices can reach this computer while the app is open, also when the vault is locked."
        } else {
            "Your other devices can't reach this computer now. Is Tailscale on? Changes still come in through devices that this one can reach."
        });
        if st.odd > 0 {
            theme::small(ui, format!("{} can't be shared, because they are too large.", things(st.odd)));
        }
    }

    fn invite(&mut self, ui: &mut egui::Ui, st: &Status) {
        ui.horizontal(|ui| {
            if theme::button_if(ui, st.code.is_none() && st.reachable, Kind::Main, "Add a device").on_disabled_hover_text("Turn Tailscale on first.").clicked() {
                self.act(|s| s.invite().map(|_| ()), "");
            }
            if theme::button_if(ui, st.devices.len() > 1, Kind::Normal, "Sync now").clicked() {
                self.act(|s| {
                    s.sync_now();
                    Ok(())
                }, "");
            }
            if theme::button(ui, Kind::Normal, "Turn off").on_hover_text("Nothing is sent or received any more. What is here stays.").clicked() {
                self.act(|s| s.turn_off(), "");
            }
            if st.busy {
                theme::spinner(ui);
            }
        });
        if let Some((code, left)) = &st.code {
            ui.add_space(6.0);
            ui.label("On the new device, open Settings > Your devices > I have a code. Choose this computer and type:");
            theme::code(ui, &format!("{} {}", &code[..4], &code[4..]));
            theme::small(ui, format!("{}:{:02} left", left / 60, left % 60));
            if let Some(at) = st.address {
                ui.label("An iPad on the same Wi-Fi finds this computer by itself. Anywhere else, type this address there:");
                theme::code(ui, &at.to_string());
            }
            theme::small(ui, "Only type the code on your own device. Whoever has it gets all your sessions and passwords.");
            if theme::button(ui, Kind::Normal, "Cancel").clicked() {
                self.act(|s| {
                    s.cancel_invite();
                    Ok(())
                }, "");
            }
        } else if let Some(name) = &st.added {
            theme::result(ui, format!("\"{name}\" is added."), false);
        }
    }

    fn start_over(&mut self, ui: &mut egui::Ui) {
        if self.page != Page::StartOver {
            if theme::button(ui, Kind::Normal, "Start over").clicked() {
                self.page = Page::StartOver;
            }
            return;
        }
        ui.label("This forgets your other devices. Your sessions and logins stay here. After that you can add this device again.");
        ui.horizontal(|ui| {
            if theme::button(ui, Kind::Main, "Yes, start over").clicked() {
                self.page = Page::None;
                self.act(|s| s.start_over(), "");
            }
            if theme::button(ui, Kind::Normal, "Cancel").clicked() {
                self.page = Page::None;
            }
        });
    }

    fn ways_back(&mut self, ui: &mut egui::Ui, store: &Store) {
        let Some(s) = self.service.clone() else { return };
        if self.old.as_ref().is_none_or(|o| o.0.elapsed() > Duration::from_secs(5)) {
            self.old = Some((Instant::now(), s.deleted().unwrap_or_default()));
            if let Some((kind, id, _)) = &self.item {
                self.versions = s.earlier(*kind, id).unwrap_or_default();
            }
        }
        let mut back: Option<Id> = None;
        let list = self.old.as_ref().map_or(&[][..], |o| &o.1);
        theme::strong(ui, "Deleted in the last 30 days", 14.0);
        if list.is_empty() {
            theme::small(ui, "Nothing.");
        }
        for o in list {
            let about = format!("{}deleted {} on {}, {} left", lead(&o.detail), ago(o.when, now()), o.by, days(o.days_left));
            theme::row(ui, &o.name, &about, 120.0, |ui| {
                if theme::button(ui, Kind::Normal, "Bring back").clicked() {
                    back = Some(o.version);
                }
            });
        }
        ui.add_space(8.0);
        theme::strong(ui, "Earlier versions", 14.0);
        let chosen = self.item.as_ref().map_or("Choose a session or login", |i| &i.2).to_string();
        let mut picked = None;
        theme::pick_box(ui, "Session or login", &chosen, 300.0, |ui| {
            let sessions = store.sessions.iter().map(|s| (Item::Session, s.id.clone(), s.name.clone()));
            let logins = store.credentials.iter().map(|c| (Item::Login, c.id.clone(), format!("{} (login)", c.name)));
            for i in sessions.chain(logins) {
                if theme::item(ui, self.item.as_ref() == Some(&i), &i.2).clicked() {
                    picked = Some(i);
                }
            }
        });
        if picked.is_some() {
            self.item = picked;
            self.versions.clear();
            self.old = None;
        } else if self.item.is_some() && self.versions.is_empty() {
            theme::small(ui, "There is no earlier version.");
        }
        for o in &self.versions {
            theme::row(ui, &o.name, &format!("{}saved {} on {}", lead(&o.detail), ago(o.when, now()), o.by), 120.0, |ui| {
                if theme::button(ui, Kind::Normal, "Use this one").clicked() {
                    back = Some(o.version);
                }
            });
        }
        if let Some(v) = back {
            self.old = None;
            self.act(|s| s.bring_back(v), "It's back, with its password.");
        }
        let copies = s.days();
        if !copies.is_empty() {
            ui.add_space(8.0);
            theme::strong(ui, "Everything as it was at the start of a day", 14.0);
            ui.horizontal_wrapped(|ui| {
                for d in &copies {
                    if theme::button(ui, Kind::Normal, &date(*d)).clicked() {
                        self.page = Page::Day(*d);
                    }
                }
            });
        }
        if let Page::Day(d) = self.page {
            theme::warn(ui, format!("Go back to {}? This changes all your devices. What you added since then stays.", date(d)));
            ui.horizontal(|ui| {
                if theme::button(ui, Kind::Main, "Go back").clicked() {
                    self.page = Page::None;
                    self.message = Some(match s.bring_back_day(d) {
                        Ok(n) => (format!("{} changed.", things(n)), false),
                        Err(e) => (format!("{e:#}"), true),
                    });
                }
                if theme::button(ui, Kind::Normal, "Cancel").clicked() {
                    self.page = Page::None;
                }
            });
        }
    }
}

fn words(a: &Attention) -> String {
    match a {
        Attention::RemovedBy(by) => format!("This device was removed on \"{by}\". It gets no more changes. Your sessions stay here."),
        Attention::Clock(name, minutes) => format!("The clock of \"{name}\" and the one here are {} apart. Set both to the right time, or an older change may win.", span(minutes * 60)),
        Attention::Quiet(d) => format!("No contact with your other devices for {}.", days(*d)),
        Attention::Newer(n) => format!("{} can't be shown yet. Update {NAME} on this device.", things(*n)),
        Attention::Deleted(n) => format!("{} deleted on another device. You can bring them back below for 30 days.", if *n == 1 { "1 entry was".into() } else { format!("{n} entries were") }),
        Attention::WrongCodes => "A wrong code was typed three times, so it no longer works. If that wasn't you, someone else on your Tailscale network tried.".into(),
        Attention::Problem(p) => p.clone(),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn things(n: usize) -> String {
    if n == 1 { "1 entry".into() } else { format!("{n} entries") }
}
fn days(n: u64) -> String {
    if n == 1 { "1 day".into() } else { format!("{n} days") }
}
fn lead(detail: &str) -> String {
    if detail.is_empty() { String::new() } else { format!("{detail}, ") }
}

fn span(seconds: u64) -> String {
    let some = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match seconds {
        0..3600 => some((seconds / 60).max(1), "minute"),
        3600..86400 => some(seconds / 3600, "hour"),
        _ => some(seconds / 86400, "day"),
    }
}

fn ago(when: u64, now: u64) -> String {
    match when {
        // From before the device joined: nobody knows how old it is.
        0..=1_000_000 => "earlier".into(),
        _ if now.saturating_sub(when) < 60_000 => "just now".into(),
        _ => format!("{} ago", span((now - when) / 1000)),
    }
}

fn contact(d: &Info, now: u64) -> String {
    match d.last {
        _ if d.this => "this device".into(),
        0 => "no contact yet".into(),
        t => format!("last contact {}", ago(t, now)),
    }
}

/// Days since 1970 as 2026-12-24.
fn date(day: u64) -> String {
    audit::format_time(day * 86400)[..10].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_words() {
        let now = 1_800_000_000_000;
        assert_eq!(ago(now - 5_000, now), "just now");
        assert_eq!(ago(now + 5_000_000, now), "just now", "a clock that is ahead");
        assert_eq!(ago(now - 60_000, now), "1 minute ago");
        assert_eq!(ago(now - 7_300_000, now), "2 hours ago");
        assert_eq!(ago(now - 3 * 86_400_000, now), "3 days ago");
        assert_eq!(ago(1, now), "earlier");
        assert_eq!(date(20_811), "2026-12-24");
        assert!(!computer_name().is_empty());
    }

    /// Every state can be drawn, without a service and with one.
    #[test]
    fn every_page_draws() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut s = Sync::default();
        let mut store = Store::default();
        store.sessions.push(Default::default());
        store.credentials.push(Default::default());
        let id = [1; 16];
        let info = |this, last| Info { id, name: "Device".into(), this, last };
        let states = [
            Status::default(),
            Status { on: true, devices: vec![info(true, 0), info(false, 0), info(false, now())], code: Some(("12345678".into(), 61)), busy: true, odd: 1, ..Default::default() },
            Status { on: true, added: Some("Pad".into()), reachable: true, address: Some("100.64.0.1".parse().unwrap()), code: Some(("12345678".into(), 5)), ..Default::default() },
        ];
        for st in &states {
            for page in [Page::None, Page::Join, Page::Remove(id, "X".into()), Page::StartOver, Page::Day(20_811)] {
                s.page = page;
                let _ = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        s.off(ui, st, &Tailscale::default());
                        s.devices(ui, st);
                        s.invite(ui, st);
                        s.start_over(ui);
                        s.ways_back(ui, &store);
                        s.badge(ui);
                    });
                });
            }
        }
        for a in [Attention::RemovedBy("A".into()), Attention::Clock("A".into(), 90), Attention::Quiet(1), Attention::Newer(2), Attention::Deleted(1), Attention::WrongCodes, Attention::Problem("P".into())] {
            let w = words(&a);
            assert!(w.ends_with(['.', 'P']) && w.len() < 200, "{w}");
        }
    }
}
