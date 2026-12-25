//! The "On this network" list in the side panel. Looks only when the user
//! clicks the button, and keeps nothing.

use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText};
use rustremote::nearby::{find, Found};

use crate::store::{Protocol, Session};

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

    pub fn list(&self, ui: &mut egui::Ui) -> Option<Chosen> {
        let mut chosen = None;
        ui.add_space(10.0);
        egui::CollapsingHeader::new(RichText::new("📡 On this network").strong()).default_open(false).show(ui, |ui| {
            let (busy, found) = {
                let i = self.0.lock().unwrap();
                (i.busy, i.found.clone())
            };
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Looking...");
                });
            } else if ui.button(if found.is_some() { "Look again" } else { "Look for computers" }).clicked() {
                self.look(ui.ctx());
            }
            match &found {
                None => {
                    ui.weak("Finds Macs with Screen Sharing or\nRemote Login turned on. Windows PCs\ndon't announce themselves.");
                }
                Some(Err(())) => {
                    ui.weak("Couldn't search this network.");
                }
                Some(Ok(v)) if v.is_empty() && !busy => {
                    ui.weak("No computers found.");
                    if cfg!(target_os = "macos") {
                        ui.weak("Check that RustRemote is allowed in\nSystem Settings > Privacy & Security >\nLocal Network.");
                    }
                }
                Some(Ok(v)) => {
                    for (n, f) in v.iter().enumerate() {
                        ui.push_id(n, |ui| {
                            let r = ui
                                .horizontal(|ui| {
                                    ui.label(RichText::new(Protocol::from(f.kind).label()).small().monospace().weak());
                                    ui.selectable_label(false, &f.name)
                                })
                                .inner
                                .on_hover_text(format!("{}\nDouble-click to connect", f.ip));
                            if r.double_clicked() {
                                chosen = Some(Chosen::Connect(session(f)));
                            }
                            r.context_menu(|ui| {
                                if ui.button("▶ Connect").clicked() {
                                    chosen = Some(Chosen::Connect(session(f)));
                                    ui.close_menu();
                                }
                                if ui.button("➕ Save as session").clicked() {
                                    chosen = Some(Chosen::Save(session(f)));
                                    ui.close_menu();
                                }
                            });
                        });
                    }
                }
            }
        });
        chosen
    }
}
