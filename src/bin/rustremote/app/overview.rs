//! The page beside the list when nothing is chosen: what runs, the favorites
//! and the last used sessions, or what to do with several chosen ones.

use eframe::egui;

use super::{Action, App, Selection, Typed};
use crate::store::Session;
use crate::theme::{self, Button, Icon, Kind};

/// How many favorites and last used sessions fit without scrolling.
const FEW: usize = 6;

impl App {
    pub(super) fn overview(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.add_space(if theme::mac_skin() { 6.0 } else { 22.0 });
        if self.list.marked.len() > 1 {
            return self.several(ui, actions);
        }
        if self.store.sessions.is_empty() {
            return self.first_steps(ui, actions);
        }
        let running: Vec<Session> = self.tabs.iter().map(|t| self.store.session(&t.session.id).unwrap_or(&t.session).clone()).collect();
        let mut favorites: Vec<Session> = self.store.sessions.iter().filter(|s| s.favorite).cloned().collect();
        favorites.sort_by_key(|s| s.name.to_lowercase());
        favorites.truncate(FEW);
        let recent: Vec<Session> = self.store.recent.iter().filter_map(|id| self.store.session(id)).filter(|s| !s.favorite && self.tab_of(&s.id).is_none()).take(FEW).cloned().collect();
        theme::title(ui, "Sessions");
        ui.add_space(2.0);
        theme::wrap(ui);
        theme::quiet(ui, "Double-click a session to connect. Right-click it for everything else.");
        for (name, list) in [("Open now", running), ("Favorites", favorites), ("Last used", recent)] {
            if !list.is_empty() {
                theme::section(ui, name);
                ui.push_id(name, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    self.home_rows(ui, &list, actions);
                });
            }
        }
    }

    /// Nothing saved yet: one field gets you connected.
    fn first_steps(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.spacing_mut().item_spacing.y = 8.0;
        theme::title(ui, "Connect to your first computer");
        theme::wrap(ui);
        theme::quiet(ui, "Type its name or address. What you connect to can be saved afterwards.");
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 20.0;
            use crate::store::Protocol::{Rdp, Ssh, Vnc};
            for (p, name) in [(Rdp, "RDP (Windows)"), (Vnc, "VNC (Mac or Linux screen)"), (Ssh, "SSH (terminal)")] {
                theme::radio(ui, &mut self.quick_proto, p, name);
            }
        });
        let typed = Typed::parse(&self.quick_host);
        let mut go = false;
        ui.horizontal(|ui| {
            let r = theme::Field::new(&mut self.quick_host, "Address").hint("name or IP address").width(300.0).show(ui);
            go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            go |= ui.add_enabled(typed.is_some(), Button::new(Kind::Main, "Connect")).clicked();
        });
        if !self.quick_host.trim().is_empty() && typed.is_none() {
            theme::field_note(ui, "That isn't an address. Try a name or IP address, without spaces.", true);
        }
        if let Some(t) = typed.filter(|_| go) {
            let usual = self.quick_proto;
            actions.push(Action::Connect(Typed { protocol: t.protocol.or(Some(usual)), ..t }.session(usual)));
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if ui.add(Button::new(Kind::Normal, "New session").icon(Icon::Plus)).clicked() {
                actions.push(Action::NewSession(None));
            }
            if theme::button(ui, Kind::Normal, "Import…").on_hover_text("From another computer").clicked() {
                self.transfer.ask_import();
            }
        });
        ui.add_space(6.0);
        theme::small(ui, "Computers on your Tailscale network are listed at the left by themselves. \"On this network\" there looks for Macs nearby.");
    }

    /// Several sessions are chosen.
    fn several(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        let ids: Vec<String> = self.list.marked.iter().cloned().collect();
        let live: Vec<String> = ids.iter().filter(|id| self.is_live(id)).cloned().collect();
        let idle: Vec<String> = ids.iter().filter(|id| !self.is_live(id)).cloned().collect();
        theme::title(ui, &format!("{} sessions chosen", ids.len()));
        ui.add_space(2.0);
        theme::wrap(ui);
        theme::quiet(ui, "Drag them to a folder, or right-click one of them for more.");
        ui.add_space(14.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let tall = if theme::mac_skin() { 36.0 } else { 32.0 };
            if !idle.is_empty() && ui.add(Button::new(Kind::Main, &format!("Connect {}", idle.len())).min(0.0, tall)).clicked() {
                actions.push(Action::ConnectMany(idle));
            }
            if !live.is_empty() && ui.add(Button::new(Kind::Normal, &format!("Disconnect {}", live.len())).min(0.0, tall)).clicked() {
                actions.push(Action::Disconnect(live));
            }
            if ui.add(Button::new(Kind::Quiet, &format!("Delete {}", ids.len())).min(0.0, tall)).clicked() {
                actions.push(Action::Delete(ids.clone()));
            }
            if ui.add(Button::new(Kind::Quiet, "Cancel").min(0.0, tall)).clicked() {
                self.list.marked.clear();
                self.selection = Selection::None;
            }
        });
        theme::section(ui, "Chosen");
        let mut list: Vec<Session> = ids.iter().filter_map(|id| self.store.session(id).cloned()).collect();
        list.sort_by_key(|s| s.name.to_lowercase());
        ui.spacing_mut().item_spacing.y = 0.0;
        self.home_rows(ui, &list, actions);
    }
}
