//! Framebuffer and rectangle decoders (Raw, CopyRect, Hextile, ZRLE, cursor).
//!
//! Every decoder returns the rectangle's pixels in a local buffer so the
//! shared framebuffer lock is only held for the final blit.

use std::io::Read;

use anyhow::{anyhow, bail, Result};
use flate2::{Decompress, FlushDecompress};

use crate::rfb::{read_u32, read_u8, read_vec};
use crate::tuning::PixelFormat;

/// Largest screen accepted (an 8K display is 33 million pixels). Everything a
/// server can make us allocate is bounded by this.
pub const MAX_PIXELS: usize = 64 << 20;
/// Longest screen side accepted: graphics cards take no larger textures, and
/// drawing one that is too large ends the program.
pub const MAX_SIDE: usize = 16384;
/// Most memory taken for a rectangle before its data has arrived.
const PREALLOC: usize = 8 << 20;
/// Largest cursor side accepted (macOS enlarges the cursor when shaken).
const MAX_CURSOR: usize = 1024;

/// Rejects sizes a hostile server could use to exhaust memory.
pub fn check_size(w: usize, h: usize) -> Result<()> {
    match w.checked_mul(h) {
        Some(n) if n <= MAX_PIXELS && w <= MAX_SIDE && h <= MAX_SIDE => Ok(()),
        _ => bail!("server sent an unreasonable screen size ({w}x{h})"),
    }
}

/// `check_size` for a whole screen, which also can't be empty: nothing can be
/// drawn into a window or texture with no pixels.
pub fn check_screen(w: usize, h: usize) -> Result<()> {
    if w == 0 || h == 0 {
        bail!("server sent an unreasonable screen size ({w}x{h})");
    }
    check_size(w, h)
}

/// Rejects a rectangle that doesn't lie within a `fw` x `fh` screen.
pub fn check_rect(x: usize, y: usize, w: usize, h: usize, fw: usize, fh: usize) -> Result<()> {
    let fits = |at: usize, len: usize, max: usize| at.checked_add(len).is_some_and(|end| end <= max);
    if !fits(x, w, fw) || !fits(y, h, fh) {
        bail!("server sent a rectangle outside the screen ({w}x{h} at {x},{y})");
    }
    Ok(())
}

pub struct Framebuffer {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Framebuffer {
    pub fn new(width: usize, height: usize) -> Self {
        Self { width, height, pixels: vec![0; width * height] }
    }

    pub fn resize(&mut self, width: usize, height: usize) {
        *self = Self::new(width, height);
    }

    /// Copy a w*h block of pixels to (x, y), clipped to the framebuffer.
    pub fn blit(&mut self, x: usize, y: usize, w: usize, h: usize, src: &[u32]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let cw = w.min(self.width - x);
        let ch = h.min(self.height - y);
        for row in 0..ch {
            let d = (y + row) * self.width + x;
            self.pixels[d..d + cw].copy_from_slice(&src[row * w..row * w + cw]);
        }
    }

    pub fn copy_rect(&mut self, sx: usize, sy: usize, x: usize, y: usize, w: usize, h: usize) {
        if sx >= self.width || sy >= self.height {
            return;
        }
        let w = w.min(self.width - sx);
        let h = h.min(self.height - sy);
        let mut tmp = Vec::with_capacity(w * h);
        for row in 0..h {
            let s = (sy + row) * self.width + sx;
            tmp.extend_from_slice(&self.pixels[s..s + w]);
        }
        self.blit(x, y, w, h, &tmp);
    }
}

/// Pixel converter for the negotiated pixel format, with a fast path for
/// full-colour 0x00RRGGBB.
#[derive(Clone, Copy)]
pub struct Pix {
    pf: PixelFormat,
    fast: bool,
    pub bpp: usize,
    pub cbpp: usize,
}

impl Pix {
    pub fn new(pf: PixelFormat) -> Self {
        Self { pf, fast: pf == PixelFormat::RGB888, bpp: pf.bytes_per_pixel(), cbpp: pf.cpixel_bytes() }
    }
    #[inline]
    pub fn get(&self, b: &[u8]) -> u32 {
        if self.fast {
            u32::from_le_bytes([b[0], b[1], b[2], 0])
        } else {
            self.pf.decode(b)
        }
    }
}

fn read_pixel<R: Read>(r: &mut R, pix: &Pix) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b[..pix.bpp])?;
    Ok(pix.get(&b[..pix.bpp]))
}

