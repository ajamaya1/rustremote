//! The graphics pipeline with H.264, end to end: a test PC sends pictures made
//! by Apple's encoder, and the tab shows them.

use super::engine::h264::tests::{busy_picture, views, Encoder};
use super::*;
use ironrdp::dvc::encode_dvc_messages;
use ironrdp::server::{EgfxServerMessage, GfxContext, GfxServerHandle, ServerEvent, ServerEventSender};
use ironrdp::svc::ChannelFlags;
use ironrdp_egfx::pdu::{Avc420Region, CapabilitiesAdvertisePdu, CapabilitySet, Encoding};
use ironrdp_egfx::server::GraphicsPipelineHandler;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone)]
enum Picture {
    /// Brightness for every pixel, colour for every 2 x 2.
    Plain(Vec<u8>),
    /// Colour for every pixel, in a second picture.
    Sharp(Vec<u8>, Vec<u8>),
    Broken,
}

/// A PC with nothing but the graphics pipeline.
#[derive(Clone)]
struct GfxPc {
    size: (u16, u16),
    pictures: Arc<Vec<Picture>>,
    /// The part that changed, from the top left; the whole picture if zero.
    part: (u16, u16),
    /// Pictures to send in all, starting over at the first when they run out.
    total: usize,
    events: Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>,
    sent: Arc<Mutex<Vec<Instant>>>,
    shown: Arc<Mutex<Vec<Instant>>>,
}

struct Acks(GfxPc);
impl GraphicsPipelineHandler for Acks {
    fn capabilities_advertise(&mut self, _: &CapabilitiesAdvertisePdu) {}
    fn on_ready(&mut self, _: &CapabilitySet) {}
    fn on_frame_ack(&mut self, _: u32, _: u32, _: u32) {
        lock(&self.0.shown).push(Instant::now());
    }
    fn max_frames_in_flight(&self) -> u32 {
        2
    }
}
impl ServerEventSender for GfxPc {
    fn set_sender(&mut self, s: UnboundedSender<ServerEvent>) {
        *lock(&self.events) = Some(s);
    }
}
impl GfxServerFactory for GfxPc {
    fn build_gfx_handler(&self, _: GfxContext) -> Box<dyn GraphicsPipelineHandler> {
        Box::new(Acks(self.clone()))
    }
}

struct Sending {
    pc: GfxPc,
    gfx: Option<GfxServerHandle>,
    surface: Option<u16>,
    n: usize,
}
impl Sending {
    fn step(&mut self) {
        let Some(gfx) = &self.gfx else { return };
        let mut g = lock(gfx);
        let Some(channel) = g.channel_id().filter(|_| g.is_ready()) else { return };
        let (w, h) = self.pc.size;
        let surface = *self.surface.get_or_insert_with(|| {
            let s = g.create_surface(w, h).unwrap();
            assert!(g.map_surface_to_output(s, 0, 0));
            s
        });
        if self.n < self.pc.total && !g.should_backpressure() {
            let part = if self.pc.part.0 > 0 && self.n > 0 { self.pc.part } else { (w, h) };
            let all = [Avc420Region::full_frame(part.0, part.1, 20)];
            let at = self.n as u32 * 16;
            let ok = match &self.pc.pictures[self.n % self.pc.pictures.len()] {
                Picture::Plain(a) => g.send_avc420_frame(surface, a, &all, at),
                Picture::Sharp(a, b) => g.send_avc444v2_frame(surface, Encoding::LUMA_AND_CHROMA, a, &all, Some(b), Some(&all), at),
                Picture::Broken => g.send_avc420_frame(surface, &[0, 0, 0, 1, 0x65, 1, 2, 3, 4], &all, at),
            };
            assert!(ok.is_some(), "the client takes this kind of picture");
            self.n += 1;
            lock(&self.pc.sent).push(Instant::now());
        }
        let out = g.drain_output();
        drop(g);
        if !out.is_empty() {
            let messages = encode_dvc_messages(channel, out, ChannelFlags::SHOW_PROTOCOL).unwrap();
            if let Some(s) = &*lock(&self.pc.events) {
                let _ = s.send(ServerEvent::Egfx(EgfxServerMessage::SendMessages { messages }));
            }
        }
    }
}
#[async_trait::async_trait]
impl RdpServerDisplayUpdates for Sending {
    async fn next_update(&mut self) -> ServerResult<Option<DisplayUpdate>> {
        loop {
            tokio::time::sleep(Duration::from_millis(1)).await;
            self.step();
        }
    }
}
#[async_trait::async_trait]
impl RdpServerDisplay for GfxPc {
    async fn size(&mut self) -> DesktopSize {
        DesktopSize { width: self.size.0, height: self.size.1 }
    }
    async fn updates(&mut self, c: DisplayContext) -> ServerResult<Box<dyn RdpServerDisplayUpdates>> {
        Ok(Box::new(Sending { pc: self.clone(), gfx: c.gfx_handle, surface: None, n: 0 }))
    }
}

