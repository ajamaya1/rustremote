//! Pictures of every screen, light and dark, small and large, in
//! the look of Windows and of the Mac, with made-up data. Drawn without a
//! window, so also on a Mac whose screen is locked.
//!
//! `RR_SHOTS=<folder> cargo test --release take_pictures -- --ignored`
//! (RR_ONLY: only names that contain this.)

use super::*;
use crate::tailscale::{Device, State as Net};
use crate::vault::{self, KdfParams, Vault};
use egui::{pos2, vec2, Color32, Rect};
use std::path::Path;

const CHILD: &str = "RUSTREMOTE_SHOTS_CHILD";

/// Saves a picture as PNG.
fn png(path: &Path, [w, h]: [usize; 2], pixels: &[Color32]) {
    use std::io::Write;
    fn crc(d: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in d {
            c ^= *b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    let mut raw = Vec::new();
    for line in pixels.chunks(w) {
        raw.push(0);
        line.iter().for_each(|p| raw.extend([p.r(), p.g(), p.b()]));
    }
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&raw).unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |t: &[u8], d: &[u8]| {
        out.extend((d.len() as u32).to_be_bytes());
        let body = [t, d].concat();
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    };
    let mut ihdr = [(w as u32).to_be_bytes(), (h as u32).to_be_bytes()].concat();
    ihdr.extend([8, 2, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z.finish().unwrap());
    chunk(b"IEND", &[]);
    std::fs::write(path, out).unwrap();
}

/// What the graphics card does with egui's triangles, slowly.
#[derive(Default)]
struct Screen {
    textures: HashMap<egui::TextureId, egui::ColorImage>,
}

impl Screen {
    fn load(&mut self, delta: &egui::TexturesDelta) {
        for (id, d) in &delta.set {
            let image = match &d.image {
                egui::ImageData::Color(c) => (**c).clone(),
                egui::ImageData::Font(f) => egui::ColorImage { size: f.size, pixels: f.srgba_pixels(None).collect() },
            };
            match d.pos {
                None => {
                    self.textures.insert(*id, image);
                }
                Some([x, y]) => {
                    let whole = self.textures.get_mut(id).unwrap();
                    let wide = whole.size[0];
                    for (row, line) in image.pixels.chunks(image.size[0]).enumerate() {
                        let at = (y + row) * wide + x;
                        whole.pixels[at..at + line.len()].copy_from_slice(line);
                    }
                }
            }
        }
    }

    fn draw(&self, shapes: &[egui::ClippedPrimitive], [w, h]: [usize; 2], scale: f32) -> Vec<Color32> {
        let mut out = vec![Color32::BLACK; w * h];
        for s in shapes {
            let egui::epaint::Primitive::Mesh(m) = &s.primitive else { continue };
            let tex = &self.textures[&m.texture_id];
            let clip = |v: f32, max: usize| (v * scale).round().clamp(0.0, max as f32) as i32;
            let (cx0, cx1) = (clip(s.clip_rect.left(), w), clip(s.clip_rect.right(), w));
            let (cy0, cy1) = (clip(s.clip_rect.top(), h), clip(s.clip_rect.bottom(), h));
            for t in m.indices.chunks(3) {
                let mut v = [&m.vertices[t[0] as usize], &m.vertices[t[1] as usize], &m.vertices[t[2] as usize]];
                let cross = |a: egui::Pos2, b: egui::Pos2, p: egui::Pos2| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
                let p = |v: &egui::epaint::Vertex| pos2(v.pos.x * scale, v.pos.y * scale);
                let mut area = cross(p(v[0]), p(v[1]), p(v[2]));
                if area < 0.0 {
                    v.swap(1, 2);
                    area = -area;
                }
                if area < 1e-6 {
                    continue;
                }
                let q = [p(v[0]), p(v[1]), p(v[2])];
                let lo = |f: fn(&egui::Pos2) -> f32| q.iter().map(f).fold(f32::MAX, f32::min).floor() as i32;
                let hi = |f: fn(&egui::Pos2) -> f32| q.iter().map(f).fold(f32::MIN, f32::max).ceil() as i32;
                // A pixel on the edge of two triangles belongs to one of them.
                let owns = |a: egui::Pos2, b: egui::Pos2| (a.y == b.y && b.x > a.x) || b.y < a.y;
                let own = [owns(q[1], q[2]), owns(q[2], q[0]), owns(q[0], q[1])];
                for y in lo(|p| p.y).max(cy0)..hi(|p| p.y).min(cy1) {
                    for x in lo(|p| p.x).max(cx0)..hi(|p| p.x).min(cx1) {
                        let c = pos2(x as f32 + 0.5, y as f32 + 0.5);
                        let k = [cross(q[1], q[2], c), cross(q[2], q[0], c), cross(q[0], q[1], c)];
                        if (0..3).any(|i| k[i] < 0.0 || (k[i] == 0.0 && !own[i])) {
                            continue;
                        }
                        let k = k.map(|k| k / area);
                        let mix = |f: &dyn Fn(&egui::epaint::Vertex) -> f32| (0..3).map(|i| k[i] * f(v[i])).sum::<f32>();
                        let at = |n: usize, side: usize| {
                            let u = mix(&|v| if n == 0 { v.uv.x } else { v.uv.y }) * side as f32 - 0.5;
                            let u = u.clamp(0.0, side as f32 - 1.0);
                            (u.floor() as usize, (u.floor() as usize + 1).min(side - 1), u.fract())
                        };
                        let ((x0, x1, fx), (y0, y1, fy)) = (at(0, tex.size[0]), at(1, tex.size[1]));
                        let dst = &mut out[y as usize * w + x as usize];
                        let texel = |ch: usize| {
                            let g = |x: usize, y: usize| f32::from(tex.pixels[y * tex.size[0] + x].to_array()[ch]);
                            let (a, b) = (g(x0, y0) * (1.0 - fx) + g(x1, y0) * fx, g(x0, y1) * (1.0 - fx) + g(x1, y1) * fx);
                            (a * (1.0 - fy) + b * fy) / 255.0
                        };
                        let src: Vec<f32> = (0..4).map(|ch| mix(&|v| f32::from(v.color.to_array()[ch])) * texel(ch)).collect();
                        let blend = |ch: usize| (src[ch] + f32::from(dst.to_array()[ch]) * (1.0 - src[3] / 255.0)).round().clamp(0.0, 255.0) as u8;
                        *dst = Color32::from_rgb(blend(0), blend(1), blend(2));
                    }
                }
            }
        }
        out
    }
}

/// A connection that only looks like one.
struct Fake(TabStatus, Option<&'static str>);

impl TabSession for Fake {
    fn ui(&mut self, ui: &mut egui::Ui, _: &TabHost) {
        let (r, p) = (ui.available_rect_before_wrap(), ui.painter().clone());
        let p = p.with_clip_rect(r);
        p.rect_filled(r, 0.0, Color32::from_rgb(0x33, 0x4a, 0x63));
        let win = Rect::from_min_size(r.min + vec2(60.0, 44.0), vec2(460.0, 280.0));
        p.rect_filled(win, 6.0, Color32::from_rgb(0xf4, 0xf5, 0xf7));
        p.rect_filled(win.with_max_y(win.top() + 30.0), 6.0, Color32::from_rgb(0xdf, 0xe4, 0xea));
        p.rect_filled(r.with_min_y(r.bottom() - 40.0), 0.0, Color32::from_rgb(0x22, 0x2c, 0x38));
    }
    fn status(&self) -> TabStatus {
        self.0.clone()
    }
    fn note(&self) -> Option<&'static str> {
        self.1
    }
    fn fill_target(&mut self) -> Result<rustremote::fill::Target, String> {
        Ok(rustremote::fill::Target { link: 1, way: rustremote::fill::Way::Characters, asks: true })
    }
    fn disconnect(&mut self) {}
}

fn session(name: &str, group: &str, protocol: Protocol, host: &str) -> Session {
    Session { id: store::new_id(), name: name.into(), group: group.into(), protocol, host: host.into(), port: protocol.default_port(), username: "alex".into(), ..Session::default() }
}

fn sample() -> Store {
    let work = Credential { name: "Work login".into(), username: "alex".into(), ..Default::default() };
    let home = Credential { name: "Home login".into(), username: "alex".into(), ..Default::default() };
    let mut office = session("Office PC", "Office", Protocol::Rdp, "office-pc.example.com");
    office.credential_id = Some(work.id.clone());
    office.notes = "Second floor, next to the printer.".into();
    Store {
        sessions: vec![
            office,
            session("File server", "Office", Protocol::Rdp, "files.example.com"),
            session("Build box", "Office", Protocol::Ssh, "build.example.com"),
            session("Mac mini", "Home", Protocol::Vnc, "mac-mini.example.com"),
            session("Media PC", "Home", Protocol::Rdp, "media.example.com"),
            session("Cloud desktop", "Cloud", Protocol::CloudPc, ""),
        ],
        credentials: vec![work, home],
        ..Default::default()
    }
}

fn devices() -> Net {
    let d = |name: &str, ip: &str, protocol, online| Device { name: name.into(), known_as: vec![name.into()], ip: ip.into(), protocol, online, mine: true };
    Net::On(vec![d("laptop", "100.64.0.12", Protocol::Rdp, true), d("nas", "100.64.0.20", Protocol::Ssh, false)])
}

fn found() -> crate::nearby::Nearby {
    let f = |name: &str, last, kind, port| rustremote::nearby::Found { name: name.into(), ip: std::net::Ipv4Addr::new(192, 0, 2, last), port, kind };
    use rustremote::tailnet::Kind;
    crate::nearby::Nearby::pretend(vec![f("Studio Mac", 21, Kind::Vnc, 5900), f("Studio Mac", 21, Kind::Ssh, 22), f("raspberry", 34, Kind::Ssh, 22)])
}

/// A Windows 365 tab as far as it can be drawn without a web page.
#[cfg(any(windows, target_os = "macos"))]
struct Web(crate::cloud_rules::Page);

#[cfg(any(windows, target_os = "macos"))]
impl TabSession for Web {
    fn ui(&mut self, ui: &mut egui::Ui, _: &TabHost) {
        self.0.toolbar(ui, true, true);
        crate::cloud_rules::waiting(ui, ui.available_rect_before_wrap(), "Opening Windows 365…");
    }
    fn status(&self) -> TabStatus {
        self.0.status.borrow().clone()
    }
    fn disconnect(&mut self) {}
}

/// One picture: the scene is set, then the app is drawn until it stands still.
struct Studio {
    app: App,
    ctx: egui::Context,
    screen: Screen,
    size: egui::Vec2,
    scale: f32,
    time: f64,
    /// Draw this session's own window instead of the main one.
    own: Option<egui::ViewportId>,
    /// How much time passes between two frames.
    step: f64,
}

#[path = "app/flows_tests.rs"]
mod flows;

impl Studio {
    fn new(mac: bool, dark: bool, scale: f32, size: egui::Vec2) -> Self {
        theme::MAC_SKIN.set(mac);
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
        let mut app = App::with_window(ctx.clone(), 0);
        app.gate.pretend(true);
        app.own_title = !mac;
        app.store = vault::with(|v| v.store().clone()).unwrap();
        app.edit_settings = app.store.settings.clone();
        app.shown_tailscale = Some(devices());
        Self { app, ctx, screen: Screen::default(), size, scale, time: 0.0, own: None, step: 0.5 }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.time += self.step;
        let modifiers = events.iter().find_map(|e| match e {
            egui::Event::PointerButton { modifiers, .. } | egui::Event::Key { modifiers, .. } => Some(*modifiers),
            _ => None,
        });
        let mut input = egui::RawInput { modifiers: modifiers.unwrap_or_default(), screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), self.size)), time: Some(self.time), events, focused: true, ..Default::default() };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(self.scale);
        let (app, own) = (&mut self.app, self.own);
        let out = self.ctx.run(input, |ctx| match own {
            Some(id) => own_windows::draw(ctx, id),
            None => app.draw(ctx, None),
        });
        self.screen.load(&out.textures_delta);
        out
    }

    fn click(&mut self, at: egui::Pos2, button: egui::PointerButton) {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        // Until the tooltip stands still.
        (0..3).for_each(|_| drop(self.frame(vec![])));
        for pressed in [true, false] {
            self.frame(vec![egui::Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::NONE }]);
        }
    }

    /// Where this text was drawn last.
    fn find(&mut self, text: &str) -> egui::Pos2 {
        let out = self.frame(vec![]);
        let at = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.pos + t.galley.size() / 2.0),
            _ => None,
        });
        at.unwrap_or_else(|| panic!("\"{text}\" isn't on screen"))
    }

    fn save(&mut self, path: &Path) {
        (0..6).for_each(|_| drop(self.frame(vec![])));
        let out = self.frame(vec![]);
        let shapes = self.ctx.tessellate(out.shapes, self.scale);
        let size = [(self.size.x * self.scale).round() as usize, (self.size.y * self.scale).round() as usize];
        png(path, size, &self.screen.draw(&shapes, size, self.scale));
    }

    fn id(&self, name: &str) -> String {
        self.app.store.sessions.iter().find(|s| s.name == name).unwrap().id.clone()
    }

    fn pick(&mut self, name: &str) {
        self.app.select(Selection::Session(self.id(name)));
    }

    fn open(&mut self, name: &str, status: TabStatus, note: Option<&'static str>) {
        let session = self.app.store.sessions.iter().find(|s| s.name == name).unwrap().clone();
        self.app.tabs.push(OpenTab { saved_host: session.host.clone(), session, inner: Box::new(Fake(status, note)), logged: "" });
    }
}

