//! H.264 pictures from a Remote Desktop PC, decoded by Apple's VideoToolbox
//! (in hardware where there is any). Works the same on macOS and iPadOS, and
//! knows nothing about windows or drawing.
//!
//! The decoded planes are handed on untouched: Remote Desktop has its own
//! colour rules, which IronRDP applies.

use ironrdp_egfx::decode::{DecodedFrame, DecoderError, DecoderResult, H264Decoder, Yuv420Frame};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use super::Failures;
use std::sync::atomic::Ordering;

/// Largest compressed picture taken from the PC.
const MAX_INPUT: usize = 64 << 20;
/// Parameter sets kept per stream; real ones have one or two.
const MAX_SETS: usize = 32;

// --------------------------------------------------- Apple's C functions --

type Ref = *const c_void;
type Status = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    scale: i32,
    flags: u32,
    epoch: i64,
}

#[repr(C)]
struct Size {
    w: i32,
    h: i32,
}

#[repr(C)]
struct Callback {
    call: extern "C" fn(*mut c_void, *mut c_void, Status, u32, Ref, Time, Time),
    context: *mut c_void,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
    fn CFRetain(o: Ref) -> Ref;
    fn CFRelease(o: Ref);
    fn CFEqual(a: Ref, b: Ref) -> u8;
    fn CFNumberCreate(alloc: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFDictionaryCreate(alloc: Ref, keys: *const Ref, values: *const Ref, n: isize, kc: *const c_void, vc: *const c_void) -> Ref;
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    static kCMFormatDescriptionExtension_FullRangeVideo: Ref;
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        alloc: Ref, n: usize, sets: *const *const u8, sizes: *const usize, length_size: i32, out: *mut Ref,
    ) -> Status;
    fn CMVideoFormatDescriptionGetDimensions(format: Ref) -> Size;
    fn CMFormatDescriptionGetExtension(format: Ref, key: Ref) -> Ref;
    fn CMBlockBufferCreateWithMemoryBlock(
        alloc: Ref, block: *mut c_void, len: usize, block_alloc: Ref, source: *const c_void, offset: usize, data_len: usize, flags: u32,
        out: *mut Ref,
    ) -> Status;
    fn CMBlockBufferReplaceDataBytes(from: *const c_void, to: Ref, offset: usize, len: usize) -> Status;
    fn CMSampleBufferCreateReady(
        alloc: Ref, data: Ref, format: Ref, samples: isize, timings: isize, timing: *const c_void, sizes: isize, size: *const usize,
        out: *mut Ref,
    ) -> Status;
}

#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: Ref;
    fn CVPixelBufferLockBaseAddress(b: Ref, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(b: Ref, flags: u64) -> i32;
    fn CVPixelBufferGetPixelFormatType(b: Ref) -> u32;
    fn CVPixelBufferGetPlaneCount(b: Ref) -> usize;
    fn CVPixelBufferGetBaseAddressOfPlane(b: Ref, plane: usize) -> *const u8;
    fn CVPixelBufferGetBytesPerRowOfPlane(b: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetWidthOfPlane(b: Ref, plane: usize) -> usize;
    fn CVPixelBufferGetHeightOfPlane(b: Ref, plane: usize) -> usize;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTDecompressionPropertyKey_RealTime: Ref;
    fn VTDecompressionSessionCreate(alloc: Ref, format: Ref, spec: Ref, attributes: Ref, callback: *const Callback, out: *mut Ref) -> Status;
    fn VTDecompressionSessionCanAcceptFormatDescription(session: Ref, format: Ref) -> u8;
    fn VTDecompressionSessionDecodeFrame(session: Ref, sample: Ref, flags: u32, frame: *mut c_void, info: *mut u32) -> Status;
    fn VTDecompressionSessionWaitForAsynchronousFrames(session: Ref) -> Status;
    fn VTDecompressionSessionInvalidate(session: Ref);
    fn VTSessionSetProperty(session: Ref, key: Ref, value: Ref) -> Status;
}

/// "420v" and "420f": a brightness plane and a colour plane, as coded.
const VIDEO_RANGE: u32 = 0x3432_3076;
const FULL_RANGE: u32 = 0x3432_3066;
const READ_ONLY: u64 = 1;
const ALLOCATE_NOW: u32 = 1;
/// Errors after which a decoder is of no more use.
const INVALID_SESSION: Status = -12903;
const MALFUNCTION: Status = -12911;
const NOT_AVAILABLE: Status = -12913;

/// An object of Apple's that is released when dropped.
struct Owned(Ref);
impl Owned {
    fn new(r: Ref, what: &str) -> DecoderResult<Self> {
        if r.is_null() {
            return Err(DecoderError::msg(format!("{what}: nothing returned")));
        }
        Ok(Self(r))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: a valid object that this value owns one reference to.
        unsafe { CFRelease(self.0) }
    }
}

fn check(status: Status, what: &str) -> DecoderResult<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(DecoderError::msg(format!("{what}: error {status}")))
    }
}