fn fill(out: &mut [u32], stride: usize, x: usize, y: usize, w: usize, h: usize, c: u32) {
    for row in y..y + h {
        out[row * stride + x..row * stride + x + w].fill(c);
    }
}

/// Pixels `i..i + run` of a tile `tw` wide, counted row by row.
fn fill_run(tile: &mut [u32], stride: usize, tw: usize, mut i: usize, run: usize, c: u32) {
    let end = i + run;
    while i < end {
        let (x, y) = (i % tw, i / tw);
        let n = (tw - x).min(end - i);
        tile[y * stride + x..][..n].fill(c);
        i += n;
    }
}

pub fn decode_raw<R: Read>(r: &mut R, w: usize, h: usize, pix: &Pix) -> Result<Vec<u32>> {
    check_size(w, h)?;
    // Grown as the data arrives: a claimed size alone costs little.
    let total = w * h * pix.bpp;
    let mut bytes = Vec::new();
    while bytes.len() < total {
        let at = bytes.len();
        bytes.resize(total.min(at + PREALLOC), 0);
        r.read_exact(&mut bytes[at..])?;
    }
    Ok(bytes.chunks_exact(pix.bpp).map(|c| pix.get(c)).collect())
}

pub fn decode_hextile<R: Read>(r: &mut R, w: usize, h: usize, pix: &Pix) -> Result<Vec<u32>> {
    check_size(w, h)?;
    // Grows a row of tiles at a time, as the data arrives.
    let mut out = Vec::new();
    let (mut bg, mut fg) = (0u32, 0u32);
    for ty in (0..h).step_by(16) {
        out.resize(w * (ty + 16).min(h), 0);
        for tx in (0..w).step_by(16) {
            let tw = 16.min(w - tx);
            let th = 16.min(h - ty);
            let sub = read_u8(r)?;
            if sub & 1 != 0 {
                let px = decode_raw(r, tw, th, pix)?;
                for row in 0..th {
                    let d = (ty + row) * w + tx;
                    out[d..d + tw].copy_from_slice(&px[row * tw..row * tw + tw]);
                }
                continue;
            }
            if sub & 2 != 0 {
                bg = read_pixel(r, pix)?;
            }
            if sub & 4 != 0 {
                fg = read_pixel(r, pix)?;
            }
            fill(&mut out, w, tx, ty, tw, th, bg);
            if sub & 8 != 0 {
                let n = read_u8(r)?;
                for _ in 0..n {
                    let c = if sub & 16 != 0 { read_pixel(r, pix)? } else { fg };
                    let xy = read_u8(r)?;
                    let wh = read_u8(r)?;
                    let sx = (xy >> 4) as usize;
                    let sy = (xy & 15) as usize;
                    let sw = ((wh >> 4) as usize + 1).min(tw.saturating_sub(sx));
                    let sh = ((wh & 15) as usize + 1).min(th.saturating_sub(sy));
                    if sw > 0 && sh > 0 {
                        fill(&mut out, w, tx + sx, ty + sy, sw, sh, c);
                    }
                }
            }
        }
    }
    out.resize(w * h, 0);
    Ok(out)
}

/// Cursor shape from the RichCursor pseudo-encoding. Drawn locally so the
/// pointer moves instantly no matter how slow the link is.
#[derive(Clone, PartialEq)]
pub struct Cursor {
    pub w: usize,
    pub h: usize,
    pub hot_x: usize,
    pub hot_y: usize,
    pub pixels: Vec<u32>,
    pub mask: Vec<bool>,
}

pub fn decode_cursor<R: Read>(r: &mut R, hot_x: usize, hot_y: usize, w: usize, h: usize, pix: &Pix) -> Result<Cursor> {
    if w > MAX_CURSOR || h > MAX_CURSOR {
        bail!("server sent an unreasonable cursor size ({w}x{h})");
    }
    let pixels = decode_raw(r, w, h, pix)?;
    let stride = w.div_ceil(8);
    let m = read_vec(r, stride * h)?;
    // One bit per pixel, MSB first, each row padded to a whole byte.
    let mask = (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            m[y * stride + x / 8] & (0x80 >> (x % 8)) != 0
        })
        .collect();
    Ok(Cursor { w, h, hot_x, hot_y, pixels, mask })
}

