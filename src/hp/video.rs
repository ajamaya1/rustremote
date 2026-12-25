//! The place where video decoders plug in: HEVC in, a picture out.
//!
//! What a Mac sends, as its parameter sets say (see `tests/data/strips444.bin`
//! and the test below): HEVC range extensions, 8 bit 4:4:4, one stream whose
//! pictures are the screen's horizontal strips in turn, never reordered.
//! `decode` gets one such picture at a time as Annex B, with the parameter
//! sets in front of each one that stands on its own.
//!
//! A new decoder needs a type that implements `Decoder` and a line in
//! `decoder()`. Rules it must keep:
//! - `decode` returns the picture it was given, before it returns. An error
//!   means the picture is lost or damaged; the caller then asks the Mac for a
//!   fresh start and calls `reset`.
//! - After `reset`, and at first, only a picture that stands on its own works.
//! - The parameter sets can change with any such picture. Anything other than
//!   8 bit 4:4:4, or a side over `MAX_SIDE`, is an error, not a crash: the data
//!   comes from the network.
//! - Creating it fails, with a reason in plain words, where this computer
//!   can't decode such video in hardware.

use anyhow::Result;

/// Longest side of a picture that decoders accept.
pub const MAX_SIDE: u32 = 8192;

/// Creates the decoder, on the thread that will use it.
pub type MakeDecoder = fn() -> Result<Box<dyn Decoder>>;

/// Used on the thread that created it.
pub trait Decoder {
    fn name(&self) -> String;
    /// Decodes one picture (Annex B, complete).
    fn decode(&mut self, data: &[u8], out: &mut Picture) -> Result<()>;
    /// Forget the previous pictures: the next one stands on its own.
    fn reset(&mut self) -> Result<()>;
}

/// This computer's video decoder. Use it on the thread that created it.
#[cfg(windows)]
pub fn decoder() -> Result<Box<dyn Decoder>> {
    #[cfg(test)]
    if let Some(d) = super::winvideo::tests::chosen() {
        return d;
    }
    // NVIDIA's own way first: it's the fastest, and needs nothing installed.
    if let Ok(d) = super::nvdec::Nvdec::new() {
        return Ok(Box::new(d));
    }
    Ok(Box::new(super::winvideo::Windows::new()?))
}
#[cfg(target_vendor = "apple")]
pub fn decoder() -> Result<Box<dyn Decoder>> {
    Ok(Box::new(super::videotoolbox::VideoToolbox::new()?))
}
#[cfg(not(any(windows, target_vendor = "apple")))]
pub fn decoder() -> Result<Box<dyn Decoder>> {
    anyhow::bail!("live video isn't available on this system yet")
}

/// Where the samples of one channel are in a picture's data.
#[derive(Clone, Copy, Default)]
pub struct Channel {
    /// Offset of the first sample.
    pub at: usize,
    /// Bytes from one row to the next, and from one sample to the next.
    pub stride: usize,
    pub step: usize,
}

/// A decoded picture: Y, Cb and Cr in full size, full-range BT.709.
#[derive(Default)]
pub struct Picture {
    pub w: usize,
    pub h: usize,
    channels: [Channel; 3],
    data: Vec<u8>,
    /// Instead of `data`: still in the memory of Apple's decoder.
    #[cfg(target_vendor = "apple")]
    pixels: Option<super::videotoolbox::Pixels>,
}