// ------------------------------------------------------------- the stream --

/// Units with their length before each, if `data` is exactly that.
fn with_lengths(data: &[u8]) -> Option<Vec<&[u8]>> {
    let mut out = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let (len, tail) = rest.split_first_chunk::<4>()?;
        let len = u32::from_be_bytes(*len) as usize;
        out.push(tail.get(..len)?);
        rest = &tail[len..];
    }
    Some(out)
}

/// The units of one picture. PCs send them with start codes; some other
/// servers put a length before each instead. A length can look like a start
/// code, but start codes don't happen to be lengths that add up.
fn units(data: &[u8]) -> Vec<&[u8]> {
    let mut out = with_lengths(data).unwrap_or_else(|| with_start_codes(data));
    out.retain(|u| !u.is_empty());
    out
}

fn with_start_codes(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = None;
    let mut i = 0;
    while i + 2 < data.len() {
        if data[i + 2] > 1 {
            i += 3; // no start code can begin at any of these three
        } else if data[i..i + 3] == [0, 0, 1] {
            if let Some(s) = start {
                out.push(&data[s..i]);
            }
            i += 3;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        out.push(&data[s..]);
    }
    // Zeros before the next start code don't belong to the unit.
    for u in &mut out {
        while let [rest @ .., 0] = *u {
            *u = rest;
        }
    }
    out
}

/// The number a parameter set goes by: the first "ue(v)" value in `bits`.
fn set_id(bits: &[u8]) -> Option<u32> {
    let bit = |i: usize| bits.get(i / 8).map(|b| b >> (7 - i % 8) & 1);
    let zeros = (0..9).find(|i| bit(*i) == Some(1))?;
    let mut v = 0;
    for i in zeros..=2 * zeros {
        v = v << 1 | u32::from(bit(i)?);
    }
    Some(v - 1)
}

/// Keeps `set`, in place of an older one with the same number. True if that changed anything.
fn keep(sets: &mut Vec<(u32, Vec<u8>)>, id: Option<u32>, set: &[u8]) -> bool {
    let Some(id) = id else { return false };
    if let Some((_, old)) = sets.iter_mut().find(|(i, _)| *i == id) {
        let new = old != set;
        if new {
            *old = set.to_vec();
        }
        return new;
    }
    let room = sets.len() < MAX_SETS;
    if room {
        sets.push((id, set.to_vec()));
    }
    room
}

// ------------------------------------------------------------ the decoder --

struct Session {
    session: Owned,
    format: Owned,
    full_range: bool,
}
impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: a valid session; nothing is being decoded, as every call waits for its picture.
        unsafe { VTDecompressionSessionInvalidate(self.session.0) }
    }
}


