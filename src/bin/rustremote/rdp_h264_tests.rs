//! Pictures made by Apple's own encoder, read back by our decoder.

use super::*;
use ironrdp_egfx::avc444::{Avc444Layout, Yuv444Frame};

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    static kVTCompressionPropertyKey_AllowFrameReordering: Ref;
    static kVTCompressionPropertyKey_RealTime: Ref;
    static kVTCompressionPropertyKey_Quality: Ref;
    static kVTCompressionPropertyKey_MaxKeyFrameInterval: Ref;
    fn VTCompressionSessionCreate(
        alloc: Ref, w: i32, h: i32, codec: u32, spec: Ref, source: Ref, data_alloc: Ref,
        call: extern "C" fn(*mut c_void, *mut c_void, Status, u32, Ref), context: *mut c_void, out: *mut Ref,
    ) -> Status;
    fn VTCompressionSessionEncodeFrame(
        session: Ref, picture: Ref, at: Time, duration: Time, properties: Ref, frame: *mut c_void, info: *mut u32,
    ) -> Status;
    fn VTCompressionSessionCompleteFrames(session: Ref, until: Time) -> Status;
    fn VTCompressionSessionInvalidate(session: Ref);
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanFalse: Ref;
}
#[link(name = "CoreVideo", kind = "framework")]
extern "C" {
    fn CVPixelBufferCreate(alloc: Ref, w: usize, h: usize, kind: u32, attributes: Ref, out: *mut Ref) -> i32;
}
#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetFormatDescription(s: Ref) -> Ref;
    fn CMSampleBufferGetDataBuffer(s: Ref) -> Ref;
    fn CMBlockBufferGetDataLength(b: Ref) -> usize;
    fn CMBlockBufferCopyDataBytes(b: Ref, offset: usize, len: usize, to: *mut c_void) -> Status;
    fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        format: Ref, i: usize, set: *mut *const u8, size: *mut usize, count: *mut usize, length_size: *mut i32,
    ) -> Status;
}

/// Makes the H.264 a PC would send, for tests.
pub struct Encoder {
    session: Owned,
    kind: u32,
    /// The parameter sets sent last.
    sets: Vec<u8>,
    n: i64,
}
// SAFETY: as for the decoder.
unsafe impl Send for Encoder {}
impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: a valid session with nothing in progress.
        unsafe { VTCompressionSessionInvalidate(self.session.0) }
    }
}

extern "C" fn encoded(_: *mut c_void, frame: *mut c_void, status: Status, _: u32, sample: Ref) {
    assert!(status == 0 && !sample.is_null(), "encoder: {status}");
    // SAFETY: `frame` is the slot in `encode`, which waits for this call.
    unsafe { *frame.cast::<Option<Owned>>() = Some(Owned(CFRetain(sample))) }
}

impl Encoder {
    pub fn new(w: usize, h: usize, full_range: bool) -> Self {
        let mut session = null();
        // SAFETY: plain values, valid keys and values.
        unsafe {
            let r = VTCompressionSessionCreate(null(), w as i32, h as i32, u32::from_be_bytes(*b"avc1"), null(), null(), null(), encoded, null_mut(), &mut session);
            assert_eq!(r, 0, "no encoder");
            let set = |k, v| assert_eq!(VTSessionSetProperty(session, k, v), 0);
            set(kVTCompressionPropertyKey_AllowFrameReordering, kCFBooleanFalse);
            set(kVTCompressionPropertyKey_RealTime, kCFBooleanTrue);
            const FLOAT32: isize = 12;
            const SINT32: isize = 3;
            let quality = Owned(CFNumberCreate(null(), FLOAT32, (&0.9f32 as *const f32).cast()));
            set(kVTCompressionPropertyKey_Quality, quality.0);
            let every = Owned(CFNumberCreate(null(), SINT32, (&100_000i32 as *const i32).cast()));
            set(kVTCompressionPropertyKey_MaxKeyFrameInterval, every.0);
        }
        Self { session: Owned(session), kind: if full_range { FULL_RANGE } else { VIDEO_RANGE }, sets: Vec::new(), n: 0 }
    }

