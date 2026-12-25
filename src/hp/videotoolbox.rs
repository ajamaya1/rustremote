//! HEVC 4:4:4 decoding with Apple's own decoder (VideoToolbox), on Macs,
//! iPads and iPhones.
//!
//! As with NVIDIA's, one decoder handles all strips of the screen, and every
//! picture is taken as soon as it is decoded. Its memory is read in place, not
//! copied first: `Pixels` holds on to it until the next picture.

use std::ffi::{c_int, c_void};
use std::ptr::{null, null_mut};
use std::sync::Mutex;

use anyhow::{bail, ensure, Context, Result};

use super::video::{Channel, Decoder, Picture, MAX_SIDE};

type Ref = *const c_void;
type Status = i32;

/// '444f': 8 bit, full range, a plane of Y and one of Cb and Cr in turn.
const FORMAT_444F: u32 = u32::from_be_bytes(*b"444f");
const CF_NUMBER_SINT32: isize = 3;
const ASSURE_MEMORY_NOW: u32 = 1;
const LOCK_READ_ONLY: u64 = 1;
/// Parameter sets one picture may bring, and the size of each. A Mac sends
/// three small ones.
const MAX_SETS: usize = 32;
const MAX_SET: usize = u16::MAX as usize;

/// CMTime.
#[repr(C)]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

#[repr(C)]
struct Dimensions {
    width: i32,
    height: i32,
}

type Output = unsafe extern "C" fn(*mut c_void, *mut c_void, Status, u32, Ref, Time, Time);