pub struct AppleH264 {
    sps: Vec<(u32, Vec<u8>)>,
    pps: Vec<(u32, Vec<u8>)>,
    /// Parameter sets changed since `session` was made.
    changed: bool,
    session: Option<Session>,
    failures: Failures,
    /// Reused between pictures.
    packed: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

// SAFETY: VideoToolbox sessions and Core Foundation objects may be used from
// any thread, one at a time, which `&mut self` ensures.
unsafe impl Send for AppleH264 {}

/// Where the callback leaves a picture.
struct Slot {
    status: Status,
    picture: Option<Owned>,
}

extern "C" fn decoded(_: *mut c_void, frame: *mut c_void, status: Status, _info: u32, picture: Ref, _: Time, _: Time) {
    // SAFETY: `frame` is the slot passed to DecodeFrame below. It outlives the
    // call, because `decode_into` waits until VideoToolbox is done with it.
    let slot = unsafe { &mut *frame.cast::<Slot>() };
    slot.status = status;
    if !picture.is_null() {
        // SAFETY: a valid picture; the reference is given back when the slot is dropped.
        slot.picture = Some(Owned(unsafe { CFRetain(picture) }));
    }
}

impl AppleH264 {
    pub fn new(failures: Failures) -> Self {
        Self { sps: Vec::new(), pps: Vec::new(), changed: false, session: None, failures, packed: Vec::new(), u: Vec::new(), v: Vec::new() }
    }

    /// Makes `session` fit the newest parameter sets.
    fn prepare(&mut self) -> DecoderResult<()> {
        if self.session.is_some() && !self.changed {
            return Ok(());
        }
        if self.sps.is_empty() || self.pps.is_empty() {
            return Err(DecoderError::msg("no key picture yet"));
        }
        let sets: Vec<&[u8]> = self.sps.iter().chain(&self.pps).map(|(_, s)| s.as_slice()).collect();
        let (starts, sizes): (Vec<_>, Vec<_>) = sets.iter().map(|s| (s.as_ptr(), s.len())).unzip();
        let mut format = null();
        // SAFETY: `starts` and `sizes` describe `sets.len()` live buffers.
        let r = unsafe { CMVideoFormatDescriptionCreateFromH264ParameterSets(null(), sets.len(), starts.as_ptr(), sizes.as_ptr(), 4, &mut format) };
        check(r, "H.264 format")?;
        let format = Owned::new(format, "H.264 format")?;
        // SAFETY: a valid format description.
        let Size { w, h } = unsafe { CMVideoFormatDescriptionGetDimensions(format.0) };
        // The size is the server's: don't let it use up the memory.
        rustremote::decode::check_screen(w.max(0) as usize, h.max(0) as usize).map_err(|e| DecoderError::msg(e.to_string()))?;
        // SAFETY: valid objects; the extension is borrowed from `format`.
        let full_range = unsafe {
            let e = CMFormatDescriptionGetExtension(format.0, kCMFormatDescriptionExtension_FullRangeVideo);
            !e.is_null() && CFEqual(e, kCFBooleanTrue) != 0
        };
        if let Some(s) = &mut self.session {
            // SAFETY: valid objects.
            if s.full_range == full_range && unsafe { VTDecompressionSessionCanAcceptFormatDescription(s.session.0, format.0) } != 0 {
                s.format = format;
                self.changed = false;
                return Ok(());
            }
        }
        self.session = None;
        // Asking for the range the stream has keeps the values as they were sent.
        let kind = if full_range { FULL_RANGE } else { VIDEO_RANGE } as i32;
        const SINT32: isize = 3;
        let mut session = null();
        // SAFETY: keys and values are valid objects, which the dictionary
        // retains; the callback record is copied by the call.
        let r = unsafe {
            let kind = Owned::new(CFNumberCreate(null(), SINT32, (&kind as *const i32).cast()), "number")?;
            let attributes = Owned::new(
                CFDictionaryCreate(null(), &kCVPixelBufferPixelFormatTypeKey, &kind.0, 1, &kCFTypeDictionaryKeyCallBacks, &kCFTypeDictionaryValueCallBacks),
                "dictionary",
            )?;
            VTDecompressionSessionCreate(null(), format.0, null(), attributes.0, &Callback { call: decoded, context: null_mut() }, &mut session)
        };
        check(r, "video decoder")?;
        let session = Owned::new(session, "video decoder")?;
        // SAFETY: a valid session, key and value. Only a hint, so errors don't matter.
        unsafe { VTSessionSetProperty(session.0, kVTDecompressionPropertyKey_RealTime, kCFBooleanTrue) };
        self.session = Some(Session { session, format, full_range });
        self.changed = false;
        Ok(())
    }