    /// One picture, with start codes as a PC sends it.
    pub fn encode(&mut self, p: &Yuv420Frame) -> Vec<u8> {
        const START: [u8; 4] = [0, 0, 0, 1];
        let (w, h) = (p.width() as usize, p.height() as usize);
        let mut out = Vec::new();
        // SAFETY: the planes are written within the sizes Core Video reports;
        // the call back runs before CompleteFrames returns.
        unsafe {
            let mut b = null();
            assert_eq!(CVPixelBufferCreate(null(), w, h, self.kind, null(), &mut b), 0);
            let b = Owned(b);
            CVPixelBufferLockBaseAddress(b.0, 0);
            for plane in 0..2 {
                let (start, row) = (CVPixelBufferGetBaseAddressOfPlane(b.0, plane).cast_mut(), CVPixelBufferGetBytesPerRowOfPlane(b.0, plane));
                for y in 0..CVPixelBufferGetHeightOfPlane(b.0, plane) {
                    let to = std::slice::from_raw_parts_mut(start.add(y * row), row);
                    if plane == 0 {
                        to[..w].copy_from_slice(p.luma_row(y).unwrap());
                    } else {
                        for ((to, u), v) in to.chunks_exact_mut(2).zip(p.u_row(y).unwrap()).zip(p.v_row(y).unwrap()) {
                            to.copy_from_slice(&[*u, *v]);
                        }
                    }
                }
            }
            CVPixelBufferUnlockBaseAddress(b.0, 0);
            let mut sample: Option<Owned> = None;
            let at = Time { value: self.n, scale: 60, flags: 1, epoch: 0 };
            let never = Time { value: 0, scale: 0, flags: 0, epoch: 0 };
            self.n += 1;
            let r = VTCompressionSessionEncodeFrame(self.session.0, b.0, at, never, null(), (&mut sample as *mut Option<Owned>).cast(), null_mut());
            assert_eq!(r, 0);
            assert_eq!(VTCompressionSessionCompleteFrames(self.session.0, never), 0);
            let sample = sample.expect("a picture");
            let format = CMSampleBufferGetFormatDescription(sample.0);
            let (mut i, mut count) = (0, 1);
            while i < count {
                let (mut set, mut size) = (null(), 0);
                assert_eq!(CMVideoFormatDescriptionGetH264ParameterSetAtIndex(format, i, &mut set, &mut size, &mut count, null_mut()), 0);
                out.extend(START);
                out.extend(std::slice::from_raw_parts(set, size));
                i += 1;
            }
            // Again only when the encoder changed them.
            if out == self.sets {
                out.clear();
            } else {
                self.sets = out.clone();
            }
            let data = CMSampleBufferGetDataBuffer(sample.0);
            let mut bytes = vec![0u8; CMBlockBufferGetDataLength(data)];
            assert_eq!(CMBlockBufferCopyDataBytes(data, 0, bytes.len(), bytes.as_mut_ptr().cast()), 0);
            for u in units(&bytes) {
                out.extend(START);
                out.extend(u);
            }
        }
        out
    }
}

fn flat(w: u16, h: u16, y: impl Fn(usize) -> u8) -> Yuv420Frame {
    let (wide, half) = (w as usize, w as usize / 2);
    let luma = (0..wide * h as usize).map(|i| y(i % wide)).collect();
    let chroma = half * h as usize / 2;
    Yuv420Frame::new(w, h, luma, wide, vec![90; chroma], vec![200; chroma], half).unwrap()
}

#[test]
fn values_arrive_as_they_were_sent() {
    let steps = [0u8, 16, 60, 128, 200, 235, 255, 30];
    for full_range in [false, true] {
        let mut enc = Encoder::new(640, 368, full_range);
        let mut dec = AppleH264::new(Failures::default());
        for shift in 0..3 {
            let p = flat(640, 368, |x| steps[(x / 80 + shift) % 8]);
            let got = dec.decode_yuv420(&enc.encode(&p)).unwrap();
            assert_eq!((got.width(), got.height()), (640, 368));
            for (i, _) in steps.iter().enumerate() {
                let (want, y) = (steps[(i + shift) % 8], got.luma_row(100).unwrap()[i * 80 + 40]);
                assert!(want.abs_diff(y) <= 3, "full range {full_range}: {want} became {y}");
            }
            let (u, v) = (got.u_row(50).unwrap()[100], got.v_row(50).unwrap()[100]);
            assert!(u.abs_diff(90) <= 3 && v.abs_diff(200) <= 3, "colour became {u} {v}");
        }
    }
}

#[test]
fn units_are_found() {
    assert_eq!(units(&[0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 0, 0, 3, 9]), [&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 0, 0, 3, 9]]);
    assert_eq!(units(&[0, 0, 0, 2, 0x67, 1, 0, 0, 0, 1, 0x68]), [&[0x67, 1][..], &[0x68]]);
    // A length that looks like a start code.
    let long = [&[0, 0, 1, 4][..], &[0x65; 0x104], &[0, 0, 0, 1, 0x68]].concat();
    assert_eq!(units(&long), [&[0x65; 0x104][..], &[0x68]]);
    for junk in [&[][..], &[0], &[0, 0, 1], &[0, 0, 0, 1], &[0, 0, 1, 0, 0, 1], &[255; 7], &[0, 0, 0, 0]] {
        assert!(units(junk).is_empty(), "{junk:?}");
    }
    assert_eq!([set_id(&[0x80]), set_id(&[0x40]), set_id(&[0x60]), set_id(&[0]), set_id(&[])], [Some(0), Some(1), Some(2), None, None]);
}