fn gfx_pc(size: (u16, u16), pictures: Vec<Picture>, total: usize) -> GfxPc {
    GfxPc { size, part: (0, 0), pictures: Arc::new(pictures), total, events: Arc::default(), sent: Arc::default(), shown: Arc::default() }
}

struct Running {
    tab: RdpTab,
    ctx: Context,
    input: Pc,
    _server: TestServer,
    _dir: Dir,
}

fn run(pc: &GfxPc) -> Running {
    let dir = temp_dir();
    let cert = make_cert(&dir.0, "a");
    let password = crate::store::new_id();
    let (port, input, ctx) = (free_port(), Pc::default(), Context::default());
    let server = TestServer::run(port, &cert, &password, input.clone(), pc.clone(), Some(Box::new(pc.clone())), true);
    let tab = tab(port, "tester", &password, &dir.0.join("known.txt"), |o| {
        o.ignore_cert = true;
        o.auto_reconnect = false; // changing the kind of picture must work anyway
    });
    Running { tab, ctx, input, _server: server, _dir: dir }
}

/// Average difference per colour value between the screen and a picture.
fn difference(t: &RdpTab, want: &[u8]) -> f64 {
    let sc = lock(&t.sh.as_ref().unwrap().screen);
    let mut sum = 0u64;
    for (a, b) in sc.px.iter().zip(want.as_chunks::<4>().0) {
        sum += a[..3].iter().zip(&b[..3]).map(|(a, b)| a.abs_diff(*b) as u64).sum::<u64>();
    }
    sum as f64 / (sc.px.len() * 3) as f64
}

#[test]
fn h264_pictures_are_shown_in_both_kinds() {
    let (w, h, n) = (1280, 720, 12);
    let last = busy_picture(w, h, n - 1);
    let mut result = Vec::new();
    for sharp in [false, true] {
        let mut enc = Encoder::new(w, h, true);
        let pictures = (0..n)
            .map(|i| {
                let (main, rest) = views(&busy_picture(w, h, i), w, h);
                let main = enc.encode(&main);
                if sharp { Picture::Sharp(main, enc.encode(&rest)) } else { Picture::Plain(main) }
            })
            .collect();
        let pc = gfx_pc((w as u16, h as u16), pictures, n);
        let mut r = run(&pc);
        until(&r.ctx, &mut r.tab, None, "all pictures", |_| lock(&pc.shown).len() == n);
        // The PC hears that a picture arrived just before it is on the screen.
        let limit = if sharp { 5.0 } else { 10.0 };
        let start = Instant::now();
        while difference(&r.tab, &last) > limit && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("on the screen after {:?}", start.elapsed());
        frame(&r.ctx, &mut r.tab, vec![]);
        assert!(r.tab.tex.is_some() && r.tab.status() == TabStatus::Connected);
        result.push(difference(&r.tab, &last));
    }
    // Thin coloured lines lose their colour in the plain kind, not in the sharp one.
    assert!(result[0] < 10.0 && result[1] < 5.0, "average difference {result:?}");
}