/// ZRLE keeps one zlib stream alive for the whole connection.
pub struct Zrle {
    z: Decompress,
}

struct Cur<'a> {
    b: &'a [u8],
    p: usize,
    pix: Pix,
}

impl Cur<'_> {
    fn u8(&mut self) -> Result<u8> {
        let v = *self.b.get(self.p).ok_or_else(|| anyhow!("ZRLE data truncated"))?;
        self.p += 1;
        Ok(v)
    }
    fn cpixel(&mut self) -> Result<u32> {
        let n = self.pix.cbpp;
        let s = self.b.get(self.p..self.p + n).ok_or_else(|| anyhow!("ZRLE data truncated"))?;
        self.p += n;
        Ok(self.pix.get(s))
    }
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        let s = self.b.get(self.p..self.p + n).ok_or_else(|| anyhow!("ZRLE data truncated"))?;
        self.p += n;
        Ok(s)
    }
    fn run_len(&mut self) -> Result<usize> {
        let mut n = 1usize;
        loop {
            let b = self.u8()?;
            n += b as usize;
            if b != 255 {
                return Ok(n);
            }
        }
    }
}

impl Default for Zrle {
    fn default() -> Self {
        Self::new()
    }
}

impl Zrle {
    pub fn new() -> Self {
        Self { z: Decompress::new(true) }
    }

    /// Unpacks `input` into `out[*filled..]`, which grows as needed. `limit`:
    /// the most this rectangle can legitimately unpack to, so a small "zip
    /// bomb" can't fill memory.
    fn inflate(&mut self, input: &[u8], out: &mut Vec<u8>, filled: &mut usize, limit: usize) -> Result<()> {
        let mut pos = 0usize;
        loop {
            if out.len() - *filled < 16384 {
                // No more than a little past the limit, where we give up.
                out.resize((out.len() * 2 + 65536).min(limit + 32768), 0);
            }
            let (in_before, out_before) = (self.z.total_in(), self.z.total_out());
            self.z
                .decompress(&input[pos..], &mut out[*filled..], FlushDecompress::Sync)
                .map_err(|e| anyhow!("ZRLE zlib error: {e}"))?;
            let consumed = (self.z.total_in() - in_before) as usize;
            let produced = (self.z.total_out() - out_before) as usize;
            pos += consumed;
            *filled += produced;
            if *filled > limit {
                bail!("ZRLE data unpacks to more than the rectangle can hold");
            }
            // Done once all input is consumed and zlib had spare output room.
            if (pos >= input.len() && *filled < out.len()) || (consumed == 0 && produced == 0) {
                return Ok(());
            }
        }
    }

