//! Fits `rdp_core` to the app.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use zeroize::Zeroizing;

use super::{Answer, Login, Mods, OnRect, OnSize, Press, Remote, Shape, Tell, View};
use crate::rdp_core::{self as core, Button, CertCheck, FailureKind, KeyEvent, Network, Pointer, Size, Status};
use crate::store::{RdpNetwork, Session};

/// Shorter side of the Windows desktop in its own units. On a phone 400, as
/// iOS counts, would be too little room for most windows.
const LEAST: u32 = 700;

fn network(n: RdpNetwork) -> Network {
    match n {
        RdpNetwork::Auto => Network::Auto,
        RdpNetwork::Lan => Network::Lan,
        RdpNetwork::Broadband => Network::Broadband,
        RdpNetwork::Cellular => Network::Cellular,
        RdpNetwork::VerySlow => Network::VerySlow,
    }
}

fn size(v: View, slow: bool) -> Size {
    if v.width == 0 || v.height == 0 {
        return Size::new(1280, 800, 100);
    }
    // Four times the pixels are too much for a slow link.
    let (w, h, scale) = if slow {
        let points = |px: u32| px.saturating_mul(100) / v.scale.max(100);
        (points(v.width), points(v.height), 100)
    } else {
        (v.width, v.height, v.scale)
    };
    Size::new(w, h, scale.min(w.min(h).saturating_mul(100) / LEAST).max(100))
}

/// A saved session as the engine wants it, below the administrator's rules.
pub fn options(s: &Session, domain: &str, login: Login, view: View, known_pcs: PathBuf, rules: &crate::policy::Policies) -> core::Options {
    let r = &s.rdp;
    let network = network(r.network);
    let fixed = (!r.dynamic_resolution && r.width >= 200 && r.height >= 200).then(|| Size::new(r.width, r.height, 100));
    let mut o = core::Options::new(&s.host, &login.username, login.password, fixed.unwrap_or_else(|| size(view, network.slow())), known_pcs);
    o.port = s.port;
    o.domain = domain.into();
    o.gateway = r.gateway.clone();
    o.certificate = match (r.strict_cert || rules.valid_rdp_certificate, r.ignore_cert) {
        (true, _) => CertCheck::ValidOnly,
        (false, true) => CertCheck::AcceptAny,
        (false, false) => CertCheck::Ask,
    };
    o.allow_no_nla = r.allow_no_nla && !rules.valid_rdp_certificate;
    o.admin = r.admin;
    o.clipboard = r.clipboard && !rules.no_clipboard;
    o.sound = r.sound;
    o.auto_reconnect = r.auto_reconnect;
    o.network = network;
    o
}

struct Rdp {
    session: core::Session,
    /// The number and fingerprint of the certificate asked about last.
    asked: Arc<Mutex<(u64, String)>>,
    buttons: Mutex<u8>,
    /// The size follows the view.
    follows: bool,
    slow: bool,
}

struct News {
    tell: Arc<dyn Tell>,
    asked: Arc<Mutex<(u64, String)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn start(o: core::Options, follows: bool, tell: Arc<dyn Tell>) -> Box<dyn Remote> {
    let asked = Arc::new(Mutex::new((0, String::new())));
    let slow = o.network.slow();
    let session = core::connect(o, Arc::new(News { tell, asked: asked.clone() }));
    Box::new(Rdp { session, asked, buttons: Mutex::new(0), follows, slow })
}

static QUESTIONS: AtomicU64 = AtomicU64::new(1);

impl core::Callbacks for News {
    fn status(&self, s: Status) {
        match s {
            Status::Connecting => self.tell.status("connecting", None),
            Status::Connected => self.tell.status("connected", None),
            Status::Reconnecting { attempt, of } => self.tell.status("reconnecting", Some(format!("attempt {attempt} of {of}"))),
            Status::Closed(None) => self.tell.status("closed", None),
            Status::Closed(Some(f)) => {
                if matches!(f.kind, FailureKind::Login | FailureKind::NeedLogin) {
                    self.tell.login_refused();
                }
                self.tell.status("closed", Some(f.message));
            }
        }
    }

    fn certificate(&self, a: core::CertificateAsk) {
        let id = QUESTIONS.fetch_add(1, Ordering::Relaxed);
        *lock(&self.asked) = (id, a.fingerprint.clone());
        self.tell.ask(Some(json!({ "id": id, "type": "certificate", "server": a.endpoint, "fingerprint": a.fingerprint, "changed": a.changed })));
    }

    fn certificate_done(&self) {
        self.tell.ask(None);
    }

    fn frame(&self) {
        self.tell.picture();
    }

    fn pointer(&self, p: Pointer) {
        self.tell.pointer(match p {
            Pointer::Arrow => arrow(),
            Pointer::Hidden => Shape::default(),
            Pointer::Image(i) => {
                let pixels = i.rgba.chunks_exact(4).map(|c| argb([c[0], c[1], c[2], c[3]])).collect();
                Shape { width: i.width.into(), height: i.height.into(), hot_x: i.hot_x.into(), hot_y: i.hot_y.into(), pixels }
            }
        });
    }

    fn clipboard(&self, text: String) {
        self.tell.clipboard(text);
    }

