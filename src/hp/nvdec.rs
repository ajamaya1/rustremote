//! HEVC 4:4:4 decoding on an NVIDIA graphics card, through the libraries that
//! come with its driver (nvcuda.dll and nvcuvid.dll, loaded from System32).
//!
//! The four strips of the Mac's screen are pictures of one video stream, so
//! one decoder handles all of them. Every picture is copied out as soon as it
//! is decoded: the stream has no reordered pictures to wait for.

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::OnceLock;

use anyhow::{anyhow, bail, Context, Result};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

use super::{Decoder, Picture};

type Handle = *mut c_void;
const HEVC: c_uint = 8;
const CHROMA_444: c_uint = 3;
const SURFACE_YUV444: c_uint = 2;
const PREFER_CUVID: c_ulong = 4;
const PKT_TIMESTAMP: c_ulong = 2;
const PKT_END_OF_PICTURE: c_ulong = 8;
const MAX_SIDE: u32 = 8192;

#[repr(C)]
struct Caps {
    codec: c_uint,
    chroma: c_uint,
    depth_minus8: c_uint,
    r1: [c_uint; 3],
    supported: u8,
    engines: u8,
    formats: u16,
    max_width: c_uint,
    max_height: c_uint,
    max_blocks: c_uint,
    min_width: u16,
    min_height: u16,
    rest: [c_uint; 24],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ShortRect {
    left: i16,
    top: i16,
    right: i16,
    bottom: i16,
}

#[repr(C)]
struct CreateInfo {
    width: c_ulong,
    height: c_ulong,
    decode_surfaces: c_ulong,
    codec: c_uint,
    chroma: c_uint,
    flags: c_ulong,
    depth_minus8: c_ulong,
    intra_only: c_ulong,
    max_width: c_ulong,
    max_height: c_ulong,
    r1: c_ulong,
    display: ShortRect,
    output: c_uint,
    deinterlace: c_uint,
    target_width: c_ulong,
    target_height: c_ulong,
    output_surfaces: c_ulong,
    lock: Handle,
    target: ShortRect,
    histogram: c_ulong,
    rest: [c_ulong; 16],
}

/// CUVIDEOFORMAT.
#[repr(C)]
struct Format {
    codec: c_uint,
    rate: [c_uint; 2],
    progressive: u8,
    luma_minus8: u8,
    chroma_minus8: u8,
    min_surfaces: u8,
    coded_width: c_uint,
    coded_height: c_uint,
    left: c_int,
    top: c_int,
    right: c_int,
    bottom: c_int,
    chroma: c_uint,
    bitrate: c_uint,
    aspect: [c_int; 2],
    signal: [u8; 4],
    header_len: c_uint,
}

type Callback = unsafe extern "system" fn(Handle, Handle) -> c_int;

#[repr(C)]
struct ParserParams {
    codec: c_uint,
    surfaces: c_uint,
    clock: c_uint,
    error_threshold: c_uint,
    display_delay: c_uint,
    bits: c_uint,
    r1: [c_uint; 4],
    user: Handle,
    sequence: Option<Callback>,
    decode: Option<Callback>,
    display: Option<Callback>,
    operating_point: Option<Callback>,
    sei: Option<Callback>,
    r2: [Handle; 5],
    ext: Handle,
}

#[repr(C)]
struct Packet {
    flags: c_ulong,
    size: c_ulong,
    data: *const u8,
    time: i64,
}

#[repr(C)]
struct Copy2d {
    src_x: usize,
    src_y: usize,
    src_type: c_uint,
    src_host: *const c_void,
    src_device: u64,
    src_array: Handle,
    src_pitch: usize,
    dst_x: usize,
    dst_y: usize,
    dst_type: c_uint,
    dst_host: *mut c_void,
    dst_device: u64,
    dst_array: Handle,
    dst_pitch: usize,
    width: usize,
    height: usize,
}
const HOST: c_uint = 1;
const DEVICE: c_uint = 2;

macro_rules! api {
    ($($field:ident: $lib:literal $name:literal fn($($a:ty),*);)*) => {
        struct Api { $($field: unsafe extern "system" fn($($a),*) -> c_int,)* }
        impl Api {
            fn load() -> Result<Self> {
                // SAFETY: the names belong to these documented signatures.
                unsafe { Ok(Self { $($field: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn($($a),*) -> c_int>(symbol(library($lib)?, concat!($name, "\0"))?),)* }) }
            }
        }
    };
}

api! {
    init: "nvcuda.dll" "cuInit" fn(c_uint);
    device_get: "nvcuda.dll" "cuDeviceGet" fn(*mut c_int, c_int);
    device_name: "nvcuda.dll" "cuDeviceGetName" fn(*mut c_char, c_int, c_int);
    ctx_create: "nvcuda.dll" "cuCtxCreate_v2" fn(*mut Handle, c_uint, c_int);
    ctx_destroy: "nvcuda.dll" "cuCtxDestroy_v2" fn(Handle);
    copy: "nvcuda.dll" "cuMemcpy2D_v2" fn(*const Copy2d);
    alloc_host: "nvcuda.dll" "cuMemAllocHost_v2" fn(*mut Handle, usize);
    free_host: "nvcuda.dll" "cuMemFreeHost" fn(Handle);
    caps: "nvcuvid.dll" "cuvidGetDecoderCaps" fn(*mut Caps);
    create_parser: "nvcuvid.dll" "cuvidCreateVideoParser" fn(*mut Handle, *mut ParserParams);
    destroy_parser: "nvcuvid.dll" "cuvidDestroyVideoParser" fn(Handle);
    parse: "nvcuvid.dll" "cuvidParseVideoData" fn(Handle, *mut Packet);
    create_decoder: "nvcuvid.dll" "cuvidCreateDecoder" fn(*mut Handle, *mut CreateInfo);
    destroy_decoder: "nvcuvid.dll" "cuvidDestroyDecoder" fn(Handle);
    decode: "nvcuvid.dll" "cuvidDecodePicture" fn(Handle, Handle);
    map: "nvcuvid.dll" "cuvidMapVideoFrame64" fn(Handle, c_int, *mut u64, *mut c_uint, *mut [u64; 40]);
    unmap: "nvcuvid.dll" "cuvidUnmapVideoFrame64" fn(Handle, u64);
    status: "nvcuvid.dll" "cuvidGetDecodeStatus" fn(Handle, c_int, *mut [u64; 32]);
}

type Library = isize;

fn library(name: &str) -> Result<Library> {
    let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a terminated name; only System32 is searched, so a planted copy is never used.
    let h = unsafe { LoadLibraryExW(wide.as_ptr(), 0, LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if h == 0 {
        bail!("this computer has no NVIDIA video decoder ({name} is missing)");
    }
    Ok(h)
}

/// # Safety
/// `name` must end in a NUL.
unsafe fn symbol(lib: Library, name: &str) -> Result<unsafe extern "system" fn() -> isize> {
    GetProcAddress(lib, name.as_ptr()).ok_or_else(|| anyhow!("the NVIDIA driver is too old ({} is missing)", name.trim_end_matches('\0')))
}

fn api() -> Result<&'static Api> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| Api::load().map_err(|e| e.to_string())).as_ref().map_err(|e| anyhow!("{e}"))
}

fn ok(code: c_int, what: &str) -> Result<()> {
    if code == 0 { Ok(()) } else { Err(anyhow!("{what} failed (NVIDIA error {code})")) }
}

/// Owned by the decoder and reached by the parser's callbacks, which only run
/// inside `parse`, on the decoder's own thread.
struct State {
    api: &'static Api,
    decoder: Handle,
    /// Coded size, visible size, surfaces: what `decoder` was made for.
    made_for: [u32; 5],
    width: u32,
    height: u32,
    /// The picture the last `parse` decoded.
    decoded: Option<c_int>,
    error: Option<String>,
}

pub struct Nvdec {
    api: &'static Api,
    ctx: Handle,
    parser: Handle,
    state: Box<State>,
    host: Handle,
    host_len: usize,
    name: String,
}

impl Nvdec {
    /// Stays on the calling thread, which the CUDA context belongs to.
    pub fn new() -> Result<Self> {
        let api = api()?;
        let (mut device, mut ctx, mut name) = (0, null_mut(), [0u8; 128]);
        // SAFETY: plain out-parameters; `caps` is larger than the driver's struct.
        unsafe {
            ok((api.init)(0), "starting CUDA")?;
            ok((api.device_get)(&mut device, 0), "finding the graphics card")?;
            let _ = (api.device_name)(name.as_mut_ptr().cast(), name.len() as c_int - 1, device);
            ok((api.ctx_create)(&mut ctx, 4, device), "opening the graphics card")?; // 4: wait without spinning
        }
        let name = String::from_utf8_lossy(&name).trim_end_matches('\0').to_string();
        let state = Box::new(State { api, decoder: null_mut(), made_for: [0; 5], width: 0, height: 0, decoded: None, error: None });
        let mut me = Self { api, ctx, parser: null_mut(), state, host: null_mut(), host_len: 0, name };
        // SAFETY: an all-zero Caps is valid.
        unsafe {
            let mut caps: Caps = std::mem::zeroed();
            (caps.codec, caps.chroma) = (HEVC, CHROMA_444);
            ok((api.caps)(&mut caps), "asking the graphics card what it can do")?;
            if caps.supported == 0 || caps.formats & (1 << SURFACE_YUV444) == 0 {
                bail!("the graphics card ({}) can't decode this kind of video", me.name);
            }
        }
        me.start_parser()?;
        Ok(me)
    }

    fn start_parser(&mut self) -> Result<()> {
        // SAFETY: the state is boxed, so its address outlives the parser,
        // which is destroyed first.
        unsafe {
            if !self.parser.is_null() {
                (self.api.destroy_parser)(self.parser);
                self.parser = null_mut();
            }
            let mut p: ParserParams = std::mem::zeroed();
            p.codec = HEVC;
            p.surfaces = 1; // the sequence callback sets the real number
            p.error_threshold = 100;
            p.user = (&mut *self.state as *mut State).cast();
            p.sequence = Some(on_sequence);
            p.decode = Some(on_decode);
            p.display = Some(on_display);
            ok((self.api.create_parser)(&mut self.parser, &mut p), "creating the video parser")
        }
    }

    fn copy_out(&mut self, index: c_int, out: &mut Picture) -> Result<()> {
        let (w, h) = (self.state.width as usize, self.state.height as usize);
        let surface_h = (h + 1) & !1;
        let pitch = (w + 63) & !63;
        let need = pitch * surface_h * 3;
        // SAFETY: the host buffer has `need` bytes, the mapped frame three
        // planes of `surface_h` rows. Unmapped again whatever happens.
        unsafe {
            if self.host_len < need {
                if !self.host.is_null() {
                    (self.api.free_host)(self.host);
                    (self.host, self.host_len) = (null_mut(), 0);
                }
                ok((self.api.alloc_host)(&mut self.host, need), "reserving memory")?;
                self.host_len = need;
            }
            // CUVIDPROCPARAMS: progressive_frame = 1, the rest zero. It holds
            // pointers, so it is 8-byte aligned (and larger than the driver's).
            let mut params = [0u64; 40];
            params[0] = 1; // little-endian: the first int
            let (mut frame, mut src_pitch) = (0u64, 0);
            ok((self.api.map)(self.state.decoder, index, &mut frame, &mut src_pitch, &mut params), "fetching the picture")?;
            let copy = Copy2d {
                src_x: 0, src_y: 0, src_type: DEVICE, src_host: std::ptr::null(), src_device: frame, src_array: null_mut(), src_pitch: src_pitch as usize,
                dst_x: 0, dst_y: 0, dst_type: HOST, dst_host: self.host, dst_device: 0, dst_array: null_mut(), dst_pitch: pitch,
                width: w, height: surface_h * 3,
            };
            let copied = (self.api.copy)(&copy);
            let mut status = [0u64; 32];
            let known = (self.api.status)(self.state.decoder, index, &mut status);
            (self.api.unmap)(self.state.decoder, frame);
            ok(copied, "copying the picture")?;
            // 8: error, 9: error, concealed.
            if known == 0 && matches!(status[0] as u32, 8 | 9) {
                bail!("a damaged picture");
            }
            let data = std::slice::from_raw_parts(self.host as *const u8, need);
            out.set(w, h, pitch, surface_h, data);
        }
        Ok(())
    }
}

/// Runs a callback body; a panic must not cross into the driver.
fn guarded(user: Handle, f: impl FnOnce(&mut State) -> Result<c_int>) -> c_int {
    // SAFETY: `user` is the boxed State of the decoder whose `parse` is running.
    let state = unsafe { &mut *(user as *mut State) };
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(state).map_err(|e| state.error = Some(format!("{e:#}"))))) {
        Ok(Ok(n)) => n,
        _ => 0,
    }
}