impl Studio {
    /// A session in its own window.
    fn own_window(&mut self, status: TabStatus, note: Option<&'static str>) {
        self.open("Mac mini", status, note);
        let last = self.app.tabs.len() - 1;
        self.app.change_place(last);
        self.own = self.app.tabs[last].inner.window();
    }
}

/// A session to type into, and a password manager that isn't one.
fn fill_scene(s: &mut Studio, slow: Option<Duration>) {
    use logins::tests::{item, login, pretend, Script};
    let items = vec![item("Domain admin", "alex.admin", "IT"), item("Router", "admin", "Home"), item("Build server", "deploy", "IT")];
    s.app.store.credentials[0].link = Some(items[0].link.clone());
    pretend(&mut s.app, Script { items, login: Some(login("alex", "made-up")), slow: slow.unwrap_or_default(), ..Default::default() });
    s.open("Office PC", TabStatus::Connected, None);
    s.app.active_tab = Some(0);
}

type Scene = (&'static str, f32, fn(&mut Studio));

const TALL: f32 = 1500.0;
const SCENES: &[Scene] = &[
    ("sessions", 760.0, |s| {
        s.open("Mac mini", TabStatus::Connected, None);
        s.pick("Office PC");
    }),
    ("sessions-not-saved", 760.0, |s| {
        s.pick("Office PC");
        s.app.edit_session.as_mut().unwrap().name = "Office PC 2".into();
    }),
    ("options-rdp", TALL, |s| {
        s.pick("Media PC");
        theme::set_fold(&s.ctx, "RDP options", true);
    }),
    ("options-vnc", 1200.0, |s| {
        s.pick("Mac mini");
        theme::set_fold(&s.ctx, "VNC options", true);
    }),
    ("options-ssh", TALL, |s| {
        s.pick("Build box");
        theme::set_fold(&s.ctx, "SSH options", true);
    }),
    ("options-365", 760.0, |s| {
        s.pick("Cloud desktop");
        theme::set_fold(&s.ctx, "Windows 365 options", true);
    }),
    ("connected", 760.0, |s| {
        s.open("Office PC", TabStatus::Connected, None);
        s.open("Mac mini", TabStatus::Connected, Some("Live video"));
        s.open("Build box", TabStatus::Reconnecting("attempt 2".into()), None);
        s.app.active_tab = Some(1);
    }),
    ("on-this-network", 760.0, |s| {
        s.pick("Office PC");
        s.app.nearby = found();
        let at = s.find("On this network");
        s.click(at, egui::PointerButton::Primary);
    }),
    #[cfg(any(windows, target_os = "macos"))]
    ("windows-365", 760.0, |s| {
        s.open("Cloud desktop", TabStatus::Connecting, None);
        s.app.tabs[0].inner = Box::new(Web(crate::cloud_rules::Page::new(&s.ctx)));
        s.app.active_tab = Some(0);
    }),
    ("connection-ended", 760.0, |s| {
        s.open("Office PC", TabStatus::Closed(Some("The computer didn't answer. Is it on, and on this network?".into())), None);
        s.app.active_tab = Some(0);
    }),
    ("full-screen", 760.0, |s| {
        s.open("Office PC", TabStatus::Connected, None);
        s.open("Mac mini", TabStatus::Connected, None);
        s.app.active_tab = Some(1);
        s.app.focus_mode = true;
    }),
    ("own-window", 560.0, |s| s.own_window(TabStatus::Connected, Some("Live video"))),
    ("own-window-ended", 560.0, |s| s.own_window(TabStatus::Closed(Some("The computer didn't answer. Is it on, and on this network?".into())), None)),
    // The Mac asks in a window of its own (`mac_menu`).
    #[cfg(not(target_os = "macos"))]
    ("quit", 760.0, |s| {
        s.open("Mac mini", TabStatus::Connected, None);
        s.open("Build box", TabStatus::Connected, None);
        s.app.asks_to_quit = true;
    }),
    ("own-window-locked", 560.0, |s| {
        s.own_window(TabStatus::Connected, None);
        vault::lock().unwrap();
    }),
    ("own-window-tab", 760.0, |s| {
        s.open("Build box", TabStatus::Connected, None);
        s.own_window(TabStatus::Connected, None);
        (s.own, s.app.active_tab) = (None, Some(0));
        let at = s.find("↗ Mac mini");
        s.click(at, egui::PointerButton::Secondary);
    }),
    ("unlock", 760.0, |s| s.app.gate.pretend(false)),
    ("settings", 760.0, |s| s.app.select(Selection::Settings)),
    ("settings-all", 1700.0, |s| {
        s.app.select(Selection::Settings);
        theme::set_fold(&s.ctx, "Security log", true);
    }),
    ("your-devices-off", 1700.0, |s| {
        s.app.select(Selection::Settings);
        s.app.sync.pretend(true, None);
    }),
    ("your-devices-on", 1700.0, |s| {
        use rustremote::sync::service::{Attention, Info, Status};
        s.app.select(Selection::Settings);
        let day = 86_400_000;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
        let devices = [("Office PC", true, 0), ("Mac mini", false, now), ("Old laptop", false, now - 3 * day), ("iPad", false, 0)];
        let devices = devices.into_iter().enumerate().map(|(n, (name, this, last))| Info { id: [n as u8; 16], name: name.into(), this, last }).collect();
        let st = Status { on: true, devices, reachable: true, address: "100.64.0.5".parse().ok(), code: Some(("12345678".into(), 272)), attention: Some(Attention::Deleted(6)), ..Default::default() };
        s.app.sync.pretend(false, Some(st));
        theme::set_fold(&s.ctx, "Bring something back", true);
    }),
    ("welcome", 760.0, |s| s.app.error("Not connected: that didn't work.")),
    ("new-session", 760.0, |s| s.app.apply(Action::NewSession(None))),
    ("credential", 760.0, |s| {
        let id = s.app.store.credentials[0].id.clone();
        s.app.select(Selection::Credential(id));
    }),
    ("forget-key", 760.0, |s| {
        s.open("Build box", TabStatus::Closed(Some(crate::term_tab::Problem::HostKeyChanged.message().into())), None);
        s.app.active_tab = Some(0);
        s.app.again(0);
    }),
    ("unlock-choice", 860.0, |s| {
        s.app.select(Selection::Settings);
        (0..2).for_each(|_| drop(s.frame(vec![])));
        let at = s.find("No lock: it is always open for me on this computer");
        s.click(at, egui::PointerButton::Primary);
    }),
    ("create-vault", 760.0, |s| s.app.gate.pretend_new()),
    ("quick-connect", 760.0, |s| {
        s.pick("Office PC");
        s.frame(vec![]);
        s.frame(vec![egui::Event::Key { key: egui::Key::K, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND }]);
    }),
    ("overview", 760.0, |s| {
        s.open("Mac mini", TabStatus::Connected, None);
        s.open("Build box", TabStatus::Connecting, None);
        s.app.store.sessions[1].favorite = true;
        s.app.store.recent = ["Office PC", "Media PC"].map(|n| s.id(n)).to_vec();
    }),
    ("first-steps", 760.0, |s| (s.app.store.sessions, s.app.store.folders) = Default::default()),
    ("several", 760.0, |s| {
        s.open("Build box", TabStatus::Connected, None);
        s.app.list.marked = ["Office PC", "File server", "Build box"].map(|n| s.id(n)).into();
    }),
    ("rename", 760.0, |s| {
        s.pick("Office PC");
        let id = s.id("File server");
        s.app.start_rename(Row::Session(id));
    }),
    ("folder-menu", 760.0, |s| {
        s.pick("Office PC");
        let login = s.app.store.credentials[0].id.clone();
        s.app.folder_login("Office", Some(login), false);
        let at = s.find("Office");
        s.click(at, egui::PointerButton::Secondary);
        let at = s.find("Login for this folder");
        s.frame(vec![egui::Event::PointerMoved(at)]);
        s.frame(vec![egui::Event::PointerMoved(at + vec2(1.0, 0.0))]);
    }),
    ("deleted", 760.0, |s| {
        let id = s.id("File server");
        s.app.apply(Action::Delete(vec![id]));
    }),
    ("states", 760.0, |s| {
        s.open("Office PC", TabStatus::Connecting, None);
        s.open("File server", TabStatus::Closed(Some("why".into())), None);
        s.open("Mac mini", TabStatus::Reconnecting("attempt 2".into()), None);
        s.open("Build box", TabStatus::Connected, None);
        s.app.active_tab = Some(3);
        let id = s.id("Mac mini");
        s.app.offer("Disconnected \"Media PC\".", Undo::Connect(vec![]));
        s.app.list.marked.remove(&id);
    }),
    ("end", 760.0, |s| {
        s.open("Build box", TabStatus::Connected, None);
        let id = s.id("Build box");
        s.app.end(id);
    }),
    ("search", 760.0, |s| {
        s.app.search = "me@files.example.com".into();
    }),
    ("bad-host", 760.0, |s| {
        s.pick("Office PC");
        s.app.edit_session.as_mut().unwrap().host = "office pc".into();
    }),
    ("refused", 760.0, |s| {
        s.open("Media PC", TabStatus::Closed(Some("The PC did not accept the user name or password.".into())), None);
        s.app.active_tab = Some(0);
        s.app.again(0);
    }),
    ("menu", 760.0, |s| {
        s.pick("Office PC");
        let at = s.find("File server");
        s.click(at, egui::PointerButton::Secondary);
        s.frame(vec![egui::Event::PointerMoved(at + vec2(60.0, 50.0))]);
    }),
    ("login", 760.0, |s| {
        s.pick("Media PC");
        let m = s.app.edit_session.clone().unwrap();
        s.app.connect(m);
    }),
    ("fill", 760.0, |s| {
        fill_scene(s, None);
        s.app.toggle_fill(0);
        s.frame(vec![]);
        let at = s.find("Show logins from 1Password");
        s.click(at, egui::PointerButton::Primary);
        std::thread::sleep(Duration::from_millis(100));
    }),
    ("fill-asks", 760.0, |s| {
        fill_scene(s, Some(Duration::from_secs(5)));
        let at = s.find("Fill login");
        s.click(at, egui::PointerButton::Primary);
        let at = s.find("Work login");
        s.click(at, egui::PointerButton::Primary);
        let at = s.find("Type the password");
        s.click(at, egui::PointerButton::Primary);
    }),
    ("linked-login", 760.0, |s| {
        fill_scene(s, None);
        s.app.tabs.clear();
        s.app.active_tab = None;
        let id = s.app.store.credentials[0].id.clone();
        s.app.select(Selection::Credential(id));
    }),
    ("connect-linked", 760.0, |s| {
        fill_scene(s, Some(Duration::from_secs(5)));
        s.pick("Office PC");
        let m = s.app.edit_session.clone().unwrap();
        s.app.tabs.clear();
        s.app.connect(m);
    }),
    ("export", 760.0, |s| {
        s.app.select(Selection::Settings);
        s.app.transfer.pretend_export();
    }),
];

/// The vault and the data folder belong to the whole process, so the screens
/// are drawn in one of their own. Without `out`, only drawn, not saved.
fn draw_all(out: Option<std::ffi::OsString>, most: Duration) {
    let dir = std::env::temp_dir().join(format!("rr-shots-{}", store::new_id()));
    let mut run = std::process::Command::new(std::env::current_exe().unwrap());
    run.args(["--exact", "app::shots::pictures", "--ignored", "--nocapture"]).env("RUSTREMOTE_DATA_DIR", &dir).env(CHILD, "1").env_remove("RR_SHOTS");
    if let Some(out) = out {
        run.env("RR_SHOTS", out);
    }
    let mut run = run.spawn().unwrap();
    let start = std::time::Instant::now();
    let done = loop {
        match run.try_wait().unwrap() {
            Some(s) => break Some(s.success()),
            None if start.elapsed() > most => {
                let _ = run.kill();
                let _ = run.wait();
                break None;
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(done, Some(true), "None: a screen hangs");
}

#[test]
#[ignore]
fn take_pictures() {
    if let Some(out) = std::env::var_os("RR_SHOTS") {
        draw_all(Some(out), Duration::from_secs(1800));
    }
}

/// egui waits for ever if its state is asked for while it is being changed.
#[test]
fn every_screen_can_be_drawn() {
    draw_all(None, Duration::from_secs(300));
}

#[test]
#[ignore]
fn pictures() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let out = std::env::var_os("RR_SHOTS").map(PathBuf::from);
    if let Some(out) = &out {
        std::fs::create_dir_all(out).unwrap();
    }
    let only = std::env::var("RR_ONLY").unwrap_or_default();
    let dir = store::data_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for (look, mac) in [("windows", false), ("mac", true)] {
        for (name, height, set) in SCENES {
            for (shade, dark) in [("light", false), ("dark", true)] {
                for (percent, scale) in [("100", 1.0), ("150", 1.5)] {
                    let file = format!("{look}-{name}-{shade}-{percent}.png");
                    if !only.split(',').any(|o| file.contains(o)) {
                        continue;
                    }
                    // Fresh each time: a scene may change it.
                    let _ = std::fs::remove_dir_all(&dir);
                    std::fs::create_dir_all(&dir).unwrap();
                    let mut v = Vault::create(&dir, &format!("{}-uncommon-walrus", store::new_id()), KdfParams { m_kib: 64, t: 1, p: 1 }, false).unwrap();
                    *v.store_mut() = sample();
                    v.save().unwrap();
                    vault::install(v);
                    let mut s = Studio::new(mac, dark, scale, vec2(1180.0, *height));
                    set(&mut s);
                    match &out {
                        Some(out) => s.save(&out.join(file)),
                        None => (0..3).for_each(|_| drop(s.frame(vec![]))),
                    }
                    vault::lock().unwrap();
                }
            }
        }
    }
}

/// Everyday use in a real window, with a made-up vault and a computer that
/// never answers: `RUSTREMOTE_DATA_DIR=<empty folder> RR_SHOTS=<folder> cargo
/// test --release real_flows -- --ignored`. The real mouse and keys are left
/// out, so it can run behind other windows.
#[cfg(windows)]
#[test]
#[ignore]
fn real_flows() {
    use egui::{Event, Key, Modifiers, PointerButton};
    use std::sync::{Arc, Mutex};
    let (Some(dir), Some(out)) = (std::env::var_os("RUSTREMOTE_DATA_DIR"), std::env::var_os("RR_SHOTS")) else { return };
    assert!(std::fs::read_dir(&dir).map_or(true, |mut d| d.next().is_none()), "only in an empty folder");
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("ssh://me@127.0.0.1:{}", silent.local_addr().unwrap().port());
    let pw = format!("{}-uncommon-walrus", crate::store::new_id());

    enum Do {
        Type(String),
        Press(Key, Modifiers),
        /// Clicks on the row of the first session, that many.
        Row(usize),
        Set(fn(&mut App)),
        Wait(&'static str, fn(&App) -> bool),
        Shot(&'static str),
    }
    use Do::*;
    let (none, ctrl) = (Modifiers::NONE, Modifiers::COMMAND);
    let plan = vec![
        Wait("start", |a| !a.gate.is_unlocked()),
        Set(|a| a.gate.pretend_new()),
        Type(pw.clone()),
        Press(Key::Tab, none),
        Type(pw.clone()),
        Shot("1-create"),
        Press(Key::Enter, none),
        Wait("the vault is made", |a| a.gate.is_unlocked()),
        // This computer may be locked while the test runs.
        Set(|_| vault::guard().as_mut().unwrap().set_lock_with_windows(false).unwrap()),
        Shot("2-first-steps"),
        Press(Key::N, ctrl),
        Wait("the editor", |a| a.edit_session.is_some()),
        Type(address),
        // With a key file no password is asked for. It is never read.
        Set(|a| a.edit_session.as_mut().unwrap().ssh.identity_file = "no-such-key".into()),
        Press(Key::S, ctrl),
        Wait("saved", |a| a.store.sessions.len() == 1 && a.store.sessions[0].protocol == Protocol::Ssh),
        Shot("3-saved"),
        Row(2),
        Wait("double-click connects", |a| a.active_tab == Some(0) && a.is_live(&a.store.sessions[0].id)),
        Shot("4-connecting"),
        Row(2),
        Wait("double-click ends it", |a| a.tabs.is_empty() && a.list.undo.is_some()),
        Shot("5-ended"),
        Row(1),
        Press(Key::F2, none),
        Type("Renamed".into()),
        Press(Key::Enter, none),
        Wait("renamed", |a| a.store.sessions[0].name == "Renamed"),
        Press(Key::Delete, none),
        Wait("deleted", |a| a.store.sessions.is_empty()),
        Press(Key::Z, ctrl),
        Wait("undone", |a| a.store.sessions.len() == 1),
        Shot("6-undone"),
        Press(Key::Comma, ctrl),
        Wait("settings", |a| a.selection == Selection::Settings),
        Shot("7-settings"),
        Press(Key::L, ctrl),
        Wait("locked", |a| !a.gate.is_unlocked() && a.store.sessions.is_empty()),
        Shot("8-locked"),
        Type(pw),
        Press(Key::Enter, none),
        Wait("unlocked", |a| a.gate.is_unlocked() && a.store.sessions.len() == 1),
        Shot("9-unlocked"),
    ];

    struct Real {
        app: App,
        plan: std::collections::VecDeque<Do>,
        next: Vec<Vec<Event>>,
        pause: u32,
        since: std::time::Instant,
        out: PathBuf,
        shot: Option<&'static str>,
        failed: Arc<Mutex<Option<String>>>,
    }
    impl eframe::App for Real {
        fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
            raw.events.retain(|e| matches!(e, Event::Screenshot { .. }));
            raw.focused = true;
            if !self.next.is_empty() {
                raw.events.extend(self.next.remove(0));
            }
            raw.modifiers = raw.events.iter().find_map(|e| match e {
                Event::Key { modifiers, .. } => Some(*modifiers),
                _ => None,
            }).unwrap_or_default();
        }

        fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            self.app.update(ctx, frame);
            for e in ctx.input(|i| i.raw.events.clone()) {
                if let (Event::Screenshot { image, .. }, Some(name)) = (e, self.shot) {
                    png(&self.out.join(format!("flow-{name}.png")), image.size, &image.pixels);
                    self.shot = None;
                }
            }
            ctx.request_repaint_after(Duration::from_millis(10));
            if !self.next.is_empty() || self.shot.is_some() {
                return;
            }
            self.pause += 1;
            if self.pause < 6 {
                return; // what was done is on screen first
            }
            self.pause = 0;
            let done = match self.plan.front() {
                None => {
                    quit::for_sure();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Some(Wait(what, is)) => {
                    let yes = is(&self.app);
                    if !yes && self.since.elapsed() > Duration::from_secs(20) {
                        *self.failed.lock().unwrap() = Some(format!("{what}: {}", self.app.status.0));
                        self.plan.clear();
                        return;
                    }
                    if yes {
                        println!("{what}: yes");
                    }
                    yes
                }
                Some(Type(t)) => {
                    self.next = vec![vec![Event::Text(t.clone())]];
                    true
                }
                Some(Press(key, modifiers)) => {
                    self.next = [true, false].map(|pressed| vec![Event::Key { key: *key, physical_key: None, pressed, repeat: false, modifiers: *modifiers }]).to_vec();
                    true
                }
                // Or it goes on from the double-click before, as a triple one.
                Some(Row(_)) if self.since.elapsed() < Duration::from_secs(1) => false,
                Some(Row(times)) => {
                    let id = egui::Id::new(("session", &self.app.store.sessions[0].id));
                    let at = ctx.read_response(id).expect("the row").rect.center();
                    self.next = vec![vec![Event::PointerMoved(at)]];
                    for _ in 0..*times {
                        self.next.extend([true, false].map(|pressed| vec![Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]));
                    }
                    true
                }
                Some(Set(f)) => {
                    f(&mut self.app);
                    true
                }
                Some(Shot(name)) => {
                    self.shot = Some(name);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
                    true
                }
            };
            if done {
                self.plan.pop_front();
                self.since = std::time::Instant::now();
            }
        }
    }
    let failed = Arc::new(Mutex::new(None));
    let seen = failed.clone();
    let mut options = crate::window_options();
    options.viewport = options.viewport.with_active(false);
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        options.event_loop_builder = Some(Box::new(|b| {
            b.with_any_thread(true);
        }));
    }
    eframe::run_native("rr-flows", options, Box::new(move |cc| Ok(Box::new(Real { app: App::new(cc), plan: plan.into(), next: vec![], pause: 0, since: std::time::Instant::now(), out: out.into(), shot: None, failed }))))
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), None);
}

/// The app in a real window, which takes its own picture: normal, maximized
/// and full screen. `RUSTREMOTE_DATA_DIR=<empty folder> RR_SHOTS=<folder>
/// cargo test --release real_window -- --ignored`. Not on a Mac: it wants its
/// windows on the first thread, and tests never run there.
#[cfg(windows)]
#[test]
#[ignore]
fn real_window() {
    let (Some(_), Some(out)) = (std::env::var_os("RUSTREMOTE_DATA_DIR"), std::env::var_os("RR_SHOTS")) else { return };
    struct Real(App, u32, PathBuf);
    impl eframe::App for Real {
        fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
            const NAMES: [&str; 3] = ["normal", "maximized", "full-screen"];
            self.0.update(ctx, frame);
            self.1 += 1;
            for e in ctx.input(|i| i.raw.events.clone()) {
                if let egui::Event::Screenshot { image, .. } = e {
                    let name = NAMES[(self.1 / 90) as usize % 3];
                    println!("{name}: {:?} at {}, {:?}", image.size, ctx.pixels_per_point(), ctx.input(|i| (i.viewport().maximized, i.viewport().fullscreen)));
                    png(&self.2.join(format!("real-{name}.png")), image.size, &image.pixels);
                }
            }
            match self.1 {
                60 | 150 | 240 => ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default())),
                90 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true)),
                180 => ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(true)),
                268 => ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false)),
                330 => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                _ => {}
            }
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
    let mut options = crate::window_options();
    options.viewport = options.viewport.with_active(false);
    #[cfg(windows)]
    {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        options.event_loop_builder = Some(Box::new(|b| {
            b.with_any_thread(true);
        }));
    }
    eframe::run_native("rr-real", options, Box::new(move |cc| Ok(Box::new(Real(App::new(cc), 0, PathBuf::from(out)))))).unwrap();
}