    fn security_event(&self, what: &str, detail: &str) {
        self.tell.security(what, detail);
    }
}

fn argb([r, g, b, a]: [u8; 4]) -> u32 {
    let by = |c: u8| (u16::from(c) * u16::from(a) / 255) as u8;
    u32::from_be_bytes([a, by(r), by(g), by(b)])
}

/// The usual arrow, which Windows doesn't send.
fn arrow() -> Shape {
    const ROWS: [&str; 19] = [
        "#",
        "##",
        "#.#",
        "#..#",
        "#...#",
        "#....#",
        "#.....#",
        "#......#",
        "#.......#",
        "#........#",
        "#.........#",
        "#......#####",
        "#...#..#",
        "#..##..#",
        "#.#  #..#",
        "##   #..#",
        "#     #..#",
        "      #..#",
        "       ##",
    ];
    const WIDTH: usize = 12;
    let pixels = ROWS
        .iter()
        .flat_map(|r| {
            let r = r.as_bytes();
            (0..WIDTH).map(|x| match r.get(x) {
                Some(b'#') => 0xff00_0000,
                Some(b'.') => 0xffff_ffff,
                _ => 0,
            })
        })
        .collect();
    Shape { width: WIDTH, height: ROWS.len(), hot_x: 0, hot_y: 0, pixels }
}

impl From<Mods> for core::Mods {
    fn from(m: Mods) -> Self {
        Self { ctrl: m.ctrl, shift: m.shift, alt: m.alt, cmd: m.cmd, win: m.win }
    }
}

impl Remote for Rdp {
    fn frame(&self, size: OnSize, rect: OnRect) -> bool {
        self.session
            .take_frame(|f| {
                if f.resized {
                    size(f.width, f.height);
                }
                for r in f.dirty {
                    rect(r.x, r.y, r.width, r.height, &f.pixels[r.y * f.width + r.x..], f.width);
                }
            })
            .is_some()
    }

    fn redraw(&self) {
        self.session.redraw();
    }

    fn pointer(&self, buttons: u8, x: u16, y: u16) {
        let mut held = lock(&self.buttons);
        self.session.mouse_move(x, y);
        let all = [Button::Left, Button::Middle, Button::Right, Button::Back, Button::Forward];
        for (i, b) in all.into_iter().enumerate() {
            let bit = 1 << i;
            if (buttons ^ *held) & bit != 0 {
                self.session.mouse_button(b, buttons & bit != 0);
            }
        }
        *held = buttons;
    }

    fn scroll(&self, dx: f32, dy: f32) {
        self.session.scroll(dx, dy);
    }

    fn press(&self, k: &Press) {
        let text = (!k.typed.is_empty()).then_some(k.typed);
        self.session.key(&KeyEvent { usage: k.usage, down: k.down, base: k.base.chars().next(), text, mods: k.mods.into() });
    }

    fn text(&self, text: &str) {
        // The engine takes so much at a time.
        let all: Vec<char> = text.chars().collect();
        for part in all.chunks(500) {
            let part = Zeroizing::new(part.iter().collect::<String>());
            if !self.session.text(&part, core::Mods::default()) {
                return;
            }
        }
    }

    fn release_all(&self) {
        *lock(&self.buttons) = 0;
        self.session.release_all();
    }

    fn paste(&self, text: &str) -> bool {
        self.session.offer_clipboard(text)
    }

    fn resize(&self, view: View) {
        if self.follows && view.width > 0 && view.height > 0 {
            self.session.resize(size(view, self.slow));
        }
    }

    fn answer(&self, question: u64, answer: Answer, _: Zeroizing<String>) -> bool {
        let fingerprint = match &*lock(&self.asked) {
            (id, f) if *id == question => f.clone(),
            _ => return false,
        };
        let answer = match answer {
            Answer::No => core::Answer::No,
            Answer::Yes => core::Answer::Once,
            Answer::Always => core::Answer::Always,
        };
        self.session.answer_certificate(&fingerprint, answer)
    }

    fn hurry(&self) {
        self.session.reconnect_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Policies;

    #[test]
    fn a_phone_gets_a_usable_desktop() {
        let of = |width, height, scale, slow| {
            let s = size(View { width, height, scale, cols: 0, rows: 0 }, slow);
            (s.width(), s.height(), s.scale_percent())
        };
        assert_eq!(of(1206, 2200, 300, false), (1206, 2200, 175));
        assert_eq!(of(1640, 2200, 200, false), (1640, 2200, 200));
        assert_eq!(of(1206, 2200, 300, true), (402, 732, 100));
        assert_eq!(of(0, 0, 0, false), (1280, 800, 100));
    }

    #[test]
    fn the_administrators_rules_win() {
        let mut s = Session::default();
        (s.rdp.ignore_cert, s.rdp.allow_no_nla) = (true, true);
        let of = |rules: &Policies| {
            let login = Login { username: "a".into(), password: Zeroizing::new("b".into()) };
            let o = options(&s, "", login, View::default(), PathBuf::new(), rules);
            (o.certificate, o.allow_no_nla, o.clipboard)
        };
        assert_eq!(of(&Policies::default()), (CertCheck::AcceptAny, true, true));
        assert_eq!(of(&Policies { valid_rdp_certificate: true, no_clipboard: true, ..Default::default() }), (CertCheck::ValidOnly, false, false));
    }

    #[test]
    fn pointers_are_drawn_as_ios_wants_them() {
        let a = arrow();
        assert_eq!(a.pixels.len(), a.width * a.height);
        assert_eq!(argb([200, 100, 0, 255]), 0xffc8_6400);
        assert_eq!(argb([200, 100, 50, 0]), 0);
        assert_eq!(argb([255, 0, 0, 128]), 0x8080_0000);
    }
}
