//! Framebuffer and rectangle decoders (Raw, CopyRect, Hextile, ZRLE, cursor).
//!
//! Every decoder puts the rectangle's pixels in a local buffer so the shared
//! framebuffer lock is only held for the final blit. The `_into` versions
//! reuse the caller's buffer: fresh memory for every picture costs more than
//! filling it.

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
/// Pixels are read and converted this many bytes at a time.
const PIECE: usize = 1 << 17;
/// Buffers up to this many bytes are kept for the next picture (a 5K screen).
const KEEP: usize = 64 << 20;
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
        if x >= self.width || y >= self.height {
            return;
        }
        let w = w.min(self.width - x);
        let h = h.min(self.height - y);
        // In place, starting with the rows that are about to be overwritten.
        let mut copy = |row: usize| {
            let s = (sy + row) * self.width + sx;
            self.pixels.copy_within(s..s + w, (y + row) * self.width + x);
        };
        if y > sy {
            (0..h).rev().for_each(&mut copy);
        } else {
            (0..h).for_each(&mut copy);
        }
    }
}

/// Colours 0-31 (or 0-63) as 0-255.
const fn widen<const N: usize>() -> [u8; N] {
    let max = N as u32 - 1;
    let mut t = [0; N];
    let mut i = 0;
    while i < N {
        t[i] = ((i as u32 * 255 + max / 2) / max) as u8;
        i += 1;
    }
    t
}
static WIDE5: [u8; 32] = widen();
static WIDE6: [u8; 64] = widen();

fn from_565(b: [u8; 2]) -> u32 {
    let v = u16::from_le_bytes(b);
    let (r, g, b) = (WIDE5[(v >> 11) as usize], WIDE6[(v >> 5) as usize & 63], WIDE5[v as usize & 31]);
    u32::from_be_bytes([0, r, g, b])
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// 0x00RRGGBB
    Full,
    Rgb565,
    Other,
}

/// Pixel converter for the negotiated pixel format, with fast paths for full
/// and 16-bit colour.
#[derive(Clone, Copy)]
pub struct Pix {
    pf: PixelFormat,
    kind: Kind,
    pub bpp: usize,
    pub cbpp: usize,
}

impl Pix {
    pub fn new(pf: PixelFormat) -> Self {
        let kind = match pf {
            PixelFormat::RGB888 => Kind::Full,
            PixelFormat::RGB565 => Kind::Rgb565,
            _ => Kind::Other,
        };
        Self { pf, kind, bpp: pf.bytes_per_pixel(), cbpp: pf.cpixel_bytes() }
    }
    #[inline]
    pub fn get(&self, b: &[u8]) -> u32 {
        match self.kind {
            Kind::Full => u32::from_le_bytes([b[0], b[1], b[2], 0]),
            Kind::Rgb565 => from_565([b[0], b[1]]),
            Kind::Other => self.pf.decode(b),
        }
    }

    /// Converts pixels of `size` bytes each (`bpp` or `cbpp`).
    fn row(&self, src: &[u8], size: usize, out: &mut [u32]) {
        match (self.kind, size) {
            (Kind::Full, 3) => {
                // Four at a time, as three whole words.
                let (src, src_end) = src.as_chunks::<12>();
                let (out, out_end) = out.as_chunks_mut::<4>();
                for (o, s) in out.iter_mut().zip(src) {
                    let word = |i: usize| u32::from_le_bytes([s[i], s[i + 1], s[i + 2], s[i + 3]]);
                    let (a, b, c) = (word(0), word(4), word(8));
                    *o = [a & 0xff_ffff, a >> 24 | (b & 0xffff) << 8, b >> 16 | (c & 0xff) << 16, c >> 8];
                }
                for (o, s) in out_end.iter_mut().zip(src_end.as_chunks::<3>().0) {
                    *o = u32::from_le_bytes([s[0], s[1], s[2], 0]);
                }
            }
            (Kind::Full, 4) => {
                for (o, s) in out.iter_mut().zip(src.as_chunks::<4>().0) {
                    *o = u32::from_le_bytes(*s) & 0xff_ffff;
                }
            }
            (Kind::Rgb565, 2) => {
                for (o, s) in out.iter_mut().zip(src.as_chunks::<2>().0) {
                    *o = from_565(*s);
                }
            }
            _ => {
                for (o, s) in out.iter_mut().zip(src.chunks_exact(size)) {
                    *o = self.get(s);
                }
            }
        }
    }
}

