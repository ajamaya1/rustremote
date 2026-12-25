//! Live video from a Mac: the "High Performance" mode of macOS Screen Sharing.
//!
//! Instead of asking for pictures one by one, the Mac sends its screen as a
//! video stream (HEVC, full colour) over UDP, which the graphics card decodes.
//! Login and control messages use the same TCP connection as always, but
//! encrypted. When anything about it fails, the session does not switch to the
//! standard mode: it reports why, and reconnects in live mode.
//!
//! The protocol is Apple's and undocumented. What is known about it, and the
//! design of the packet ordering, recovery and feedback here, comes from
//! OrchardScreen (MIT licence, (c) 2026 shenxianovo; see THIRD-PARTY.md).

mod auth;
mod feedback;
mod link;
mod media;
mod order;
mod play;
#[cfg(windows)]
mod nvdec;
mod record;
mod srtp;

use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};

use anyhow::Result;

pub use auth::REJECTED;
/// Also the login of the standard mode, when the Mac offers it.
pub(crate) use auth::{login, SECURITY_TYPE};
#[cfg(test)]
pub(crate) use auth::server as login_server;
pub use link::{connect, connect_within, scroll, set_clipboard, Connection};

use crate::net::{NetEvent, Shared};

/// Creates the decoder, on the thread that will use it.
pub type MakeDecoder = fn() -> Result<Box<dyn Decoder>>;

/// Can live video run on this computer? If not: why.
pub fn usable() -> Result<MakeDecoder, String> {
    static DECODER: OnceLock<Option<String>> = OnceLock::new();
    match DECODER.get_or_init(|| decoder().err().map(|e| format!("{e:#}"))) {
        Some(why) => Err(why.clone()),
        None => Ok(decoder),
    }
}

/// Runs a live session in the background, like `net::spawn_reader`.
pub fn spawn(c: Connection, shared: Arc<Shared>, tx: Sender<NetEvent>) {
    std::thread::spawn(move || {
        let why = link::run(c, &shared, &tx).err().map(|e| format!("{e:#}"));
        let _ = tx.send(NetEvent::Closed(why));
    });
}

/// A decoded picture: three planes (Y, Cb, Cr) of full size.
#[derive(Default)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    stride: usize,
    plane: usize,
    data: Vec<u8>,
}

impl Picture {
    /// `rows`: the height of each plane in `data`, at least `h`.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn set(&mut self, w: usize, h: usize, stride: usize, rows: usize, data: &[u8]) {
        (self.w, self.h, self.stride, self.plane) = (w, h, stride, stride * rows);
        self.data.clear();
        self.data.extend_from_slice(data);
    }

    /// One row as 0x00RRGGBB (full-range BT.709).
    pub fn row(&self, y: usize, out: &mut [u32]) {
        let n = self.w.min(out.len());
        let at = |p: usize| &self.data[p * self.plane + y * self.stride..][..n];
        let (ys, us, vs) = (at(0), at(1), at(2));
        for (((o, &y), &u), &v) in out[..n].iter_mut().zip(ys).zip(us).zip(vs) {
            let (y, u, v) = (((y as i32) << 16) + (1 << 15), u as i32 - 128, v as i32 - 128);
            let r = ((y + 103206 * v) >> 16).clamp(0, 255);
            let g = ((y - 12276 * u - 30679 * v) >> 16).clamp(0, 255);
            let b = ((y + 121609 * u) >> 16).clamp(0, 255);
            *o = ((r << 16) | (g << 8) | b) as u32;
        }
    }
}

pub trait Decoder {
    fn name(&self) -> String;
    /// Decodes one picture (Annex B, complete).
    fn decode(&mut self, data: &[u8], out: &mut Picture) -> Result<()>;
    /// Forget the previous pictures: the next one stands on its own.
    fn reset(&mut self) -> Result<()>;
}

/// The computer's video decoder. Use it on the thread that created it.
#[cfg(windows)]
pub fn decoder() -> Result<Box<dyn Decoder>> {
    Ok(Box::new(nvdec::Nvdec::new()?))
}
#[cfg(not(windows))]
pub fn decoder() -> Result<Box<dyn Decoder>> {
    anyhow::bail!("live video isn't available on this system yet")
}

#[cfg(test)]
mod fuzz;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod decoder_tests {
    use super::*;

    /// Strips from a Mac's own encoder: grey on the left, red, green, blue
    /// and white on the right, and a white bar that moves 16 pixels per frame.
    pub fn strips() -> Vec<&'static [u8]> {
        let mut d: &'static [u8] = include_bytes!("../../tests/data/strips444.bin");
        let mut v = Vec::new();
        while !d.is_empty() {
            let n = u32::from_be_bytes(d[..4].try_into().unwrap()) as usize;
            v.push(&d[4..4 + n]);
            d = &d[4 + n..];
        }
        v
    }

    #[test]
    fn decodes_a_macs_video_with_the_right_colours() {
        let Ok(mut dec) = decoder() else { return eprintln!("skipped: no NVIDIA decoder here") };
        let (mut p, mut row) = (Picture::default(), vec![0u32; 1920]);
        let near = |a: u32, b: u32| (0..3).all(|i| ((a >> (8 * i)) as u8).abs_diff((b >> (8 * i)) as u8) <= 6);
        let t = std::time::Instant::now();
        for (n, s) in strips().iter().enumerate() {
            dec.decode(s, &mut p).unwrap_or_else(|e| panic!("picture {n}: {e:#}"));
            assert_eq!((p.w, p.h), (1920, 272));
            p.row(100, &mut row);
            let grey = 40 + 40 * (n as u32 % 4);
            assert!(near(row[955], grey * 0x10101) || n / 4 == 59, "picture {n}: {:06x}", row[955]);
            assert!(near(row[1500], [0xff0000, 0x00ff00, 0x0000ff, 0xffffff][n % 4]), "picture {n}: {:06x}", row[1500]);
            assert!(near(row[n / 4 * 16 + 8], 0xffffff), "picture {n}: the bar is missing");
        }
        println!("{}: {:.2} ms per strip", dec.name(), t.elapsed().as_secs_f64() * 1e3 / strips().len() as f64);
        // Starting over needs a picture that stands on its own.
        dec.reset().unwrap();
        assert!(dec.decode(strips()[5], &mut p).is_err());
        dec.decode(strips()[0], &mut p).unwrap();
    }
}