#[test]
fn undecodable_pictures_lead_to_another_kind() {
    let pc = gfx_pc((640, 480), vec![Picture::Broken], 5);
    let mut r = run(&pc);
    until(&r.ctx, &mut r.tab, None, "simpler pictures", |t| t.log().iter().any(|l| l.contains("simpler pictures")));
    until(&r.ctx, &mut r.tab, None, "connecting again", |t| t.status() == TabStatus::Connected);
}

fn middle(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

/// cargo test --release -- --ignored --nocapture --test-threads=1 speed
#[test]
#[ignore = "measures"]
fn gfx_speed() {
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    for (w, h, sharp, part) in [
        (1920, 1088, false, (0, 0)),
        (1920, 1088, true, (0, 0)),
        (3840, 2160, false, (0, 0)),
        (3840, 2160, true, (800, 600)),
        (5120, 2880, false, (0, 0)),
        (5120, 2880, true, (800, 600)),
    ] {
        if std::env::var("WIDTH").is_ok_and(|only| only != w.to_string()) {
            continue;
        }
        let mut enc = Encoder::new(w, h, true);
        let pictures: Vec<_> = (0..20)
            .map(|i| {
                let (main, rest) = views(&busy_picture(w, h, i), w, h);
                let main = enc.encode(&main);
                if sharp { Picture::Sharp(main, enc.encode(&rest)) } else { Picture::Plain(main) }
            })
            .collect();
        let total = std::env::var("PICTURES").map_or(200, |n| n.parse().unwrap());
        let mut pc = gfx_pc((w as u16, h as u16), pictures, total);
        pc.part = part;
        let mut r = run(&pc);
        let mut drawn = 0;
        let (mut drawing, mut keys, mut asked) = (Vec::new(), Vec::new(), None::<(Instant, usize)>);
        let began = Instant::now();
        while lock(&pc.shown).len() < total {
            assert!(began.elapsed() < Duration::from_secs(60), "{:?} {:#?}", r.tab.status(), r.tab.log());
            // A key now and then: how long until the PC has it?
            let seen = lock(&r.input.keys).len();
            let mut events = Vec::new();
            match asked {
                Some((t, n)) if seen > n => {
                    keys.push(ms(t.elapsed()));
                    asked = None;
                }
                None if r.tab.status() == TabStatus::Connected => {
                    events.push(key(Key::A, Key::A, keys.len() % 2 == 0, Modifiers::NONE));
                    asked = Some((Instant::now(), seen));
                }
                _ => {}
            }
            let t = Instant::now();
            let before = r.tab.sh.as_ref().map_or(0, |s| lock(&s.screen).pictures);
            let new = before > drawn;
            drawn = before;
            frame(&r.ctx, &mut r.tab, events);
            if new {
                drawing.push(ms(t.elapsed()));
            }
            assert!(!r.tab.log().iter().any(|l| l.contains("simpler")), "{:#?}", r.tab.log());
            std::thread::sleep(Duration::from_millis(1));
        }
        let (sent, shown) = (lock(&pc.sent).clone(), lock(&pc.shown).clone());
        let delays = sent.iter().zip(&shown).skip(20).map(|(a, b)| ms(*b - *a)).collect();
        let per = ms(shown[total - 1] - shown[20]) / (total - 21) as f64;
        println!(
            "{w}x{h} {} {part:?}: {per:.1} ms per picture, {:.1} ms from sent to decoded, {:.1} ms to draw a frame, {:.1} ms for a key",
            if sharp { "sharp" } else { "plain" },
            middle(delays),
            middle(drawing),
            middle(keys),
        );
    }
}