/// Makes room for `n` pixels. What is in them doesn't matter: every decoder
/// sets each pixel of its rectangle, or fails.
fn room(out: &mut Vec<u32>, n: usize) {
    if out.len() < n {
        out.resize(n, 0);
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

pub fn decode_raw<R: Read>(r: &mut R, w: usize, h: usize, pix: &Pix) -> Result<Vec<u32>> {
    let mut out = Vec::new();
    decode_raw_into(r, w, h, pix, &mut out)?;
    Ok(out)
}

/// `out[..w * h]` is the picture; it may be longer.
pub fn decode_raw_into<R: Read>(r: &mut R, w: usize, h: usize, pix: &Pix, out: &mut Vec<u32>) -> Result<()> {
    check_size(w, h)?;
    // Grown as the data arrives: a claimed size alone costs little.
    let total = w * h;
    let step = PIECE / pix.bpp;
    let mut bytes = vec![0; total.min(step) * pix.bpp];
    for at in (0..total).step_by(step) {
        let n = step.min(total - at);
        let b = &mut bytes[..n * pix.bpp];
        r.read_exact(b)?;
        room(out, at + n);
        pix.row(b, pix.bpp, &mut out[at..at + n]);
    }
    Ok(())
}

pub fn decode_hextile<R: Read>(r: &mut R, w: usize, h: usize, pix: &Pix) -> Result<Vec<u32>> {
    let mut out = Vec::new();
    decode_hextile_into(r, w, h, pix, &mut out)?;
    Ok(out)
}

/// `out[..w * h]` is the picture; it may be longer.
pub fn decode_hextile_into<R: Read>(r: &mut R, w: usize, h: usize, pix: &Pix, out: &mut Vec<u32>) -> Result<()> {
    check_size(w, h)?;
    // Grows a row of tiles at a time, as the data arrives.
    let (mut bg, mut fg) = (0u32, 0u32);
    for ty in (0..h).step_by(16) {
        room(out, w * (ty + 16).min(h));
        for tx in (0..w).step_by(16) {
            let tw = 16.min(w - tx);
            let th = 16.min(h - ty);
            let sub = read_u8(r)?;
            if sub & 1 != 0 {
                let mut bytes = [0u8; 16 * 16 * 4];
                let bytes = &mut bytes[..tw * th * pix.bpp];
                r.read_exact(bytes)?;
                for (row, b) in bytes.chunks_exact(tw * pix.bpp).enumerate() {
                    let d = (ty + row) * w + tx;
                    pix.row(b, pix.bpp, &mut out[d..d + tw]);
                }
                continue;
            }
            if sub & 2 != 0 {
                bg = read_pixel(r, pix)?;
            }
            if sub & 4 != 0 {
                fg = read_pixel(r, pix)?;
            }
            fill(out, w, tx, ty, tw, th, bg);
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
                        fill(out, w, tx + sx, ty + sy, sw, sh, c);
                    }
                }
            }
        }
    }
    Ok(())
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
    /// Unpacked tiles and the data on its way in, kept for the next rectangle.
    raw: Vec<u8>,
    piece: Vec<u8>,
}

/// The unpacked tile data still to be read.
struct Cur<'a> {
    b: &'a [u8],
    pix: Pix,
}

impl<'a> Cur<'a> {
    #[inline]
    fn u8(&mut self) -> Result<u8> {
        let Some((&v, rest)) = self.b.split_first() else { return Err(truncated()) };
        self.b = rest;
        Ok(v)
    }
    #[inline]
    fn cpixel(&mut self) -> Result<u32> {
        let pix = self.pix;
        Ok(pix.get(self.take(pix.cbpp)?))
    }
    #[inline]
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let Some((s, rest)) = self.b.split_at_checked(n) else { return Err(truncated()) };
        self.b = rest;
        Ok(s)
    }
    #[inline]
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

