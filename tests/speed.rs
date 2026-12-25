//! Measurements, not tests: how long standard VNC pictures take to unpack and
//! put on the screen. Only uses what the library makes public, so the same
//! file can be built against an older version and the two run in turn.
//! `cargo test --release --test speed -- --ignored --nocapture`
//!
//! Prints the fastest and the middle run, and a checksum of the picture: it
//! must be the same before and after a change.

use std::io::Write;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use rustremote::net::{self, Shared};
use rustremote::tuning::{Quality, Tuning};

const W: usize = 1920;
const H: usize = 1080;

struct Noise(u32);
impl Noise {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        self.0 >> 8
    }
}

fn run_length(out: &mut Vec<u8>, mut run: usize) {
    run -= 1;
    while run >= 255 {
        out.push(255);
        run -= 255;
    }
    out.push(run as u8);
}

/// ZRLE tiles before zipping. `photo`: how many tiles in ten are photo-like;
/// the others are text, plain, or made of runs, as window contents are.
fn tiles(w: usize, h: usize, photo: usize, bpp: usize, noise: &mut Noise) -> Vec<u8> {
    let mut raw = Vec::new();
    let colour = |raw: &mut Vec<u8>, c: u32| raw.extend(&c.to_le_bytes()[..bpp]);
    for (n, ty) in (0..h).step_by(64).enumerate() {
        for (m, tx) in (0..w).step_by(64).enumerate() {
            let (tw, th) = (64.min(w - tx), 64.min(h - ty));
            let kind = (n * 7 + m * 3) % 10;
            if kind < photo {
                raw.push(0);
                for y in 0..th {
                    for x in 0..tw {
                        let v = noise.next() >> 21;
                        colour(&mut raw, (x as u32 + v) << 16 | (y as u32 + v) << 8 | ((x + y) as u32 + v));
                    }
                }
                continue;
            }
            match kind {
                8 => {
                    // Text with smoothed edges: runs from a palette.
                    raw.push(128 + 12);
                    (0..12u32).for_each(|i| colour(&mut raw, i * 0x151515));
                    let mut left = tw * th;
                    while left > 0 {
                        let r = noise.next();
                        if r & 3 == 0 {
                            raw.push((r >> 8) as u8 % 12);
                            left -= 1;
                        } else {
                            let run = (2 + (r >> 8) as usize % 30).min(left);
                            raw.push(128);
                            run_length(&mut raw, run);
                            left -= run;
                        }
                    }
                }
                7 => {
                    // Shaded areas: plain runs.
                    raw.push(128);
                    let mut left = tw * th;
                    while left > 0 {
                        let r = noise.next();
                        let run = (1 + r as usize % 200).min(left);
                        colour(&mut raw, r);
                        run_length(&mut raw, run);
                        left -= run;
                    }
                }
                9 => {
                    raw.push(1);
                    colour(&mut raw, 0x282828);
                }
                6 => {
                    // Icons: up to 16 colours.
                    raw.push(16);
                    (0..16u32).for_each(|i| colour(&mut raw, i * 0x0f1f07));
                    (0..th * tw.div_ceil(2)).for_each(|_| raw.push((noise.next() >> 4) as u8 & 0x33));
                }
                _ => {
                    raw.push(2);
                    colour(&mut raw, 0xffffff);
                    colour(&mut raw, 0x141414);
                    for _ in 0..th * tw.div_ceil(8) {
                        let r = noise.next();
                        raw.push(if r >> 22 == 0 { r as u8 } else { 0 });
                    }
                }
            }
        }
    }
    raw
}

struct Stream {
    zip: flate2::write::ZlibEncoder<Vec<u8>>,
    noise: Noise,
    bpp: usize,
    cbpp: usize,
    out: Vec<u8>,
}

impl Stream {
    fn new(t: &Tuning) -> Self {
        Self {
            zip: flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast()),
            noise: Noise(1),
            bpp: t.pf.bytes_per_pixel(),
            cbpp: t.pf.cpixel_bytes(),
            out: Vec::new(),
        }
    }
    fn picture(&mut self, rects: usize) {
        self.out.extend([0, 0]);
        self.out.extend((rects as u16).to_be_bytes());
    }
    fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, enc: i32) {
        for v in [x, y, w, h] {
            self.out.extend((v as u16).to_be_bytes());
        }
        self.out.extend(enc.to_be_bytes());
    }
    fn zrle(&mut self, x: usize, y: usize, w: usize, h: usize, photo: usize) {
        let raw = tiles(w, h, photo, self.cbpp, &mut self.noise);
        self.zip.write_all(&raw).unwrap();
        // Once isn't always enough: now and then the first leaves some behind.
        self.zip.flush().unwrap();
        self.zip.flush().unwrap();
        let data = std::mem::take(self.zip.get_mut());
        self.rect(x, y, w, h, 16);
        self.out.extend((data.len() as u32).to_be_bytes());
        self.out.extend(data);
    }
    fn raw(&mut self, x: usize, y: usize, w: usize, h: usize) {
        self.rect(x, y, w, h, 0);
        for _ in 0..w * h {
            let v = self.noise.next();
            self.out.extend(&v.to_le_bytes()[..self.bpp]);
        }
    }
    fn hextile(&mut self, x: usize, y: usize, w: usize, h: usize) {
        self.rect(x, y, w, h, 5);
        for ty in (0..h).step_by(16) {
            for tx in (0..w).step_by(16) {
                let (tw, th) = (16.min(w - tx), 16.min(h - ty));
                let r = self.noise.next();
                if r.is_multiple_of(5) {
                    self.out.push(1);
                    for _ in 0..tw * th {
                        let v = self.noise.next();
                        self.out.extend(&v.to_le_bytes()[..self.bpp]);
                    }
                } else {
                    self.out.push(2 | 4 | 8);
                    self.out.extend(&r.to_le_bytes()[..self.bpp]);
                    self.out.extend(&(!r).to_le_bytes()[..self.bpp]);
                    self.out.push(12);
                    for _ in 0..12 {
                        let r = self.noise.next();
                        self.out.extend([r as u8, (r >> 8) as u8 & 0x33]);
                    }
                }
            }
        }
    }
    fn copy(&mut self, x: usize, y: usize, w: usize, h: usize, sx: usize, sy: usize) {
        self.rect(x, y, w, h, 1);
        self.out.extend((sx as u16).to_be_bytes());
        self.out.extend((sy as u16).to_be_bytes());
    }
}