    /// Decodes one picture and passes it, locked for reading, to `use_it`.
    fn picture<T>(&mut self, data: &[u8], use_it: impl FnOnce(&mut Self, &Planes) -> DecoderResult<T>) -> DecoderResult<T> {
        if data.len() > MAX_INPUT {
            return Err(DecoderError::msg("picture too large"));
        }
        self.packed.clear();
        for u in units(data) {
            match u[0] & 0x1f {
                7 => self.changed |= keep(&mut self.sps, u.get(4..).and_then(set_id), u),
                8 => self.changed |= keep(&mut self.pps, set_id(&u[1..]), u),
                9..=12 => {} // separators and padding
                _ => {
                    self.packed.extend_from_slice(&(u.len() as u32).to_be_bytes());
                    self.packed.extend_from_slice(u);
                }
            }
        }
        if self.packed.is_empty() {
            return Err(DecoderError::msg("no picture in the data"));
        }
        self.prepare()?;
        let s = self.session.as_ref().ok_or_else(|| DecoderError::msg("no decoder"))?;
        let len = self.packed.len();
        let mut slot = Slot { status: 0, picture: None };
        // SAFETY: Core Media allocates and fills its own copy of `packed`.
        // Without the "asynchronous" flag the callback runs before
        // DecodeFrame returns; the wait makes sure of it, so `slot` and the
        // sample outlive their use.
        let r = unsafe {
            let mut block = null();
            check(CMBlockBufferCreateWithMemoryBlock(null(), null_mut(), len, null(), null(), 0, len, ALLOCATE_NOW, &mut block), "buffer")?;
            let block = Owned::new(block, "buffer")?;
            check(CMBlockBufferReplaceDataBytes(self.packed.as_ptr().cast(), block.0, 0, len), "buffer")?;
            let mut sample = null();
            check(CMSampleBufferCreateReady(null(), block.0, s.format.0, 1, 0, null(), 1, &len, &mut sample), "sample")?;
            let sample = Owned::new(sample, "sample")?;
            let r = VTDecompressionSessionDecodeFrame(s.session.0, sample.0, 0, (&mut slot as *mut Slot).cast(), null_mut());
            VTDecompressionSessionWaitForAsynchronousFrames(s.session.0);
            r
        };
        let result = check(r, "decoding").and_then(|()| check(slot.status, "decoding"));
        if let Err(e) = result {
            // The system can take a decoder away (sleep, for instance): start a
            // new one. After a damaged picture the old one can go on.
            if matches!(r, INVALID_SESSION | MALFUNCTION | NOT_AVAILABLE) || matches!(slot.status, INVALID_SESSION | MALFUNCTION | NOT_AVAILABLE) {
                self.session = None;
            }
            return Err(e);
        }
        let picture = slot.picture.ok_or_else(|| DecoderError::msg("the decoder returned no picture"))?;
        let planes = Planes::lock(&picture)?;
        use_it(self, &planes)
    }

    fn counted<T>(&mut self, r: DecoderResult<T>) -> DecoderResult<T> {
        match &r {
            Ok(_) => self.failures.store(0, Ordering::Relaxed),
            Err(_) => _ = self.failures.fetch_add(1, Ordering::Relaxed),
        }
        r
    }
}

/// The two planes of a decoded picture, readable until dropped.
struct Planes<'a> {
    picture: &'a Owned,
    w: usize,
    h: usize,
    y: &'a [u8],
    y_row: usize,
    /// Two colour values, one after the other, for every 2 x 2 pixels.
    uv: &'a [u8],
    uv_row: usize,
}

