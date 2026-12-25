//! Settings > "Your devices", and what runs sync in the desktop app.

use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use eframe::egui::{self, Color32, RichText};
use rustremote::sync::book::Kind;
use rustremote::sync::desk::Old;
use rustremote::sync::service::{Attention, Host, Info, Look, Service, Status};
use rustremote::sync::Id;
use zeroize::Zeroizing;

use crate::store::{self, Store};
use crate::tailscale::{State, Tailscale};
use crate::{audit, sync_vault, vault, winsec};

/// `theme::NAME` once the new screens are merged.
const NAME: &str = "RustRemote";
const AMBER: Color32 = Color32::from_rgb(230, 170, 60);
const RED: Color32 = Color32::from_rgb(235, 90, 90);
const GREEN: Color32 = Color32::from_rgb(110, 200, 120);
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
    fn addresses(&self) -> Vec<IpAddr> {
        crate::tailscale::own_addresses()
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
    item: Option<(Kind, String, String)>,
    versions: Vec<Old>,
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
            return None;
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

    fn status(&self) -> Status {
        self.service.as_ref().map(|s| s.status()).unwrap_or_default()
    }

    /// Small, and only when something needs attention. True when clicked.
    pub fn badge(&self, ui: &mut egui::Ui) -> bool {
        let Some(a) = self.status().attention else { return false };
        ui.small_button(RichText::new("⚠ Your devices").color(AMBER)).on_hover_text(words(&a)).clicked()
    }

    /// Settings > "Your devices".
    pub fn section(&mut self, ui: &mut egui::Ui, store: &Store, tailscale: &Tailscale) {
        ui.add_space(12.0);
        ui.strong("Your devices");
        ui.separator();
        if !sync_vault::allowed() {
            ui.weak("Your organization's policy doesn't allow sharing passwords between devices.");
            return;
        }
        self.joined(ui.ctx());
        let st = self.status();
        if let Some(a) = &st.attention {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(AMBER, words(a));
                if matches!(a, Attention::Deleted(_) | Attention::WrongCodes) && ui.small_button("OK").clicked() {
                    self.act(|s| {
                        s.dismiss();
                        Ok(())
                    }, "");
                }
            });
        }
        let removed = matches!(st.attention, Some(Attention::RemovedBy(_)));
        if removed {
            self.start_over(ui);
        } else if st.on {
            self.devices(ui, &st);
            self.invite(ui, &st);
            self.ways_back(ui, store);
        } else {
            self.off(ui, &st, tailscale);
        }
        if let Some((m, bad)) = &self.message {
            ui.colored_label(if *bad { RED } else { GREEN }, m);
        }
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
        let ask = if cfg!(windows) { "Windows may ask if" } else { "Your Mac may ask if" };
        ui.weak(format!("{ask} {NAME} may accept connections. Allow it, so that your other devices can reach this computer."));
        ui.weak("SSH key files, extra command options, screen sizes and app settings stay on each device.");
        if self.name.is_empty() {
            self.name = computer_name();
        }
        ui.horizontal(|ui| {
            ui.label("Name of this device:");
            ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(60).desired_width(200.0));
        });
        let busy = self.joining.is_some();
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy && !self.name.trim().is_empty(), egui::Button::new("Turn on")).clicked() {
                let name = self.name.clone();
                self.page = Page::None;
                self.act(|s| s.turn_on(&name), "");
            }
            if st.devices.len() < 2 && ui.add_enabled(!busy, egui::Button::new("I have a code")).clicked() {
                (self.page, self.message) = (Page::Join, None);
            }
        });
        if self.page == Page::Join {
            self.join(ui, tailscale);
        }
    }

    fn join(&mut self, ui: &mut egui::Ui, tailscale: &Tailscale) {
        ui.label("On a device that already has your sessions, open Settings > Your devices > Add a device. Then choose it here and type its code.");
        let list = match tailscale.state(ui.ctx()).0 {
            State::On(d) => d.into_iter().filter(|d| d.mine && d.online).map(|d| (d.name, d.ip)).collect(),
            _ => Vec::new(),
        };
        ui.horizontal(|ui| {
            ui.label("Computer:");
            let chosen = list.iter().find(|d| d.1 == self.computer).map_or("Choose", |d| &d.0);
            egui::ComboBox::from_id_salt("sync-computer").selected_text(chosen).show_ui(ui, |ui| {
                for (name, ip) in &list {
                    ui.selectable_value(&mut self.computer, ip.clone(), name);
                }
            });
            ui.add(egui::TextEdit::singleline(&mut self.computer).hint_text("or its Tailscale address").desired_width(180.0));
        });
        let busy = self.joining.is_some();
        ui.horizontal(|ui| {
            ui.label("Code:");
            let r = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut self.code).hint_text("1234 5678").char_limit(12).desired_width(120.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ready = !busy && self.code.bytes().filter(u8::is_ascii_digit).count() == 8;
            if ui.add_enabled(ready, egui::Button::new("Join")).clicked() || enter && ready {
                self.start_join(ui.ctx());
            }
            if busy {
                ui.spinner();
            } else if ui.button("Cancel").clicked() {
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
        egui::Grid::new("sync-devices").num_columns(3).spacing([24.0, 6.0]).show(ui, |ui| {
            for d in &st.devices {
                ui.label(&d.name);
                ui.weak(contact(d, now()));
                if !d.this && ui.small_button("Remove").clicked() {
                    self.page = Page::Remove(d.id, d.name.clone());
                }
                ui.end_row();
            }
        });
        if let Page::Remove(id, name) = self.page.clone() {
            ui.colored_label(AMBER, format!("Remove \"{name}\"? It gets no more changes, but keeps what it already has. If it was lost or stolen, also change the passwords it had."));
            ui.horizontal(|ui| {
                if ui.button("Remove").clicked() {
                    self.page = Page::None;
                    self.act(|s| s.remove(id), &format!("\"{name}\" is removed. If it was lost or stolen, change the passwords it had."));
                }
                if ui.button("Cancel").clicked() {
                    self.page = Page::None;
                }
            });
        }
        ui.weak(if st.reachable {
            "Your other devices can reach this computer while the app is open, also when the vault is locked."
        } else {
            "Your other devices can't reach this computer now. Is Tailscale on? Changes still come in through devices that this one can reach."
        });
        if st.odd > 0 {
            ui.weak(format!("{} can't be shared, because they are too large.", things(st.odd)));
        }
    }

    fn invite(&mut self, ui: &mut egui::Ui, st: &Status) {
        ui.horizontal(|ui| {
            if ui.add_enabled(st.code.is_none(), egui::Button::new("Add a device")).clicked() {
                self.act(|s| s.invite().map(|_| ()), "");
            }
            if ui.add_enabled(st.devices.len() > 1, egui::Button::new("Sync now")).clicked() {
                self.act(|s| {
                    s.sync_now();
                    Ok(())
                }, "");
            }
            if ui.button("Turn off").on_hover_text("Nothing is sent or received any more. What is here stays.").clicked() {
                self.act(|s| s.turn_off(), "");
            }
            if st.busy {
                ui.spinner();
            }
        });
        if let Some((code, left)) = &st.code {
            ui.label("On the new device, open Settings > Your devices > I have a code. Choose this computer and type:");
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} {}", &code[..4], &code[4..])).monospace().size(26.0).strong());
                ui.weak(format!("{}:{:02} left", left / 60, left % 60));
                if ui.button("Cancel").clicked() {
                    self.act(|s| {
                        s.cancel_invite();
                        Ok(())
                    }, "");
                }
            });
            ui.weak("Only type it on your own device. Whoever has it gets all your sessions and passwords.");
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        } else if let Some(name) = &st.added {
            ui.colored_label(GREEN, format!("\"{name}\" is added."));
        }
    }

    fn start_over(&mut self, ui: &mut egui::Ui) {
        if self.page != Page::StartOver {
            if ui.button("Start over").clicked() {
                self.page = Page::StartOver;
            }
            return;
        }
        ui.label("This forgets your other devices. Your sessions and logins stay here. After that you can add this device again.");
        ui.horizontal(|ui| {
            if ui.button("Start over").clicked() {
                self.page = Page::None;
                self.act(|s| s.start_over(), "");
            }
            if ui.button("Cancel").clicked() {
                self.page = Page::None;
            }
        });
    }

    fn ways_back(&mut self, ui: &mut egui::Ui, store: &Store) {
        ui.collapsing("Bring something back", |ui| {
            let Some(s) = self.service.clone() else { return };
            if self.old.as_ref().is_none_or(|o| o.0.elapsed() > Duration::from_secs(5)) {
                self.old = Some((Instant::now(), s.deleted().unwrap_or_default()));
                if let Some((kind, id, _)) = &self.item {
                    self.versions = s.earlier(*kind, id).unwrap_or_default();
                }
            }
            let mut back: Option<Id> = None;
            let list = self.old.as_ref().map_or(&[][..], |o| &o.1);
            ui.label("Deleted in the last 30 days:");
            if list.is_empty() {
                ui.weak("Nothing.");
            }
            for o in list {
                ui.horizontal(|ui| {
                    if ui.small_button("Bring back").clicked() {
                        back = Some(o.version);
                    }
                    ui.label(&o.name);
                    ui.weak(format!("{}deleted {} on {}, {} left", lead(&o.detail), ago(o.when, now()), o.by, days(o.days_left)));
                });
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Earlier versions of:");
                let chosen = self.item.as_ref().map_or("Choose", |i| &i.2).to_string();
                let before = self.item.clone();
                egui::ComboBox::from_id_salt("sync-item").selected_text(chosen).height(300.0).show_ui(ui, |ui| {
                    let sessions = store.sessions.iter().map(|s| (Kind::Session, s.id.clone(), s.name.clone()));
                    let logins = store.credentials.iter().map(|c| (Kind::Login, c.id.clone(), format!("{} (login)", c.name)));
                    for i in sessions.chain(logins) {
                        let text = i.2.clone();
                        ui.selectable_value(&mut self.item, Some(i), text);
                    }
                });
                if self.item != before {
                    self.old = None;
                }
            });
            if self.item.is_some() && self.old.is_some() && self.versions.is_empty() {
                ui.weak("There is no earlier version.");
            }
            for o in &self.versions {
                ui.horizontal(|ui| {
                    if ui.small_button("Use this one").clicked() {
                        back = Some(o.version);
                    }
                    ui.label(&o.name);
                    ui.weak(format!("{}saved {} on {}", lead(&o.detail), ago(o.when, now()), o.by));
                });
            }
            if let Some(v) = back {
                self.old = None;
                self.act(|s| s.bring_back(v), "It's back, with its password.");
            }
            ui.add_space(6.0);
            let copies = s.days();
            if !copies.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Everything as it was at the start of:");
                    for d in &copies {
                        if ui.small_button(date(*d)).clicked() {
                            self.page = Page::Day(*d);
                        }
                    }
                });
            }
            if let Page::Day(d) = self.page {
                ui.colored_label(AMBER, format!("Go back to {}? This changes all your devices. What you added since then stays.", date(d)));
                ui.horizontal(|ui| {
                    if ui.button("Go back").clicked() {
                        self.page = Page::None;
                        self.message = Some(match s.bring_back_day(d) {
                            Ok(n) => (format!("{} changed.", things(n)), false),
                            Err(e) => (format!("{e:#}"), true),
                        });
                    }
                    if ui.button("Cancel").clicked() {
                        self.page = Page::None;
                    }
                });
            }
        });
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
        let mut s = Sync::default();
        let mut store = Store::default();
        store.sessions.push(Default::default());
        store.credentials.push(Default::default());
        let id = [1; 16];
        let info = |this, last| Info { id, name: "Device".into(), this, last };
        let states = [
            Status::default(),
            Status { on: true, devices: vec![info(true, 0), info(false, 0), info(false, now())], code: Some(("12345678".into(), 61)), busy: true, odd: 1, ..Default::default() },
            Status { on: true, added: Some("Pad".into()), reachable: true, ..Default::default() },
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