/// Runs a recorded stream through the same code as a session, from the first
/// byte to pixels on the shared screen.
fn play(name: &str, t: Tuning, pictures: usize, data: &[u8]) {
    let mut times = Vec::new();
    let mut sum = 0u64;
    let started = Instant::now();
    while times.len() < 15 && (times.len() < 7 || started.elapsed() < Duration::from_secs(4)) {
        let shared = Arc::new(Shared::detached(W, H));
        let (tx, _rx) = mpsc::channel();
        let mut r = data;
        let at = Instant::now();
        let end = net::read_to_end(&mut r, &shared, &tx, &t, Duration::from_millis(1), None);
        times.push(at.elapsed().as_secs_f64() * 1e3 / pictures as f64);
        assert_eq!(shared.pictures.load(std::sync::atomic::Ordering::Relaxed), pictures as u64, "{name}: {end:?}");
        let fb = shared.fb.lock().unwrap();
        sum = fb.pixels.iter().fold(0xcbf29ce484222325u64, |a, p| (a ^ *p as u64).wrapping_mul(0x100000001b3));
    }
    times.sort_by(f64::total_cmp);
    println!("{name:<44} best {:>8.3} ms   middle {:>8.3} ms   {:>6} KB   picture {sum:016x}", times[0], times[times.len() / 2], data.len() / pictures / 1024);
}

#[test]
#[ignore = "a measurement, run with --release"]
fn pictures() {
    let full = Quality::Lan.tuning();
    for (name, photo) in [("ZRLE 1080p, windows and text", 0), ("ZRLE 1080p, some photos", 2), ("ZRLE 1080p, half photo", 5), ("ZRLE 1080p, all photo", 10)] {
        let mut s = Stream::new(&full);
        for _ in 0..10 {
            s.picture(1);
            s.zrle(0, 0, W, H, photo);
        }
        play(name, full, 10, &s.out);
    }
    let mut s = Stream::new(&Quality::Cellular.tuning());
    for _ in 0..10 {
        s.picture(1);
        s.zrle(0, 0, W, H, 2);
    }
    play("ZRLE 1080p, 16-bit colour", Quality::Cellular.tuning(), 10, &s.out);

    let mut s = Stream::new(&full);
    for i in 0..2000 {
        s.picture(1);
        s.zrle(100 + i % 1000, 40 + i % 900, 12, 20, 0);
    }
    play("ZRLE, one typed letter", full, 2000, &s.out);

    let mut s = Stream::new(&full);
    for i in 0..60 {
        s.picture(40);
        for k in 0..40 {
            s.zrle(k * 40, (i * 7 + k * 20) % 1000, 160, 60, 1);
        }
    }
    play("ZRLE, 40 small areas", full, 60, &s.out);

    let mut s = Stream::new(&full);
    for _ in 0..6 {
        s.picture(1);
        s.raw(0, 0, W, H);
    }
    play("Raw 1080p", full, 6, &s.out);
    let mut s = Stream::new(&Quality::Cellular.tuning());
    for _ in 0..6 {
        s.picture(1);
        s.raw(0, 0, W, H);
    }
    play("Raw 1080p, 16-bit colour", Quality::Cellular.tuning(), 6, &s.out);

    let mut s = Stream::new(&full);
    for _ in 0..6 {
        s.picture(1);
        s.hextile(0, 0, W, H);
    }
    play("Hextile 1080p", full, 6, &s.out);

    let mut s = Stream::new(&full);
    s.picture(1);
    s.raw(0, 0, W, H);
    for i in 0..400 {
        s.picture(1);
        match i % 4 {
            0 => s.copy(0, 0, W, H - 40, 0, 40),
            1 => s.copy(0, 40, W, H - 40, 0, 0),
            2 => s.copy(0, 0, W - 30, H, 30, 0),
            _ => s.copy(30, 0, W - 30, H, 0, 0),
        }
    }
    play("Copy (scrolling the whole screen)", full, 401, &s.out);
}
