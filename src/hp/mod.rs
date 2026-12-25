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
mod stage;
mod video;
#[cfg(target_vendor = "apple")]
mod videotoolbox;
#[cfg(windows)]
mod winvideo;

use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};

pub use auth::REJECTED;
/// Also the login of the standard mode, when the Mac offers it.
pub(crate) use auth::{login, SECURITY_TYPE};
#[cfg(test)]
pub(crate) use auth::server as login_server;
pub use link::{connect, connect_within, scroll, set_clipboard, Connection};
pub use video::{decoder, Channel, Decoder, MakeDecoder, Picture};
pub use stage::{Frame, Stage, Strip, Surface};
#[cfg(target_vendor = "apple")]
pub use videotoolbox::Pixels;

use crate::net::{NetEvent, Shared};

/// This version of the app has live video. If the computer can run it: `usable`.
pub const SUPPORTED: bool = cfg!(any(windows, target_vendor = "apple"));

/// Can live video run on this computer? If not: why. An iPad's decoder can be
/// busy or out of reach for a moment, so there only a "yes" is remembered.
pub fn usable() -> Result<MakeDecoder, String> {
    static DECODER: OnceLock<Option<String>> = OnceLock::new();
    let find = || decoder().err().map(|e| format!("{e:#}"));
    let known = match DECODER.get() {
        Some(k) => k.clone(),
        None => match find() {
            Some(why) if cfg!(target_os = "ios") => Some(why),
            found => DECODER.get_or_init(|| found).clone(),
        },
    };
    known.map_or(Ok(decoder), Err)
}

/// Runs a live session in the background, like `net::spawn_reader`.
pub fn spawn(c: Connection, shared: Arc<Shared>, tx: Sender<NetEvent>) {
    std::thread::spawn(move || {
        let why = link::run(c, &shared, &tx).err().map(|e| crate::session::why(&e));
        let _ = tx.send(NetEvent::Closed(why));
    });
}

#[cfg(test)]
mod fuzz;
#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod decoder_tests {
    use super::*;

    /// Strips from a Mac's own encoder: grey on the left, red, green, blue
    /// and white on the right, and a white bar that moves 16 pixels per frame.
    pub fn strips() -> Vec<&'static [u8]> {
        split(include_bytes!("../../tests/data/strips444.bin"))
    }

    /// Pictures of a stream, each with its length in front.
    pub fn split(mut d: &'static [u8]) -> Vec<&'static [u8]> {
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
        let Ok(mut dec) = decoder() else { return eprintln!("skipped: no suitable decoder here") };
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

    /// Also from a Mac's encoder. Two pictures of 318x270 with an area of one
    /// colour in each corner, which move on by one in the second. Then a
    /// picture in 4:2:0, and one in 4:2:2 with 10 bits.
    pub fn areas() -> Vec<&'static [u8]> {
        split(include_bytes!("../../tests/data/areas.bin"))
    }

    /// Is picture `n` of `areas` right, up to its edges?
    fn check_areas(p: &Picture, n: usize) {
        assert_eq!((p.w, p.h), (318, 270));
        // (Y, Cb, Cr) = (100, 60, 200), (200, 128, 128), (30, 220, 90), (255, 128, 128)
        let colours = [[213u8, 79, 0], [200; 3], [0, 31, 201], [255; 3]];
        let mut row = vec![0; 318];
        for (i, y) in [0, 60, 130, 140, 200, 269].into_iter().enumerate() {
            p.row(y, &mut row);
            for (j, x) in [0, 80, 150, 168, 240, 317].into_iter().enumerate() {
                let (got, want) = (row[x].to_be_bytes(), colours[(i / 3 * 2 + j / 3 + n) % 4]);
                assert!((0..3).all(|c| got[c + 1].abs_diff(want[c]) <= 6), "picture {n} at {x},{y}: {got:?}, not {want:?}");
            }
        }
    }

    #[test]
    fn known_colours_and_a_change_of_size() {
        let Ok(mut dec) = decoder() else { return eprintln!("skipped: no suitable decoder here") };
        let (mut p, a) = (Picture::default(), areas());
        for _ in 0..3 {
            for (n, s) in a[..2].iter().enumerate() {
                dec.decode(s, &mut p).unwrap();
                check_areas(&p, n);
            }
            // Another size, without a word in between.
            for s in &strips()[..8] {
                dec.decode(s, &mut p).unwrap();
                assert_eq!((p.w, p.h), (1920, 272));
            }
        }
    }

    #[test]
    fn other_kinds_of_video_are_refused() {
        let Ok(mut dec) = decoder() else { return eprintln!("skipped: no suitable decoder here") };
        let (mut p, a) = (Picture::default(), areas());
        for other in &a[2..] {
            let e = dec.decode(other, &mut p).unwrap_err().to_string();
            assert!(e.contains("unexpected video format"), "{e}");
            dec.reset().unwrap();
            dec.decode(a[0], &mut p).unwrap();
            check_areas(&p, 0);
        }
    }

    #[test]
    fn damaged_pictures_do_no_lasting_harm() {
        let Ok(mut dec) = decoder() else { return eprintln!("skipped: no suitable decoder here") };
        let (mut p, a) = (Picture::default(), areas());
        let mut refused = 0;
        for i in (0..a[0].len()).step_by(7) {
            let mut bad = a[0].to_vec();
            bad[i] ^= 0x55;
            refused += dec.decode(&bad, &mut p).is_err() as u32;
            refused += dec.decode(&a[0][..i], &mut p).is_err() as u32;
            if i % 5 == 0 {
                dec.reset().unwrap();
                dec.decode(a[0], &mut p).unwrap();
                check_areas(&p, 0);
            }
        }
        println!("{refused} of {} damaged pictures refused", 2 * a[0].len().div_ceil(7));
        for junk in [&[][..], &[0, 0, 0, 1], &[0, 0, 0, 1, 40, 1], &[7; 1000]] {
            assert!(dec.decode(junk, &mut p).is_err());
        }
        dec.reset().unwrap();
        dec.decode(a[0], &mut p).unwrap();
        check_areas(&p, 0);
    }

    /// Not a test: how fast other streams are decoded and turned into colours,
    /// four strips to a screen. RR_STRIPS: a file like `strips444.bin`.
    #[test]
    #[ignore]
    fn measure_decoder() {
        let data = std::fs::read(std::env::var_os("RR_STRIPS").expect("RR_STRIPS")).unwrap();
        let strips = split(data.leak());
        let mut dec = decoder().unwrap();
        let (mut p, mut row, mut times) = (Picture::default(), vec![0u32; 8192], [vec![], vec![]]);
        for s in &strips {
            let t = std::time::Instant::now();
            dec.decode(s, &mut p).unwrap();
            times[0].push(t.elapsed().as_secs_f64() * 1e3);
            let t = std::time::Instant::now();
            (0..p.h).for_each(|y| p.row(y, &mut row));
            times[1].push(t.elapsed().as_secs_f64() * 1e3);
        }
        for (what, t) in ["decoding", "colours"].iter().zip(&mut times) {
            t.sort_by(f64::total_cmp);
            println!("{}x{} {what}: {:.2} ms per strip, 95% within {:.2} ms, longest {:.2} ms", p.w, p.h, t.iter().sum::<f64>() / t.len() as f64, t[t.len() * 95 / 100], t[t.len() - 1]);
        }
    }
}