#[cold]
fn truncated() -> anyhow::Error {
    anyhow!("ZRLE data truncated")
}

/// Short runs are written as this many pixels at once; the next run then
/// overwrites the ones too many.
const BLOCK: usize = 8;

/// Room for a tile, row after row without gaps.
type Tile = [u32; 64 * 64 + BLOCK];

/// Pixels `i..i + run` of a tile of `n`. Returns where the next run starts.
#[inline]
fn put_run(tile: &mut Tile, n: usize, i: usize, run: usize, c: u32) -> Result<usize> {
    let end = i + run;
    if end > n {
        bail!("ZRLE run overflows tile");
    }
    if run <= BLOCK {
        tile[i..i + BLOCK].copy_from_slice(&[c; BLOCK]);
    } else {
        tile[i..end].fill(c);
    }
    Ok(end)
}

/// Rows of palette numbers of 1, 2 or 4 bits, each row starting on a new byte.
fn packed_rows(c: &mut Cur, pal: &[u32], tw: usize, th: usize, mut row_at: impl FnMut(usize, &mut dyn FnMut(&mut [u32]))) -> Result<()> {
    let bits = match pal.len() {
        2 => 1,
        3..=4 => 2,
        _ => 4,
    };
    let row_len = (tw * bits).div_ceil(8);
    let data = c.take(row_len * th)?;
    if bits == 1 {
        // Mostly text: four pixels for each half byte.
        let four: [[u32; 4]; 16] = std::array::from_fn(|half| std::array::from_fn(|i| pal[half >> (3 - i) & 1]));
        for (y, row) in data.chunks_exact(row_len).enumerate() {
            row_at(y, &mut |out| {
                for (o, b) in out.chunks_mut(8).zip(row) {
                    let (hi, lo) = (&four[(b >> 4) as usize], &four[(b & 15) as usize]);
                    if let Ok(o) = <&mut [u32; 8]>::try_from(&mut *o) {
                        o[..4].copy_from_slice(hi);
                        o[4..].copy_from_slice(lo);
                    } else {
                        o.iter_mut().zip(hi.iter().chain(lo)).for_each(|(o, p)| *o = *p);
                    }
                }
            });
        }
        return Ok(());
    }
    // Numbers past the end are found at the end of the tile.
    let mut all = [0u32; 16];
    all[..pal.len()].copy_from_slice(pal);
    let mut highest = 0;
    let (per_byte, mask) = (8 / bits, (1u8 << bits) - 1);
    for (y, row) in data.chunks_exact(row_len).enumerate() {
        row_at(y, &mut |out| {
            for (o, b) in out.chunks_mut(per_byte).zip(row) {
                let mut b = *b;
                for o in o {
                    b = b.rotate_left(bits as u32);
                    let i = b & mask;
                    highest = highest.max(i);
                    *o = all[(i & 15) as usize];
                }
            }
        });
    }
    if highest as usize >= pal.len() {
        bail!("bad palette index");
    }
    Ok(())
}

impl Default for Zrle {
    fn default() -> Self {
        Self::new()
    }
}

impl Zrle {
    pub fn new() -> Self {
        Self { z: Decompress::new(true), raw: Vec::new(), piece: Vec::new() }
    }