    pub fn decode<R: Read>(&mut self, r: &mut R, w: usize, h: usize, pix: &Pix) -> Result<Vec<u32>> {
        check_size(w, h)?;
        let len = read_u32(r)? as usize;
        // Worst case: every pixel is its own run (colour + length byte), plus
        // a full palette per 64x64 tile.
        let limit = w * h * 5 + w.div_ceil(64) * h.div_ceil(64) * 600 + 65536;
        if len > limit {
            bail!("ZRLE rectangle is larger than it can legitimately be");
        }
        // Unpack each piece while the next is still on its way.
        let mut raw = vec![0u8; (len * 4).min(limit).min(PREALLOC) + 16384];
        let mut filled = 0;
        let mut piece = vec![0u8; len.min(1 << 16)];
        let mut left = len;
        while left > 0 {
            let n = left.min(piece.len());
            r.read_exact(&mut piece[..n])?;
            self.inflate(&piece[..n], &mut raw, &mut filled, limit)?;
            left -= n;
        }
        let mut c = Cur { b: &raw[..filled], p: 0, pix: *pix };
        // Grows a row of tiles at a time, as they turn out to be there.
        let mut out = Vec::new();

        for ty in (0..h).step_by(64) {
            out.resize(w * (ty + 64).min(h), 0);
            for tx in (0..w).step_by(64) {
                let tw = 64.min(w - tx);
                let th = 64.min(h - ty);
                let n = tw * th;
                let sub = c.u8()?;
                match sub {
                    0 => {
                        let bytes = c.take(n * pix.cbpp)?;
                        for (y, row) in bytes.chunks_exact(tw * pix.cbpp).enumerate() {
                            let d = (ty + y) * w + tx;
                            for (o, p) in out[d..d + tw].iter_mut().zip(row.chunks_exact(pix.cbpp)) {
                                *o = pix.get(p);
                            }
                        }
                    }
                    1 => {
                        let p = c.cpixel()?;
                        fill(&mut out, w, tx, ty, tw, th, p);
                    }
                    2..=16 => {
                        let pal = (0..sub).map(|_| c.cpixel()).collect::<Result<Vec<_>>>()?;
                        let bits: u8 = match sub {
                            2 => 1,
                            3..=4 => 2,
                            _ => 4,
                        };
                        let mask = (1u8 << bits) - 1;
                        for y in 0..th {
                            let (mut byte, mut left) = (0u8, 0u8);
                            for x in 0..tw {
                                if left == 0 {
                                    byte = c.u8()?;
                                    left = 8;
                                }
                                left -= bits;
                                let idx = ((byte >> left) & mask) as usize;
                                out[(ty + y) * w + tx + x] =
                                    *pal.get(idx).ok_or_else(|| anyhow!("bad palette index"))?;
                            }
                        }
                    }
                    128 => {
                        let mut i = 0;
                        while i < n {
                            let p = c.cpixel()?;
                            let run = c.run_len()?;
                            if i + run > n {
                                bail!("ZRLE run overflows tile");
                            }
                            fill_run(&mut out[ty * w + tx..], w, tw, i, run, p);
                            i += run;
                        }
                    }
                    130..=255 => {
                        let pal = (0..sub - 128).map(|_| c.cpixel()).collect::<Result<Vec<_>>>()?;
                        let mut i = 0;
                        while i < n {
                            let b = c.u8()?;
                            let p = *pal
                                .get((b & 127) as usize)
                                .ok_or_else(|| anyhow!("bad palette index"))?;
                            let run = if b & 128 != 0 { c.run_len()? } else { 1 };
                            if i + run > n {
                                bail!("ZRLE run overflows tile");
                            }
                            fill_run(&mut out[ty * w + tx..], w, tw, i, run, p);
                            i += run;
                        }
                    }
                    _ => bail!("invalid ZRLE subencoding {sub}"),
                }
            }
        }
        out.resize(w * h, 0);
        Ok(out)
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use crate::tuning::PixelFormat;
    use std::io::Write;

    #[test]
    fn hostile_sizes_are_refused_before_allocating() {
        let pix = Pix::new(PixelFormat::RGB888);
        let mut none: &[u8] = &[];
        assert!(decode_raw(&mut none, 65535, 65535, &pix).is_err());
        assert!(decode_hextile(&mut none, 65535, 65535, &pix).is_err());
        assert!(decode_cursor(&mut none, 0, 0, 5000, 5000, &pix).is_err());
        let mut len: &[u8] = &u32::MAX.to_be_bytes();
        let e = Zrle::new().decode(&mut len, 64, 64, &pix).unwrap_err().to_string();
        assert!(e.contains("larger"), "{e}");
    }

    #[test]
    fn thin_screens_no_texture_could_hold_are_refused() {
        assert!(check_size(65535, 1).is_err());
        assert!(check_size(1, 65535).is_err());
        assert!(check_size(MAX_SIDE + 1, 1).is_err());
        assert!(check_size(MAX_SIDE, 4096).is_ok());
        assert!(check_size(7680, 4320).is_ok());
    }

    #[test]
    fn rectangles_outside_the_screen_are_refused() {
        assert!(check_rect(0, 0, 100, 50, 100, 50).is_ok());
        assert!(check_rect(1, 0, 100, 50, 100, 50).is_err());
        assert!(check_rect(0, 0, 8192, 8192, 100, 50).is_err());
        assert!(check_rect(usize::MAX, 0, 2, 1, 100, 50).is_err());
    }

    /// Remembers the largest single read asked for, which is as much as the
    /// buffer had grown by.
    struct Largest(usize);
    impl Read for Largest {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0 = self.0.max(buf.len());
            Ok(0)
        }
    }