impl Picture {
    /// Three planes, one after the other. `rows`: the height of each plane in
    /// `data`, at least `h`.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn set(&mut self, w: usize, h: usize, stride: usize, rows: usize, data: &[u8]) {
        self.set_channels(w, h, [0, 1, 2].map(|i| Channel { at: i * stride * rows, stride, step: 1 }), data);
    }

    /// Any other arrangement, such as Cb and Cr in turn (NV24: step 2) or all
    /// in one (AYUV: step 4).
    pub fn set_channels(&mut self, w: usize, h: usize, channels: [Channel; 3], data: &[u8]) {
        (self.w, self.h, self.channels) = (w, h, channels);
        self.data.clear();
        self.data.extend_from_slice(data);
        #[cfg(target_vendor = "apple")]
        (self.pixels = None);
    }

    #[cfg(target_vendor = "apple")]
    pub(super) fn set_pixels(&mut self, w: usize, h: usize, channels: [Channel; 3], pixels: super::videotoolbox::Pixels) {
        (self.w, self.h, self.channels, self.pixels) = (w, h, channels, Some(pixels));
    }

    /// The decoder's own memory, to draw it without a copy.
    pub fn surface(&self) -> Option<super::Surface> {
        #[cfg(target_vendor = "apple")]
        return self.pixels.as_ref().map(|p| p.surface());
        #[cfg(not(target_vendor = "apple"))]
        None
    }

    /// The bytes that hold channel `i`.
    fn bytes(&self, _i: usize) -> &[u8] {
        #[cfg(target_vendor = "apple")]
        if let Some(p) = &self.pixels {
            return p.bytes(_i);
        }
        &self.data
    }

    /// One row as 0x00RRGGBB.
    pub fn row(&self, y: usize, out: &mut [u32]) {
        let n = self.w.min(out.len());
        if n == 0 {
            return;
        }
        let out = &mut out[..n];
        let samples = |i: usize| {
            let c = &self.channels[i];
            &self.bytes(i)[c.at + y * c.stride..][..(n - 1) * c.step + 1]
        };
        let [a, b, c] = [0, 1, 2].map(samples);
        // The usual arrangements get loops the compiler can make fast.
        match self.channels.map(|c| c.step) {
            [1, 1, 1] => {
                for (((o, &y), &u), &v) in out.iter_mut().zip(a).zip(b).zip(c) {
                    *o = rgb(y, u, v);
                }
            }
            // Cb and Cr in turn.
            [1, 2, 2] if self.channels[2].at == self.channels[1].at + 1 && self.channels[1].stride == self.channels[2].stride => {
                let cc = &self.bytes(1)[self.channels[1].at + y * self.channels[1].stride..][..2 * n];
                for ((o, &y), c) in out.iter_mut().zip(a).zip(cc.as_chunks::<2>().0) {
                    *o = rgb(y, c[0], c[1]);
                }
            }
            // V, U, Y and an unused byte.
            [4, 4, 4] if self.channels.map(|c| (c.at, c.stride)) == [2, 1, 0].map(|i| (self.channels[2].at + i, self.channels[2].stride)) => {
                let c = &self.data[self.channels[2].at + y * self.channels[2].stride..];
                for (o, p) in out.iter_mut().zip(c.as_chunks::<4>().0) {
                    *o = rgb(p[2], p[1], p[0]);
                }
            }
            [s, t, u] => {
                for (((o, &y), &u), &v) in out.iter_mut().zip(a.iter().step_by(s)).zip(b.iter().step_by(t)).zip(c.iter().step_by(u)) {
                    *o = rgb(y, u, v);
                }
            }
        }
    }
}

/// Full-range BT.709 to 0x00RRGGBB.
#[inline(always)]
fn rgb(y: u8, u: u8, v: u8) -> u32 {
    let (y, u, v) = (((y as i32) << 16) + (1 << 15), u as i32 - 128, v as i32 - 128);
    let r = ((y + 103206 * v) >> 16).clamp(0, 255);
    let g = ((y - 12276 * u - 30679 * v) >> 16).clamp(0, 255);
    let b = ((y + 121609 * u) >> 16).clamp(0, 255);
    ((r << 16) | (g << 8) | b) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_arrangement_gives_the_same_colours() {
        let (w, h) = (37, 3);
        let sample = |x: usize, y: usize, c: usize| (x * 31 + y * 57 + c * 91) as u8;
        // Three planes with room at the end of each row, Cb and Cr in turn, V U Y A.
        let mut planar = vec![0; 40 * 4 * 3];
        let mut semi = vec![0; 40 * h + 80 * h];
        let mut packed = vec![0; 4 * w * h];
        for (y, x) in (0..h).flat_map(|y| (0..w).map(move |x| (y, x))) {
            for c in 0..3 {
                planar[c * 160 + y * 40 + x] = sample(x, y, c);
                packed[(y * w + x) * 4 + 2 - c] = sample(x, y, c);
            }
            semi[y * 40 + x] = sample(x, y, 0);
            for c in 1..3 {
                semi[40 * h + y * 80 + 2 * x + c - 1] = sample(x, y, c);
            }
        }
        let [mut a, mut b, mut c] = [(); 3].map(|_| Picture::default());
        a.set(w, h, 40, 4, &planar);
        let cb = Channel { at: 40 * h, stride: 80, step: 2 };
        b.set_channels(w, h, [Channel { at: 0, stride: 40, step: 1 }, cb, Channel { at: cb.at + 1, ..cb }], &semi);
        c.set_channels(w, h, [2, 1, 0].map(|at| Channel { at, stride: 4 * w, step: 4 }), &packed);
        for y in 0..h {
            let [ra, rb, rc] = [&a, &b, &c].map(|p| {
                let mut r = vec![0u32; w];
                p.row(y, &mut r);
                r
            });
            assert_eq!(ra, (0..w).map(|x| rgb(sample(x, y, 0), sample(x, y, 1), sample(x, y, 2))).collect::<Vec<_>>());
            assert!(ra == rb && ra == rc);
        }
        assert_eq!([rgb(0, 128, 128), rgb(255, 128, 128), rgb(54, 99, 255)], [0, 0xffffff, 0xfe0000]);
    }
}