    /// Unpacks `input` into `out[*filled..]`, which grows as needed. `limit`:
    /// the most this rectangle can legitimately unpack to, so a small "zip
    /// bomb" can't fill memory.
    fn inflate(z: &mut Decompress, input: &[u8], out: &mut Vec<u8>, filled: &mut usize, limit: usize) -> Result<()> {
        let mut pos = 0usize;
        loop {
            if out.len() - *filled < 16384 {
                // No more than a little past the limit, where we give up.
                let more = (out.len() * 2 + 65536).min(limit + 32768);
                out.resize(more.max(out.len()), 0);
            }
            let (in_before, out_before) = (z.total_in(), z.total_out());
            z.decompress(&input[pos..], &mut out[*filled..], FlushDecompress::Sync)
                .map_err(|e| anyhow!("ZRLE zlib error: {e}"))?;
            let consumed = (z.total_in() - in_before) as usize;
            let produced = (z.total_out() - out_before) as usize;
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
        let mut out = Vec::new();
        self.decode_into(r, w, h, pix, &mut out)?;
        Ok(out)
    }

    /// `out[..w * h]` is the picture; it may be longer.
    pub fn decode_into<R: Read>(&mut self, r: &mut R, w: usize, h: usize, pix: &Pix, out: &mut Vec<u32>) -> Result<()> {
        check_size(w, h)?;
        let len = read_u32(r)? as usize;
        // Worst case: every pixel is its own run (colour + length byte), plus
        // a full palette per 64x64 tile.
        let limit = w * h * 5 + w.div_ceil(64) * h.div_ceil(64) * 600 + 65536;
        if len > limit {
            bail!("ZRLE rectangle is larger than it can legitimately be");
        }
        // Unpack each piece while the next is still on its way.
        let Self { z, raw, piece } = self;
        let start = (len * 4).min(limit).min(PREALLOC) + 16384;
        if raw.len() < start {
            raw.resize(start, 0);
        }
        if piece.len() < len.min(1 << 16) {
            piece.resize(len.min(1 << 16), 0);
        }
        let mut filled = 0;
        let mut left = len;
        while left > 0 {
            let n = left.min(piece.len());
            r.read_exact(&mut piece[..n])?;
            Self::inflate(z, &piece[..n], raw, &mut filled, limit)?;
            left -= n;
        }
        let done = tiles(&raw[..filled], w, h, pix, out);
        trim(raw);
        done
    }
}

fn tiles(data: &[u8], w: usize, h: usize, pix: &Pix, out: &mut Vec<u32>) -> Result<()> {
    let mut c = Cur { b: data, pix: *pix };
    let mut tile: Tile = [0; 64 * 64 + BLOCK];
    // Grows a row of tiles at a time, as they turn out to be there.
    for ty in (0..h).step_by(64) {
        room(out, w * (ty + 64).min(h));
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
                        pix.row(row, pix.cbpp, &mut out[d..d + tw]);
                    }
                }
                1 => {
                    let p = c.cpixel()?;
                    fill(out, w, tx, ty, tw, th, p);
                }
                2..=16 => {
                    let mut pal = [0u32; 16];
                    let pal = &mut pal[..sub as usize];
                    for p in pal.iter_mut() {
                        *p = c.cpixel()?;
                    }
                    packed_rows(&mut c, pal, tw, th, |y, put| {
                        let d = (ty + y) * w + tx;
                        put(&mut out[d..d + tw]);
                    })?;
                }
                128 | 130..=255 => {
                    let mut i = 0;
                    if sub == 128 {
                        while i < n {
                            let p = c.cpixel()?;
                            let run = c.run_len()?;
                            i = put_run(&mut tile, n, i, run, p)?;
                        }
                    } else {
                        let mut pal = [0u32; 127];
                        let pal = &mut pal[..sub as usize - 128];
                        for p in pal.iter_mut() {
                            *p = c.cpixel()?;
                        }
                        while i < n {
                            let b = c.u8()?;
                            let Some(&p) = pal.get((b & 127) as usize) else { bail!("bad palette index") };
                            let run = if b & 128 != 0 { c.run_len()? } else { 1 };
                            i = put_run(&mut tile, n, i, run, p)?;
                        }
                    }
                    for (y, row) in tile[..n].chunks_exact(tw).enumerate() {
                        let d = (ty + y) * w + tx;
                        out[d..d + tw].copy_from_slice(row);
                    }
                }
                _ => bail!("invalid ZRLE subencoding {sub}"),
            }
        }
    }
    Ok(())
}