// SAFETY: called by the parser with the `user` pointer given to it.
unsafe extern "system" fn on_sequence(user: Handle, format: Handle) -> c_int {
    guarded(user, |s| {
        // SAFETY: the parser passes a CUVIDEOFORMAT.
        let f = unsafe { &*(format as *const Format) };
        let (w, h) = ((f.right - f.left).max(0) as u32, (f.bottom - f.top).max(0) as u32);
        if f.codec != HEVC || f.chroma != CHROMA_444 || f.luma_minus8 != 0 || f.chroma_minus8 != 0 {
            bail!("unexpected video format (colour {}, {} bit)", f.chroma, f.luma_minus8 + 8);
        }
        if w == 0 || h == 0 || f.coded_width > MAX_SIDE || f.coded_height > MAX_SIDE || w > f.coded_width || h > f.coded_height {
            bail!("unreasonable video size {w}x{h}");
        }
        let surfaces = f.min_surfaces as u32 + 3;
        let wanted = [f.coded_width, f.coded_height, w, h, surfaces];
        if s.decoder.is_null() || s.made_for != wanted {
            // SAFETY: a zeroed CreateInfo is valid, then filled in.
            unsafe {
                if !s.decoder.is_null() {
                    (s.api.destroy_decoder)(s.decoder);
                    s.decoder = null_mut();
                }
                let mut c: CreateInfo = std::mem::zeroed();
                (c.width, c.height, c.max_width, c.max_height) = (f.coded_width, f.coded_height, f.coded_width, f.coded_height);
                (c.decode_surfaces, c.output_surfaces) = (surfaces, 1);
                (c.codec, c.chroma, c.output) = (HEVC, CHROMA_444, SURFACE_YUV444);
                c.flags = PREFER_CUVID;
                c.display = ShortRect { left: f.left as i16, top: f.top as i16, right: f.right as i16, bottom: f.bottom as i16 };
                (c.target_width, c.target_height) = (w, (h + 1) & !1);
                ok((s.api.create_decoder)(&mut s.decoder, &mut c), "creating the video decoder")?;
            }
            s.made_for = wanted;
        }
        (s.width, s.height) = (w, h);
        Ok(surfaces as c_int)
    })
}