    #[test]
    fn a_claimed_size_alone_allocates_little() {
        let pix = Pix::new(PixelFormat::RGB888);
        let mut r = Largest(0);
        assert!(decode_raw(&mut r, 8192, 8192, &pix).is_err());
        assert!(r.0 <= PREALLOC, "{}", r.0);
    }

    #[test]
    fn zip_bomb_is_refused() {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        z.write_all(&vec![0u8; 50 << 20]).unwrap();
        let data = z.finish().unwrap();
        let mut msg = (data.len() as u32).to_be_bytes().to_vec();
        msg.extend(data);
        let e = Zrle::new().decode(&mut msg.as_slice(), 64, 64, &Pix::new(PixelFormat::RGB888)).unwrap_err().to_string();
        assert!(e.contains("unpacks") || e.contains("larger"), "{e}");
    }

    #[test]
    fn random_server_data_never_panics() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        for i in 0..4000 {
            let mut b = vec![0u8; rng.gen_range(0..600)];
            rng.fill(&mut b[..]);
            let pf = [PixelFormat::RGB888, PixelFormat::RGB565, PixelFormat::BGR233][i % 3];
            let pix = Pix::new(pf);
            let (w, h) = (rng.gen_range(0..90), rng.gen_range(0..90));
            let _ = decode_hextile(&mut b.as_slice(), w, h, &pix);
            let _ = decode_cursor(&mut b.as_slice(), 0, 0, w, h, &pix);
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(&b).unwrap();
            let data = z.finish().unwrap();
            let mut msg = (data.len() as u32).to_be_bytes().to_vec();
            msg.extend(data);
            let _ = Zrle::new().decode(&mut msg.as_slice(), w, h, &pix);
        }
    }
}

#[cfg(test)]
mod speed {
    use super::*;
    use std::io::Write;
    use std::time::Instant;

    /// Like a desktop: photo-like tiles (no repeats), text-like tiles
    /// (palette) and plain ones.
    pub fn screen(w: usize, h: usize, photo_share: usize) -> Vec<u8> {
        let mut raw = Vec::new();
        let mut seed = 1u32;
        for (n, ty) in (0..h).step_by(64).enumerate() {
            for (m, tx) in (0..w).step_by(64).enumerate() {
                let (tw, th) = (64.min(w - tx), 64.min(h - ty));
                let kind = (n * 7 + m * 3) % 10;
                if kind < photo_share {
                    raw.push(0);
                    for y in 0..th {
                        for x in 0..tw {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            let noise = (seed >> 29) as u8;
                            raw.extend([(tx + x) as u8 / 2 + noise, (ty + y) as u8 / 2 + noise, (x + y) as u8 + noise]);
                        }
                    }
                } else if kind < 9 {
                    raw.extend([2, 255, 255, 255, 20, 20, 20]);
                    for _ in 0..th * tw.div_ceil(8) {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        raw.push(if seed >> 30 == 0 { (seed >> 16) as u8 } else { 0 });
                    }
                } else {
                    raw.extend([1, 40, 40, 40]);
                }
            }
        }
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(&raw).unwrap();
        z.flush().unwrap();
        let data = z.get_ref().clone();
        let mut msg = (data.len() as u32).to_be_bytes().to_vec();
        msg.extend(data);
        msg
    }

    #[test]
    #[ignore = "a measurement, run with --release"]
    fn full_screen() {
        let pix = Pix::new(PixelFormat::RGB888);
        for (name, share) in [("windows and text", 2), ("half photo", 5), ("all photo", 10)] {
            let msg = screen(1920, 1080, share);
            let mut best = std::time::Duration::MAX;
            for _ in 0..12 {
                let t = Instant::now();
                Zrle::new().decode(&mut msg.as_slice(), 1920, 1080, &pix).unwrap();
                best = best.min(t.elapsed());
            }
            println!("1080p {name}: {} KB, unpacked in {:.1} ms", msg.len() / 1024, best.as_secs_f64() * 1e3);
        }
    }
}