/// Lets go of a buffer that is too large to keep around.
pub fn trim<T>(buffer: &mut Vec<T>) {
    if std::mem::size_of_val(&buffer[..]) > KEEP {
        *buffer = Vec::new();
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
    fn fast_colours_match_the_general_conversion() {
        for v in 0..=u16::MAX {
            let b = v.to_le_bytes();
            assert_eq!(from_565(b), PixelFormat::RGB565.decode(&b), "{v:04x}");
        }
        let bytes: Vec<u8> = (0..600u32).map(|i| ((i * 7919) >> 3) as u8).collect();
        for pf in [PixelFormat::RGB888, PixelFormat::RGB565, PixelFormat::BGR233] {
            let pix = Pix::new(pf);
            for size in [pix.bpp, pix.cbpp] {
                for n in 0..40 {
                    let src = &bytes[..n * size];
                    let mut out = vec![0; n];
                    pix.row(src, size, &mut out);
                    let want: Vec<u32> = src.chunks(size).map(|p| pf.decode(&[p, &[0; 4][..pix.bpp - size]].concat())).collect();
                    assert_eq!(out, want, "{pf:?}, {size} bytes each");
                }
            }
        }
    }

    #[test]
    fn copies_within_the_screen_may_overlap() {
        let (fw, fh) = (13, 11);
        let screen = |sx, sy, x, y, w, h| {
            let mut fb = Framebuffer::new(fw, fh);
            fb.pixels.iter_mut().enumerate().for_each(|(i, p)| *p = i as u32);
            let mut want = fb.pixels.clone();
            for (r, c) in (0..h).flat_map(|r| (0..w).map(move |c| (r, c))) {
                if sx + c < fw && sy + r < fh && x + c < fw && y + r < fh {
                    want[(y + r) * fw + x + c] = ((sy + r) * fw + sx + c) as u32;
                }
            }
            fb.copy_rect(sx, sy, x, y, w, h);
            assert_eq!(fb.pixels, want, "{w}x{h} from {sx},{sy} to {x},{y}");
        };
        for at in 0..5usize.pow(4) {
            let n = |i: u32| at / 5usize.pow(i) % 5 * 3;
            for (w, h) in [(1, 1), (5, 4), (13, 11), (20, 2)] {
                screen(n(0), n(1), n(2), n(3), w, h);
            }
        }
    }

    /// ZRLE tiles as the standard describes them, one pixel at a time.
    fn plain_zrle(mut b: &[u8], w: usize, h: usize, pf: PixelFormat) -> Option<Vec<u32>> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, rest) = b.split_at_checked(n)?;
            *b = rest;
            Some(a)
        }
        fn run(b: &mut &[u8]) -> Option<usize> {
            let mut n = 1;
            loop {
                let v = take(b, 1)?[0];
                n += v as usize;
                if v != 255 {
                    return Some(n);
                }
            }
        }
        let size = pf.cpixel_bytes();
        let colour = |b: &mut &[u8]| take(b, size).map(|p| pf.decode(p));
        let mut out = vec![0; w * h];
        for (ty, tx) in (0..h).step_by(64).flat_map(|ty| (0..w).step_by(64).map(move |tx| (ty, tx))) {
            let (tw, th) = (64.min(w - tx), 64.min(h - ty));
            let kind = take(&mut b, 1)?[0] as usize;
            let colours = match kind { 0 | 128 => 0, 1..=16 => kind, 130.. => kind - 128, _ => return None };
            let pal = (0..colours).map(|_| colour(&mut b)).collect::<Option<Vec<_>>>()?;
            let mut tile = Vec::new();
            match kind {
                0 => tile = (0..tw * th).map(|_| colour(&mut b)).collect::<Option<_>>()?,
                1 => tile.resize(tw * th, pal[0]),
                2..=16 => {
                    let bits = match kind { 2 => 1, 3 | 4 => 2, _ => 4 };
                    for _ in 0..th {
                        let row = take(&mut b, (tw * bits).div_ceil(8))?;
                        for x in 0..tw {
                            let v = row[x * bits / 8] as usize >> (8 - bits - x * bits % 8) & ((1 << bits) - 1);
                            tile.push(*pal.get(v)?);
                        }
                    }
                }
                _ => {
                    while tile.len() < tw * th {
                        let (c, n) = if kind == 128 {
                            (colour(&mut b)?, run(&mut b)?)
                        } else {
                            let v = take(&mut b, 1)?[0] as usize;
                            (*pal.get(v & 127)?, if v > 127 { run(&mut b)? } else { 1 })
                        };
                        tile.resize(tile.len() + n, c);
                    }
                    if tile.len() > tw * th {
                        return None;
                    }
                }
            }
            for (i, p) in tile.into_iter().enumerate() {
                out[(ty + i / tw) * w + tx + i % tw] = p;
            }
        }
        Some(out)
    }

    #[test]
    fn unpacks_exactly_what_the_standard_says() {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(11);
        let (mut good, mut bad) = (0, 0);
        // One buffer for all, so leftovers of earlier pictures would show.
        let mut out = Vec::new();
        for round in 0..3000 {
            let pf = [PixelFormat::RGB888, PixelFormat::RGB565, PixelFormat::BGR233][round % 3];
            let (w, h) = (rng.gen_range(1..140), rng.gen_range(1..80));
            let mut raw = Vec::new();
            for (ty, tx) in (0..h).step_by(64).flat_map(|ty| (0..w).step_by(64).map(move |tx| (ty, tx))) {
                let (tw, th) = (64.min(w - tx), 64.min(h - ty));
                let kind = [0, 1, 2, 3, 4, 5, 9, 16, 128, 130, 131, 200, 255][rng.gen_range(0..13)];
                let colours = match kind { 0 | 128 => 0, 1..=16 => kind, _ => kind - 128 };
                raw.push(kind as u8);
                let mut bytes = |raw: &mut Vec<u8>, n: usize| raw.extend((0..n).map(|_| rng.gen::<u8>()));
                bytes(&mut raw, colours * pf.cpixel_bytes());
                match kind {
                    0 => bytes(&mut raw, tw * th * pf.cpixel_bytes()),
                    1 => {}
                    2..=16 => {
                        let bits = match kind { 2 => 1, 3 | 4 => 2, _ => 4 };
                        for _ in 0..th {
                            let mut row = vec![0u8; (tw * bits).div_ceil(8)];
                            for x in 0..tw {
                                row[x * bits / 8] |= (rng.gen_range(0..kind) << (8 - bits - x * bits % 8)) as u8;
                            }
                            raw.extend(row);
                        }
                    }
                    _ => {
                        let mut left = tw * th;
                        while left > 0 {
                            let n = if rng.gen_bool(0.1) { rng.gen_range(1..=left) } else { rng.gen_range(1..=left.min(12)) };
                            if kind == 128 {
                                raw.extend((0..pf.cpixel_bytes()).map(|_| rng.gen::<u8>()));
                            } else {
                                raw.push(rng.gen_range(0..colours) as u8 | if n > 1 { 128 } else { 0 });
                            }
                            if n > 1 || kind == 128 {
                                raw.extend(std::iter::repeat_n(255, (n - 1) / 255));
                                raw.push(((n - 1) % 255) as u8);
                            }
                            left -= n;
                        }
                    }
                }
            }
            // Some are damaged: both must refuse the same ones.
            if round % 4 == 0 {
                let at = rng.gen_range(0..raw.len());
                raw[at] = rng.gen();
            }
            if round % 16 == 1 {
                raw.truncate(rng.gen_range(0..raw.len()));
            }
            let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(&raw).unwrap();
            let data = z.finish().unwrap();
            let msg = [&(data.len() as u32).to_be_bytes()[..], &data].concat();
            let got = Zrle::new().decode_into(&mut msg.as_slice(), w, h, &Pix::new(pf), &mut out);
            match plain_zrle(&raw, w, h, pf) {
                Some(want) => {
                    got.unwrap();
                    assert!(out[..w * h] == want, "round {round}, {w}x{h}, {pf:?}");
                    good += 1;
                }
                None => {
                    assert!(got.is_err(), "round {round}, {w}x{h}, {pf:?}");
                    bad += 1;
                }
            }
        }
        assert!(good > 2000 && bad > 100, "{good} good, {bad} damaged");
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