// SAFETY: called by the parser with the `user` pointer given to it.
unsafe extern "system" fn on_decode(user: Handle, picture: Handle) -> c_int {
    guarded(user, |s| {
        if s.decoder.is_null() {
            bail!("a picture came before the video's description");
        }
        // SAFETY: the parser passes a CUVIDPICPARAMS, whose third int is the index.
        unsafe {
            ok((s.api.decode)(s.decoder, picture), "decoding")?;
            s.decoded = Some(*(picture as *const c_int).add(2));
        }
        Ok(1)
    })
}

/// Pictures are taken right after decoding, not in display order.
unsafe extern "system" fn on_display(_: Handle, _: Handle) -> c_int {
    1
}

impl Decoder for Nvdec {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn decode(&mut self, data: &[u8], out: &mut Picture) -> Result<()> {
        (self.state.decoded, self.state.error) = (None, None);
        let mut p = Packet { flags: PKT_END_OF_PICTURE | PKT_TIMESTAMP, size: c_ulong::try_from(data.len())?, data: data.as_ptr(), time: 0 };
        // SAFETY: the packet and its data live until the call returns.
        let r = unsafe { (self.api.parse)(self.parser, &mut p) };
        if let Some(e) = self.state.error.take() {
            bail!(e);
        }
        ok(r, "reading the video")?;
        let index = self.state.decoded.context("the video data had no picture")?;
        self.copy_out(index, out)
    }

    fn reset(&mut self) -> Result<()> {
        self.start_parser()
    }
}

impl Drop for Nvdec {
    fn drop(&mut self) {
        // SAFETY: each is destroyed once, the context last.
        unsafe {
            if !self.parser.is_null() {
                (self.api.destroy_parser)(self.parser);
            }
            if !self.state.decoder.is_null() {
                (self.api.destroy_decoder)(self.state.decoder);
            }
            if !self.host.is_null() {
                (self.api.free_host)(self.host);
            }
            (self.api.ctx_destroy)(self.ctx);
        }
    }
}