#[test]
fn survives_damaged_and_changing_streams() {
    let failures = Failures::default();
    let mut dec = AppleH264::new(failures.clone());
    let p = |w, h| flat(w, h, |x| (x * 7) as u8);
    assert!(dec.decode_yuv420(&[0, 0, 0, 1, 0x65, 1, 2, 3]).is_err(), "no parameter sets yet");
    let mut enc = Encoder::new(320, 240, false);
    let first = enc.encode(&p(320, 240));
    let mut seed = 1u32;
    let mut random = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 16) as usize
    };
    for round in 0..300 {
        let mut bad = first.clone();
        for _ in 0..1 + random() % 20 {
            let at = random() % bad.len();
            bad[at] = random() as u8;
        }
        bad.truncate(1 + random() % bad.len());
        let _ = dec.decode_yuv420(&bad);
        if round % 50 == 0 {
            dec.reset();
        }
    }
    let _ = dec.decode_yuv420(&[]);
    assert!(failures.load(Ordering::Relaxed) > 0);
    // A new stream works again, also with another size, and lengths instead of start codes.
    dec.reset();
    assert_eq!(dec.decode_yuv420(&first).unwrap().width(), 320);
    assert_eq!(failures.load(Ordering::Relaxed), 0);
    let other = Encoder::new(480, 272, true).encode(&p(480, 272));
    let lengths: Vec<u8> = units(&other).iter().flat_map(|u| [&(u.len() as u32).to_be_bytes()[..], u].concat()).collect();
    assert_eq!(dec.decode_yuv420(&lengths).unwrap().width(), 480);
}

/// Text-like picture: thin coloured lines, dark specks that scroll by, and a block that moves.
pub fn busy_picture(w: usize, h: usize, n: usize) -> Vec<u8> {
    let mut px = Vec::with_capacity(w * h * 4);
    let (bx, by) = (n * 24 % (w - 200), n * 10 % (h - 200));
    for y in 0..h {
        for x in 0..w {
            let block = (bx..bx + 200).contains(&x) && (by..by + 200).contains(&y);
            let speck = ((x / 2) as u32 ^ (((y + n * 7) / 3) as u32) << 12).wrapping_mul(0x9E37_79B1) >> 30 == 0;
            px.extend(match y / 40 % 4 {
                _ if block => [240, (n * 20) as u8, 40, 255],
                0 if x % 6 == 0 => [200, 20, 20, 255],
                0 if x % 6 == 3 => [20, 20, 200, 255],
                2 if speck => [30, 30, 35, 255],
                _ => [230, 230, 235, 255],
            });
        }
    }
    px
}

/// A picture as Remote Desktop splits it: the main one, and the one with the rest of the colours.
pub fn views(rgba: &[u8], w: usize, h: usize) -> (Yuv420Frame, Yuv420Frame) {
    Yuv444Frame::from_rgba(rgba, w as u16, h as u16).unwrap().split(Avc444Layout::V2).unwrap()
}

/// cargo test --release -- --ignored --nocapture decoder_speed
#[test]
#[ignore = "measures"]
fn decoder_speed() {
    for (w, h) in [(1920, 1088), (2560, 1440), (3840, 2160), (5120, 2880)] {
        let mut enc = Encoder::new(w, h, true);
        let pictures: Vec<_> = (0..20).map(|n| enc.encode(&views(&busy_picture(w, h, n), w, h).0)).collect();
        let mut dec = AppleH264::new(Failures::default());
        let mut out = Yuv420Frame::default();
        dec.decode_yuv420_into(&pictures[0], &mut out).unwrap();
        let t = std::time::Instant::now();
        for p in &pictures[1..] {
            if let Err(e) = dec.decode_yuv420_into(p, &mut out) {
                panic!("{w}x{h}: {e} {:x?} {:?}", &p[..40], units(p).iter().map(|u| (u[0], u.len())).collect::<Vec<_>>());
            }
        }
        let ms = |t: std::time::Instant, n: f64| t.elapsed().as_secs_f64() * 1000.0 / n;
        let decode = ms(t, 19.0);
        let t = std::time::Instant::now();
        std::hint::black_box(out.to_rgba());
        println!("{w}x{h}: {decode:.1} ms to decode, {:.1} ms for IronRDP to turn it into colours, {} KB", ms(t, 1.0), pictures[10].len() / 1024);
    }
}
