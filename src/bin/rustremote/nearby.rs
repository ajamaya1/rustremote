//! The "On this network" list in the side panel. Looks only when the user
//! clicks the button, and keeps nothing.

use std::sync::{Arc, Mutex};

use eframe::egui;
use rustremote::nearby::{find, Found};

use crate::store::{Protocol, Session};
use crate::theme::{self, Entry, Kind, Light};

#[derive(Default)]
struct Inner {
    busy: bool,
    /// `None` until the first search; `Err` if the network couldn't be asked.
    found: Option<Result<Vec<Found>, ()>>,
}

#[derive(Default, Clone)]
pub struct Nearby(Arc<Mutex<Inner>>);

/// What the user wants to do with a computer in the list.
pub enum Chosen {
    Connect(Session),
    Save(Session),
}

/// Without a login: anyone on the network can use any name, so a saved one is
/// never picked by it.
fn session(f: &Found) -> Session {
    Session { name: f.name.clone(), host: f.ip.to_string(), port: f.port, protocol: Protocol::from(f.kind), ..Session::default() }
}

impl Nearby {
    fn look(&self, ctx: &egui::Context) {
        self.0.lock().unwrap().busy = true;
        let (me, ctx) = (self.0.clone(), ctx.clone());
        std::thread::spawn(move || {
            let found = find().map_err(|_| ());
            *me.lock().unwrap() = Inner { busy: false, found: Some(found) };
            ctx.request_repaint();
        });
    }

    /// With computers already found, for pictures.
    #[cfg(test)]
    pub fn pretend(found: Vec<Found>) -> Self {
        Self(Arc::new(Mutex::new(Inner { busy: false, found: Some(Ok(found)) })))
    }

    /// `q`: what is searched for. Also returns whether a menu is open.
    pub fn list(&self, ui: &mut egui::Ui, q: &str) -> (Option<Chosen>, bool) {
        let (mut chosen, mut menus) = (None, false);
        let (_, open) = theme::folder_row(ui, "nearby", "On this network", None, false);
        if !open {
            return (None, false);
        }
        let (busy, found) = {
            let i = self.0.lock().unwrap();
            (i.busy, i.found.clone())
        };
        if let Some(Ok(v)) = &found {
            for (n, f) in v.iter().enumerate().filter(|(_, f)| q.is_empty() || f.name.to_lowercase().contains(q)) {
                let kind = Protocol::from(f.kind).label();
                // One computer can offer more than one way in.
                let twice = v.iter().filter(|o| o.name == f.name).count() > 1;
                let name = if twice { format!("{} ({kind})", f.name) } else { f.name.clone() };
                let e = Entry { name: &name, light: Some(Light::Off), kind: if twice { "" } else { kind }, state: "Not connected", chosen: false, faint: false };
                let r = theme::entry(ui, egui::Id::new(("nearby", n)), &e).on_hover_text(format!("{kind}  {}\nDouble-click to connect", f.ip));
                if r.double_clicked() || (r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    chosen = Some(Chosen::Connect(session(f)));
                }
                menus |= theme::menu(&r, |ui| {
                    if theme::menu_item(ui, "Connect") {
                        chosen = Some(Chosen::Connect(session(f)));
                    }
                    if theme::menu_item(ui, "Save as session") {
                        chosen = Some(Chosen::Save(session(f)));
                    }
                });
            }
        }
        theme::note(ui, |ui| {
            match &found {
                _ if busy => {}
                None => {
                    theme::small(ui, "Finds Macs with Screen Sharing or Remote Login turned on. Windows PCs don't announce themselves.");
                }
                Some(Err(())) => {
                    theme::small(ui, "Couldn't search this network.");
                }
                Some(Ok(v)) if v.is_empty() => {
                    theme::small(ui, "No computers found.");
                    if cfg!(target_os = "macos") {
                        theme::small(ui, format!("Check that {} is allowed in System Settings > Privacy & Security > Local Network.", theme::NAME));
                    }
                }
                Some(Ok(_)) => {}
            }
            if busy {
                theme::working(ui, "Looking…");
            } else if theme::button(ui, Kind::Normal, if found.is_some() { "Look again" } else { "Look for computers" }).clicked() {
                self.look(ui.ctx());
            }
        });
        (chosen, menus)
    }
}