impl<'a> Planes<'a> {
    fn lock(picture: &'a Owned) -> DecoderResult<Self> {
        let b = picture.0;
        // SAFETY: a valid picture, unlocked in `drop`.
        check(unsafe { CVPixelBufferLockBaseAddress(b, READ_ONLY) }, "picture")?;
        let mut planes = Self { picture, w: 0, h: 0, y: &[], y_row: 0, uv: &[], uv_row: 0 };
        // SAFETY: the picture is locked, so its planes stay readable, and in
        // place, while `planes` lives; each is `rows` rows of `row` bytes.
        unsafe {
            let kind = CVPixelBufferGetPixelFormatType(b);
            if !matches!(kind, VIDEO_RANGE | FULL_RANGE) || CVPixelBufferGetPlaneCount(b) != 2 {
                return Err(DecoderError::msg("unexpected kind of picture"));
            }
            let plane = |i| {
                let (start, row, rows) =
                    (CVPixelBufferGetBaseAddressOfPlane(b, i), CVPixelBufferGetBytesPerRowOfPlane(b, i), CVPixelBufferGetHeightOfPlane(b, i));
                (if start.is_null() { &[][..] } else { std::slice::from_raw_parts(start, row * rows) }, row)
            };
            (planes.y, planes.y_row) = plane(0);
            (planes.uv, planes.uv_row) = plane(1);
            (planes.w, planes.h) = (CVPixelBufferGetWidthOfPlane(b, 0), CVPixelBufferGetHeightOfPlane(b, 0));
        }
        let (w, h) = (planes.w, planes.h);
        let fits = w > 0
            && h > 0
            && w <= planes.y_row
            && w.div_ceil(2) * 2 <= planes.uv_row
            && planes.y.len() >= planes.y_row * h
            && planes.uv.len() >= planes.uv_row * h.div_ceil(2);
        if !fits || w > u16::MAX as usize || h > u16::MAX as usize {
            return Err(DecoderError::msg("unexpected picture layout"));
        }
        Ok(planes)
    }
}
impl Drop for Planes<'_> {
    fn drop(&mut self) {
        // SAFETY: locked in `lock`.
        unsafe { CVPixelBufferUnlockBaseAddress(self.picture.0, READ_ONLY) };
    }
}

impl H264Decoder for AppleH264 {
    fn decode(&mut self, data: &[u8]) -> DecoderResult<DecodedFrame> {
        self.decode_yuv420(data).map(|p| p.to_rgba())
    }

    fn decode_yuv420(&mut self, data: &[u8]) -> DecoderResult<Yuv420Frame> {
        let mut out = Yuv420Frame::default();
        self.decode_yuv420_into(data, &mut out)?;
        Ok(out)
    }

    fn decode_yuv420_into(&mut self, data: &[u8], out: &mut Yuv420Frame) -> DecoderResult<()> {
        let r = self.picture(data, |me, p| {
            let (cw, ch) = (p.w.div_ceil(2), p.h.div_ceil(2));
            me.u.resize(cw * ch, 0);
            me.v.resize(cw * ch, 0);
            let rows = p.uv.chunks(p.uv_row).zip(me.u.chunks_exact_mut(cw).zip(me.v.chunks_exact_mut(cw)));
            for (uv, (u, v)) in rows {
                for (uv, (u, v)) in uv.chunks_exact(2).zip(u.iter_mut().zip(v)) {
                    (*u, *v) = (uv[0], uv[1]);
                }
            }
            out.refill(p.w as u16, p.h as u16, &p.y[..p.y_row * p.h], p.y_row, &me.u, &me.v, cw)
        });
        self.counted(r)
    }

    fn supports_yuv420(&self) -> bool {
        true
    }

    fn reset(&mut self) {
        self.session = None;
        self.sps.clear();
        self.pps.clear();
    }
}

#[cfg(test)]
#[path = "rdp_h264_tests.rs"]
pub mod tests;