/// VTDecompressionOutputCallbackRecord.
#[repr(C)]
struct OutputRecord {
    callback: Output,
    user: *mut c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    #[cfg(not(target_abi = "sim"))]
    static kCFBooleanTrue: Ref;
    fn CFRelease(r: Ref);
    fn CFRetain(r: Ref) -> Ref;
    fn CFDictionaryCreate(alloc: Ref, keys: *const Ref, values: *const Ref, n: isize, key_calls: *const c_void, value_calls: *const c_void) -> Ref;
    fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFGetTypeID(r: Ref) -> usize;
    fn CFNumberCreate(alloc: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFStringCreateWithBytes(alloc: Ref, bytes: *const u8, n: isize, encoding: u32, external: u8) -> Ref;
    fn CFDataGetLength(d: Ref) -> isize;
    fn CFDataGetBytePtr(d: Ref) -> *const u8;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    static kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms: Ref;
    fn CMVideoFormatDescriptionCreateFromHEVCParameterSets(alloc: Ref, n: usize, sets: *const *const u8, sizes: *const usize, header: c_int, extensions: Ref, out: *mut Ref) -> Status;
    fn CMVideoFormatDescriptionGetDimensions(f: Ref) -> Dimensions;
    fn CMFormatDescriptionGetExtension(f: Ref, key: Ref) -> Ref;
    fn CMBlockBufferCreateWithMemoryBlock(alloc: Ref, memory: *mut c_void, len: usize, block_alloc: Ref, source: *const c_void, offset: usize, data_len: usize, flags: u32, out: *mut Ref) -> Status;
    fn CMBlockBufferReplaceDataBytes(source: *const c_void, block: Ref, offset: usize, len: usize) -> Status;
    fn CMSampleBufferCreateReady(alloc: Ref, data: Ref, format: Ref, samples: isize, timings: isize, timing: *const c_void, sizes: isize, size: *const usize, out: *mut Ref) -> Status;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: Ref;
    static kCVPixelBufferIOSurfacePropertiesKey: Ref;
    fn CVPixelBufferGetPixelFormatType(b: Ref) -> u32;
    fn CVPixelBufferGetPlaneCount(b: Ref) -> usize;
    fn CVPixelBufferGetWidthOfPlane(b: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(b: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetBytesPerRowOfPlane(b: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(b: Ref, plane: usize) -> *const u8;
    fn CVPixelBufferLockBaseAddress(b: Ref, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(b: Ref, flags: u64) -> i32;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    #[cfg(not(target_abi = "sim"))]
    static kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder: Ref;
    fn VTDecompressionSessionCreate(alloc: Ref, format: Ref, decoder: Ref, output: Ref, callback: *const OutputRecord, out: *mut Ref) -> Status;
    fn VTDecompressionSessionInvalidate(s: Ref);
    fn VTDecompressionSessionCanAcceptFormatDescription(s: Ref, format: Ref) -> u8;
    fn VTDecompressionSessionDecodeFrame(s: Ref, sample: Ref, flags: u32, frame: *mut c_void, info: *mut u32) -> Status;
}

/// An object we own one reference to.
struct Cf(Ref);

impl Cf {
    /// `None` for null.
    fn new(r: Ref) -> Option<Self> {
        (!r.is_null()).then_some(Cf(r))
    }

    fn dictionary(pairs: &[(Ref, Ref)]) -> Option<Self> {
        let (k, v): (Vec<Ref>, Vec<Ref>) = pairs.iter().copied().unzip();
        // SAFETY: as many keys as values, all CF objects, which it retains.
        Self::new(unsafe { CFDictionaryCreate(null(), k.as_ptr(), v.as_ptr(), k.len() as isize, &raw const kCFTypeDictionaryKeyCallBacks, &raw const kCFTypeDictionaryValueCallBacks) })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: never null, and this is our own reference.
        unsafe { CFRelease(self.0) }
    }
}

fn ok(code: Status, what: &str) -> Result<()> {
    ensure!(code == 0, "{what} failed (VideoToolbox error {code})");
    Ok(())
}

// --------------------------------------------------------------- the data --

/// The units of a picture, without their start codes.
fn units(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    /// Offset of the next 00 00 01.
    fn start(d: &[u8]) -> Option<usize> {
        let mut i = 0;
        while let Some(&last) = d.get(i + 2) {
            match last {
                0 => i += 1,
                1 if d[i..i + 2] == [0, 0] => return Some(i),
                _ => i += 3,
            }
        }
        None
    }
    let mut rest = start(data).map_or(&[][..], |i| &data[i + 3..]);
    std::iter::from_fn(move || {
        while !rest.is_empty() {
            let (unit, next) = match start(rest) {
                Some(i) => (&rest[..i], &rest[i + 3..]),
                None => (rest, &[][..]),
            };
            rest = next;
            // Zeros at the end belong to the next start code.
            let n = unit.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
            if n >= 2 {
                return Some(&unit[..n]);
            }
        }
        None
    })
}

fn kind(unit: &[u8]) -> u8 {
    unit[0] >> 1 & 63
}

/// Describes the video. Fails for anything but 8 bit 4:4:4 of a sensible size.
fn describe(sets: &[Vec<u8>]) -> Result<(Cf, (usize, usize))> {
    ensure!((32..35).all(|k| sets.iter().any(|s| kind(s) == k)), "a picture came before the video's description");
    let (at, len): (Vec<*const u8>, Vec<usize>) = sets.iter().map(|s| (s.as_ptr(), s.len())).unzip();
    let mut f = null();
    // SAFETY: as many lengths as pointers, each valid during the call. The
    // extensions are only looked at while `f` lives, after checking their types.
    unsafe {
        ok(CMVideoFormatDescriptionCreateFromHEVCParameterSets(null(), at.len(), at.as_ptr(), len.as_ptr(), 4, null(), &mut f), "reading the video's description")?;
        let f = Cf::new(f).context("reading the video's description")?;
        // The configuration record (ISO 14496-15): byte 16 has the colour
        // resolution, 17 and 18 the bits per sample above 8.
        let atoms = CMFormatDescriptionGetExtension(f.0, kCMFormatDescriptionExtension_SampleDescriptionExtensionAtoms);
        let name = Cf::new(CFStringCreateWithBytes(null(), b"hvcC".as_ptr(), 4, 0x0800_0100, 0)).context("memory")?;
        let record = if atoms.is_null() || CFGetTypeID(atoms) != CFDictionaryGetTypeID() { null() } else { CFDictionaryGetValue(atoms, name.0) };
        ensure!(!record.is_null() && CFGetTypeID(record) == CFDataGetTypeID() && CFDataGetLength(record) > 18, "the video's description is incomplete");
        let record = std::slice::from_raw_parts(CFDataGetBytePtr(record), 19);
        let (chroma, luma_depth, chroma_depth) = (record[16] & 3, 8 + (record[17] & 7), 8 + (record[18] & 7));
        ensure!((chroma, luma_depth, chroma_depth) == (3, 8, 8), "unexpected video format (colour {chroma}, {luma_depth} bit)");
        let d = CMVideoFormatDescriptionGetDimensions(f.0);
        ensure!((1..=MAX_SIDE as i32).contains(&d.width) && (1..=MAX_SIDE as i32).contains(&d.height), "unreasonable video size {}x{}", d.width, d.height);
        Ok((f, (d.width as usize, d.height as usize)))
    }
}

// ------------------------------------------------------------ the pictures --

/// A decoded picture in the decoder's own memory, open for reading.
pub struct Pixels {
    buffer: Cf,
    planes: [(*const u8, usize); 2],
}

impl Pixels {
    /// Opens the picture and tells where its three channels are.
    fn open(buffer: Cf, (w, h): (usize, usize)) -> Result<(Self, [Channel; 3])> {
        let b = buffer.0;
        // SAFETY: a CVPixelBuffer. Its addresses are valid while it is locked,
        // which it stays until `drop`.
        unsafe {
            ensure!(CVPixelBufferGetPixelFormatType(b) == FORMAT_444F && CVPixelBufferGetPlaneCount(b) == 2, "the decoder returned an unexpected format");
            ok(CVPixelBufferLockBaseAddress(b, LOCK_READ_ONLY), "opening the picture")?;
            let mut me = Self { buffer, planes: [(null(), 0); 2] };
            let mut strides = [0; 2];
            for (i, step) in [1, 2].into_iter().enumerate() {
                let (at, rows) = (CVPixelBufferGetBaseAddressOfPlane(b, i), CVPixelBufferGetHeightOfPlane(b, i));
                strides[i] = CVPixelBufferGetBytesPerRowOfPlane(b, i);
                ensure!(!at.is_null() && rows >= h && CVPixelBufferGetWidthOfPlane(b, i) >= w && strides[i] >= w * step, "the decoder returned an unexpected size");
                me.planes[i] = (at, strides[i] * rows);
            }
            let chroma = Channel { at: 0, stride: strides[1], step: 2 };
            Ok((me, [Channel { at: 0, stride: strides[0], step: 1 }, chroma, Channel { at: 1, ..chroma }]))
        }
    }

    /// The bytes that hold channel 0, 1 or 2.
    pub fn bytes(&self, channel: usize) -> &[u8] {
        let (at, len) = self.planes[channel.min(1)];
        // SAFETY: set by `open`, from the buffer that `self` keeps locked.
        unsafe { std::slice::from_raw_parts(at, len) }
    }

    /// The CVPixelBuffer ('444f', on an IOSurface), for drawing it with Metal
    /// without a copy.
    pub fn surface(&self) -> Surface {
        // SAFETY: alive; this is a reference of its own.
        Surface(Cf(unsafe { CFRetain(self.buffer.0) }))
    }
}

/// A decoded picture (CVPixelBuffer) that is kept.
pub struct Surface(Cf);
// SAFETY: CVPixelBuffers may be passed between threads, and are only read.
unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}

impl Surface {
    /// Valid as long as `self`.
    pub fn as_ptr(&self) -> *const c_void {
        self.0 .0
    }
}

impl Clone for Surface {
    fn clone(&self) -> Self {
        // SAFETY: as in `surface`.
        Self(Cf(unsafe { CFRetain(self.0 .0) }))
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        // SAFETY: locked by `open`.
        unsafe { CVPixelBufferUnlockBaseAddress(self.buffer.0, LOCK_READ_ONLY) };
    }
}

// ------------------------------------------------------------- the decoder --

/// What the callback was given for the last picture.
#[derive(Default)]
struct Got(Option<(Status, Option<Cf>)>);
// SAFETY: CVPixelBuffers may be passed between threads.
unsafe impl Send for Got {}

struct Session {
    session: Cf,
    /// The callback writes here. Freed after the session is invalidated.
    got: Box<Mutex<Got>>,
}

/// SAFETY: VideoToolbox passes the `user` pointer of the session.
unsafe extern "C" fn on_picture(user: *mut c_void, _: *mut c_void, status: Status, _: u32, image: Ref, _: Time, _: Time) {
    let got = &*(user as *const Mutex<Got>);
    let image = if image.is_null() { None } else { Cf::new(CFRetain(image)) };
    if let Ok(mut g) = got.lock() {
        g.0 = Some((status, image));
    }
}

impl Session {
    fn new(format: &Cf) -> Result<Self> {
        let got: Box<Mutex<Got>> = Box::default();
        // SAFETY: the dictionaries hold what the documentation asks for. `got`
        // is boxed, so its address outlives the session.
        unsafe {
            let pixels = Cf::new(CFNumberCreate(null(), CF_NUMBER_SINT32, (&raw const FORMAT_444F_NUMBER).cast())).context("memory")?;
            let surface = Cf::dictionary(&[]).context("memory")?;
            let output = Cf::dictionary(&[(kCVPixelBufferPixelFormatTypeKey, pixels.0), (kCVPixelBufferIOSurfacePropertiesKey, surface.0)]).context("memory")?;
            // Only the one in the chip. The simulator doesn't offer the Mac's.
            #[cfg(not(target_abi = "sim"))]
            let decoder = Cf::dictionary(&[(kVTVideoDecoderSpecification_RequireHardwareAcceleratedVideoDecoder, kCFBooleanTrue)]);
            #[cfg(target_abi = "sim")]
            let decoder: Option<Cf> = None;
            let record = OutputRecord { callback: on_picture, user: (&raw const *got).cast_mut().cast() };
            let mut s = null();
            ok(VTDecompressionSessionCreate(null(), format.0, decoder.as_ref().map_or(null(), |d| d.0), output.0, &record, &mut s), "creating the video decoder")?;
            Ok(Self { session: Cf::new(s).context("creating the video decoder")?, got })
        }
    }

    fn accepts(&self, format: &Cf) -> bool {
        // SAFETY: both are alive.
        unsafe { VTDecompressionSessionCanAcceptFormatDescription(self.session.0, format.0) != 0 }
    }

    /// `sample`: units with their lengths in front.
    fn decode(&self, sample: &[u8], format: &Cf) -> Result<Cf> {
        // SAFETY: the block has its own memory, filled in completely before
        // use. Without flags, the callback runs before the decoder returns.
        unsafe {
            let (mut block, mut buffer) = (null(), null());
            ok(CMBlockBufferCreateWithMemoryBlock(null(), null_mut(), sample.len(), null(), null(), 0, sample.len(), ASSURE_MEMORY_NOW, &mut block), "reserving memory")?;
            let block = Cf::new(block).context("reserving memory")?;
            ok(CMBlockBufferReplaceDataBytes(sample.as_ptr().cast(), block.0, 0, sample.len()), "reserving memory")?;
            ok(CMSampleBufferCreateReady(null(), block.0, format.0, 1, 0, null(), 1, &sample.len(), &mut buffer), "reserving memory")?;
            let buffer = Cf::new(buffer).context("reserving memory")?;
            let lock = || self.got.lock().unwrap_or_else(|e| e.into_inner());
            lock().0 = None;
            let r = VTDecompressionSessionDecodeFrame(self.session.0, buffer.0, 0, null_mut(), null_mut());
            let got = lock().0.take();
            ok(r, "decoding")?;
            let (status, image) = got.context("the decoder returned nothing")?;
            ok(status, "decoding")?;
            image.context("a damaged picture")
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: ends the callbacks, before `got` is freed.
        unsafe { VTDecompressionSessionInvalidate(self.session.0) }
    }
}

static FORMAT_444F_NUMBER: i32 = FORMAT_444F as i32;

/// Parameter sets as a Mac sends them, to find out if this computer can decode
/// such video.
const TYPICAL: [&[u8]; 3] = [
    &[0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x04, 0x08, 0, 0, 0x03, 0, 0xbe, 0x08, 0, 0, 0x03, 0, 0, 0x99, 0x17, 0x02, 0x40],
    &[
        0x42, 0x01, 0x01, 0x04, 0x08, 0, 0, 0x03, 0, 0xbe, 0x08, 0, 0, 0x03, 0, 0, 0x99, 0x90, 0, 0x78, 0x10, 0x08, 0x8b, 0x10, 0x2f, 0x24, 0x8b, 0x22, 0xae, 0x5c, 0xb9, 0x75, 0x37, 0x01,
        0x01, 0x01, 0, 0x80,
    ],
    &[0x44, 0x01, 0xc0, 0x72, 0x4c, 0x14, 0xc9],
];

pub struct VideoToolbox {
    /// The parameter sets in use, and what they describe.
    sets: Vec<Vec<u8>>,
    format: Option<(Cf, (usize, usize))>,
    session: Option<Session>,
    /// Nothing to build on yet: only a picture that stands on its own will do.
    fresh: bool,
    sample: Vec<u8>,
}

impl VideoToolbox {
    pub fn new() -> Result<Self> {
        let (format, _) = describe(&TYPICAL.map(<[u8]>::to_vec))?;
        let session = Session::new(&format).with_context(|| format!("this {} can't decode this kind of video", if cfg!(target_os = "macos") { "Mac" } else { "iPad" }))?;
        Ok(Self { sets: Vec::new(), format: None, session: Some(session), fresh: true, sample: Vec::new() })
    }

    /// Takes over the parameter sets that came with a picture.
    fn configure(&mut self, new: Vec<&[u8]>) -> Result<()> {
        ensure!(new.len() <= MAX_SETS && new.iter().all(|s| s.len() <= MAX_SET), "an unreasonable description of the video");
        if new.is_empty() || (self.format.is_some() && new == self.sets) {
            return Ok(());
        }
        // Kinds that didn't come stay as they were.
        let old = std::mem::take(&mut self.sets);
        self.sets = new.iter().map(|s| s.to_vec()).chain(old.into_iter().filter(|o| new.iter().all(|n| kind(n) != kind(o)))).collect();
        self.format = None;
        let (format, size) = describe(&self.sets)?;
        if !self.session.as_ref().is_some_and(|s| s.accepts(&format)) {
            self.session = None; // first, so that there are never two
            self.session = Some(Session::new(&format)?);
        }
        self.format = Some((format, size));
        Ok(())
    }
}

impl Decoder for VideoToolbox {
    fn name(&self) -> String {
        "Apple VideoToolbox".into()
    }

    fn decode(&mut self, data: &[u8], out: &mut Picture) -> Result<()> {
        let (sets, rest): (Vec<&[u8]>, Vec<&[u8]>) = units(data).partition(|u| (32..35).contains(&kind(u)));
        self.configure(sets)?;
        ensure!(rest.iter().any(|u| kind(u) < 32), "the video data had no picture");
        if self.fresh && !rest.iter().any(|u| (16..=21).contains(&kind(u))) {
            bail!("the video has to begin with a picture that stands on its own");
        }
        self.sample.clear();
        for u in rest {
            self.sample.extend(u32::try_from(u.len())?.to_be_bytes());
            self.sample.extend(u);
        }
        let (format, size) = self.format.as_ref().context("a picture came before the video's description")?;
        if self.session.is_none() {
            self.session = Some(Session::new(format)?);
        }
        let image = self.session.as_ref().context("no decoder")?.decode(&self.sample, format)?;
        self.fresh = false;
        let (pixels, channels) = Pixels::open(image, *size)?;
        out.set_pixels(size.0, size.1, channels, pixels);
        Ok(())
    }

    /// Also replaces the decoder itself: after an error, or on an iPad after
    /// the app was in the background, the old one may no longer work.
    fn reset(&mut self) -> Result<()> {
        (self.session, self.fresh) = (None, true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_split_into_their_units() {
        let split = |d: &[u8]| units(d).map(<[u8]>::to_vec).collect::<Vec<_>>();
        assert_eq!(split(&[0, 0, 0, 1, 64, 1, 5, 0, 0, 0, 1, 66, 1, 0, 0, 1, 2, 1, 7, 0, 0]), [vec![64, 1, 5], vec![66, 1], vec![2, 1, 7]]);
        assert_eq!(split(&[9, 9, 0, 0, 1, 40, 1, 0, 0, 2, 0, 1]), [vec![40, 1, 0, 0, 2, 0, 1]]);
        for d in [&[][..], &[0], &[0, 0, 1], &[0, 0, 0, 1, 0, 0, 1, 5], &[1, 2, 3, 4]] {
            assert!(split(d).is_empty(), "{d:?}");
        }
        for w in units(super::super::decoder_tests::strips()[0]).collect::<Vec<_>>().iter().zip(TYPICAL) {
            assert_eq!(*w.0, w.1);
        }
    }
}
