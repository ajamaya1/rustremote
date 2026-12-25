//! HEVC 4:4:4 decoding with the decoder that is part of Windows (Media
//! Foundation), for PCs without a suitable NVIDIA card.
//!
//! What a Mac sends is 8 bit 4:4:4. Not every graphics card decodes that:
//! Intel's do since Ice Lake, AMD's don't. So each card is asked, and where
//! none can, the same decoder works on the processor instead. Either way it
//! has to get one real picture right before it is used.
//!
//! The decoder comes with Microsoft's "HEVC Video Extensions", which not every
//! PC has. Media Foundation itself is missing from Windows N, so it is loaded
//! when needed: the app must start without it.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;

use anyhow::{anyhow, bail, ensure, Context, Result};
use windows::core::{s, w, Interface, GUID, HRESULT, PCSTR};
use windows::Win32::Foundation::{HMODULE, LUID};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D, ID3D11VideoDevice, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_AYUV;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

use super::video::{Channel, Decoder, Picture, MAX_SIDE};

/// D3D11_DECODER_PROFILE_HEVC_VLD_MAIN_444: 8 bit 4:4:4, which comes out as AYUV.
const HEVC_444: GUID = GUID::from_u128(0x4008018f_f537_4b36_98cf_61af8a2c1a33);
/// An "access unit delimiter": tells the decoder that the picture is complete.
/// Without it, it holds each picture back until the next one begins.
const END: [u8; 7] = [0, 0, 0, 1, 0x46, 1, 0x50];
/// A picture's worth of Media Foundation's clock (100 ns).
const TICK: i64 = 166_667;
/// One picture from a Mac: grey on the left, red on the right.
const FIRST: &[u8] = include_bytes!("first444.bin");

// ---------------------------------------------------------- Media Foundation --

macro_rules! api {
    ($($field:ident: $name:literal fn($($a:ty),*);)*) => {
        /// Functions of mfplat.dll.
        struct Api { $($field: unsafe extern "system" fn($($a),*) -> HRESULT,)* }
        impl Api {
            fn load() -> Result<Self> {
                // SAFETY: a system library; the names belong to these documented signatures.
                unsafe {
                    let lib = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                        .map_err(|_| anyhow!("this edition of Windows has no video decoders. Add \"Media Feature Pack\" in Windows' optional features, then restart {}", crate::NAME))?;
                    Ok(Self { $($field: std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "system" fn($($a),*) -> HRESULT>(symbol(lib, s!($name))?),)* })
                }
            }
        }
    };
}

api! {
    startup: "MFStartup" fn(u32, u32);
    shutdown: "MFShutdown" fn();
    find: "MFTEnumEx" fn(GUID, MFT_ENUM_FLAG, *const MFT_REGISTER_TYPE_INFO, *const MFT_REGISTER_TYPE_INFO, *mut *mut Option<IMFActivate>, *mut u32);
    media_type: "MFCreateMediaType" fn(*mut Option<IMFMediaType>);
    sample: "MFCreateSample" fn(*mut Option<IMFSample>);
    buffer: "MFCreateMemoryBuffer" fn(u32, *mut Option<IMFMediaBuffer>);
    device_manager: "MFCreateDXGIDeviceManager" fn(*mut u32, *mut Option<IMFDXGIDeviceManager>);
}

/// # Safety
/// `lib` must be loaded.
unsafe fn symbol(lib: HMODULE, name: PCSTR) -> Result<unsafe extern "system" fn() -> isize> {
    GetProcAddress(lib, name).context("Windows' video decoder is too old")
}

fn api() -> Result<&'static Api> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| Api::load().map_err(|e| e.to_string())).as_ref().map_err(|e| anyhow!("{e}"))
}

/// Media Foundation and COM, for as long as this thread's decoder lives.
struct Session {
    api: &'static Api,
    com: bool,
}

impl Session {
    fn start() -> Result<Self> {
        let api = api()?;
        // SAFETY: plain calls, undone in `drop`. If COM already runs here in
        // another mode, that one does as well.
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let me = (api.startup)(MF_VERSION, MFSTARTUP_LITE).ok();
            if let Err(e) = me {
                if com {
                    CoUninitialize();
                }
                return Err(e).context("starting Windows' video decoder");
            }
            Ok(Self { api, com })
        }
    }

    fn make<T>(&self, f: impl FnOnce(&Api, *mut Option<T>) -> HRESULT) -> Result<T> {
        let mut made = None;
        f(self.api, &mut made).ok()?;
        made.context("Windows' video decoder made nothing")
    }

    fn media_type(&self) -> Result<IMFMediaType> {
        // SAFETY: an out-parameter.
        self.make(|a, out| unsafe { (a.media_type)(out) })
    }

    /// A sample with one empty buffer.
    fn sample(&self, len: usize) -> Result<(IMFSample, IMFMediaBuffer)> {
        let len = u32::try_from(len)?;
        // SAFETY: out-parameters, and objects made just now.
        unsafe {
            let sample = self.make(|a, out| (a.sample)(out))?;
            let buffer = self.make(|a, out| (a.buffer)(len, out))?;
            sample.AddBuffer(&buffer)?;
            Ok((sample, buffer))
        }
    }

    /// Windows' decoder for this kind of video, which is always HEVC outside tests.
    fn decoder(&self, kind: GUID) -> Result<IMFTransform> {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: kind };
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        // SAFETY: Windows returns an array of `n` objects, which are taken out
        // of it one by one, and the array itself is given back.
        unsafe {
            (self.api.find)(MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER, &input, std::ptr::null(), &mut list, &mut n).ok()?;
            let found: Vec<_> = (0..n as usize).filter_map(|i| std::ptr::read(list.add(i))).collect();
            CoTaskMemFree(Some(list as *const c_void));
            let first = found.first().with_context(|| format!("Windows' HEVC decoder is missing. Install \"HEVC Video Extensions\" from the Microsoft Store, then restart {}", crate::NAME))?;
            first.ActivateObject().context("opening Windows' HEVC decoder")
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: undoes `start`, on the same thread.
        unsafe {
            let _ = (self.api.shutdown)();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

// ---------------------------------------------------------- graphics card --

/// A graphics card that decodes 8 bit 4:4:4.
struct Card {
    id: LUID,
    name: String,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    manager: IMFDXGIDeviceManager,
    /// Memory the processor can read, for a picture of this size.
    staging: Option<(u32, u32, ID3D11Texture2D)>,
}

impl Card {
    /// All that say they can, or only this one.
    fn all(s: &Session, only: Option<LUID>) -> impl Iterator<Item = Card> + '_ {
        // SAFETY: a plain call.
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok();
        // SAFETY: as above; an error ends the list.
        (0..16).map_while(move |i| unsafe { factory.as_ref()?.EnumAdapters1(i) }.ok()).filter_map(move |a| Self::open(s, &a, only).ok())
    }

    fn open(s: &Session, adapter: &IDXGIAdapter1, only: Option<LUID>) -> Result<Card> {
        // SAFETY: out-parameters, and objects that live through the calls.
        unsafe {
            let about = adapter.GetDesc1()?;
            ensure!(about.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0, "not a graphics card");
            ensure!(only.is_none_or(|l| l == about.AdapterLuid), "another one");
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(adapter, D3D_DRIVER_TYPE_UNKNOWN, None, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
            let (device, context) = (device.context("no device")?, context.context("no device")?);
            ensure!(device.cast::<ID3D11VideoDevice>()?.CheckVideoDecoderFormat(&HEVC_444, DXGI_FORMAT_AYUV)?.as_bool(), "no 4:4:4");
            // The decoder may use the card from threads of its own.
            let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
            let mut token = 0;
            let manager = s.make(|a, out| (a.device_manager)(&mut token, out))?;
            manager.ResetDevice(&device, token)?;
            let end = about.Description.iter().position(|c| *c == 0).unwrap_or(about.Description.len());
            Ok(Card { id: about.AdapterLuid, name: String::from_utf16_lossy(&about.Description[..end]), device, context, manager, staging: None })
        }
    }

    /// Copies a picture out of the card. Media Foundation can do that too, but
    /// takes several times as long.
    fn read(&mut self, sample: &IMFSample, area: &Area, out: &mut Picture) -> Result<()> {
        // SAFETY: the texture is asked for its size, the staging texture gets
        // the same, and the mapped memory is used only until `Unmap`.
        unsafe {
            let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            let mut texture: Option<ID3D11Texture2D> = None;
            buffer.GetResource(&ID3D11Texture2D::IID, &mut texture as *mut _ as *mut *mut c_void)?;
            let texture = texture.context("the picture isn't on the graphics card")?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut d);
            ensure!(d.Format == DXGI_FORMAT_AYUV, "unexpected video format");
            if self.staging.as_ref().is_none_or(|(w, h, _)| (*w, *h) != (d.Width, d.Height)) {
                let wanted = D3D11_TEXTURE2D_DESC { MipLevels: 1, ArraySize: 1, Usage: D3D11_USAGE_STAGING, BindFlags: 0, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, MiscFlags: 0, ..d };
                let mut made = None;
                self.device.CreateTexture2D(&wanted, None, Some(&mut made))?;
                self.staging = Some((d.Width, d.Height, made.context("no memory for the picture")?));
            }
            let (_, _, staging) = self.staging.as_ref().expect("made above");
            self.context.CopySubresourceRegion(staging, 0, 0, 0, 0, &texture, buffer.GetSubresourceIndex()?, None);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            // The last row may end before the pitch does.
            let (pitch, rows) = (m.RowPitch as usize, d.Height as usize);
            let len = if rows == 0 { 0 } else { pitch * (rows - 1) + d.Width as usize * 4 };
            let copied = area.copy(std::slice::from_raw_parts(m.pData as *const u8, len), pitch, out);
            self.context.Unmap(staging, 0);
            copied
        }
    }
}

// ----------------------------------------------------------------- decoder --

/// The visible part of the pictures.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Area {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Area {
    fn of(t: &IMFMediaType) -> Result<Self> {
        // SAFETY: plain calls; `b` is as long as it says.
        unsafe {
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (w, h) = ((size >> 32) as u32, size as u32);
            let mut a = Area { x: 0, y: 0, w: w as usize, h: h as usize };
            // MFVideoArea: two offsets (a fraction, then the number), then the size.
            let mut b = [0u8; size_of::<MFVideoArea>()];
            if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut b, None).is_ok() {
                let short = |i: usize| i16::from_le_bytes([b[i], b[i + 1]]).max(0) as usize;
                let long = |i: usize| i32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]).max(0) as usize;
                a = Area { x: short(2), y: short(6), w: long(8), h: long(12) };
            }
            ensure!(a.w > 0 && a.h > 0 && w.max(h) <= MAX_SIDE && a.x + a.w <= w as usize && a.y + a.h <= h as usize, "unreasonable video size {w}x{h}");
            Ok(a)
        }
    }

    /// `data`: rows of V, U, Y and an unused byte, `stride` bytes apart.
    fn copy(&self, data: &[u8], stride: usize, out: &mut Picture) -> Result<()> {
        let data = (self.w * 4 <= stride).then(|| data.get(self.y * stride + self.x * 4..(self.y + self.h - 1) * stride + (self.x + self.w) * 4)).flatten();
        out.set_channels(self.w, self.h, [2, 1, 0].map(|at| Channel { at, stride, step: 4 }), data.context("the picture is smaller than it should be")?);
        Ok(())
    }
}

pub struct Windows {
    transform: IMFTransform,
    /// `None`: the processor does it.
    card: Option<Card>,
    /// What the pictures look like, and bytes from row to row (processor only).
    area: Area,
    stride: usize,
    /// Reused for every picture (processor only).
    sample: Option<(usize, IMFSample, IMFMediaBuffer)>,
    time: i64,
    /// Nothing decoded since the start or the last reset.
    fresh: bool,
    /// It offered pictures of a kind that isn't wanted. From then on it can
    /// hang, even after a flush, so it has to be replaced.
    refused: bool,
    // Last: everything above has to be gone before Media Foundation is.
    session: Session,
}

impl Windows {
    /// Stays on the calling thread, where COM was started for it.
    pub fn new() -> Result<Self> {
        Self::on_card().map_or_else(Self::on_processor, Ok)
    }

    /// `None`: no graphics card here can. The search happens once. Its result
    /// stays open, because loading a graphics driver takes a third of a second,
    /// in which the first pictures of a session would pile up.
    fn on_card() -> Option<Self> {
        static FOUND: OnceLock<Option<(LUID, ID3D11Device)>> = OnceLock::new();
        let session = Session::start().ok()?;
        // A driver may promise more than it does: then the next card gets a try.
        let open = |only: Option<LUID>| {
            let mut cards = Card::all(&session, only);
            cards.find_map(|c| Self::with(Session::start().ok()?, Some(c), only.is_some()).ok())
        };
        let mut first = None;
        let found = FOUND.get_or_init(|| {
            first = open(None);
            first.as_ref()?.card.as_ref().map(|c| (c.id, c.device.clone()))
        });
        let (id, _) = found.as_ref()?;
        first.or_else(|| open(Some(*id)))
    }

    fn on_processor() -> Result<Self> {
        Self::with(Session::start()?, None, false)
    }

    /// `proven`: it decoded a picture correctly before.
    fn with(session: Session, card: Option<Card>, proven: bool) -> Result<Self> {
        let transform = Self::prepare(&session, &card)?;
        let mut me = Self { transform, card, area: Area::default(), stride: 0, sample: None, time: 0, fresh: true, refused: false, session };
        if proven {
            return Ok(me);
        }
        me.prove().with_context(|| format!("Windows' HEVC decoder can't decode a Mac's video (4:4:4). Update \"HEVC Video Extensions\" in the Microsoft Store, then restart {}", crate::NAME))?;
        Ok(me)
    }

    fn prepare(session: &Session, card: &Option<Card>) -> Result<IMFTransform> {
        let transform = session.decoder(MFVideoFormat_HEVC)?;
        // SAFETY: plain calls on objects that live through them. The decoder
        // keeps its own reference to the device manager.
        unsafe {
            transform.GetAttributes()?.SetUINT32(&MF_LOW_LATENCY, 1)?;
            if let Some(c) = card {
                transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, c.manager.as_raw() as usize).context("handing over the graphics card")?;
            }
            let input = session.media_type()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_HEVC)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, (1920 << 32) | 1080)?;
            transform.SetInputType(0, &input, 0)?;
            // Any format will do: the real one is agreed on once the decoder
            // has seen the video's description.
            transform.SetOutputType(0, &transform.GetOutputAvailableType(0, 0)?, 0)?;
        }
        Ok(transform)
    }

    /// Decodes a picture whose colours are known.
    fn prove(&mut self) -> Result<()> {
        let (mut p, mut row) = (Picture::default(), [0u32; 1920]);
        self.decode(FIRST, &mut p)?;
        ensure!((p.w, p.h) == (1920, 272), "the size is wrong");
        for y in [0, 100, 271] {
            p.row(y, &mut row);
            for (x, want) in [(955, 0x282828u32), (1500, 0xff0000)] {
                ensure!(row[x].to_le_bytes().iter().zip(want.to_le_bytes()).all(|(a, b)| a.abs_diff(b) <= 8), "the colours are wrong");
            }
        }
        self.reset()
    }

    /// The video's description came, or changed.
    fn agree(&mut self) -> Result<()> {
        // SAFETY: plain calls; an error ends the list of formats.
        unsafe {
            let wanted = (0..32).map_while(|i| self.transform.GetOutputAvailableType(0, i).ok()).find(|t| t.GetGUID(&MF_MT_SUBTYPE).is_ok_and(|g| g == MFVideoFormat_AYUV));
            let t = wanted.context("unexpected video format (not 8 bit 4:4:4)")?;
            self.area = Area::of(&t)?;
            self.transform.SetOutputType(0, &t, 0)?;
            let width = (t.GetUINT64(&MF_MT_FRAME_SIZE)? >> 32) as usize;
            // Negative would mean upside down, which only RGB can be.
            self.stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(0, |s| s as i32).max(0) as usize;
            self.stride = self.stride.max(width * 4);
        }
        Ok(())
    }

    /// The next picture that is ready: true when it is the one just put in.
    fn take(&mut self, out: &mut Picture) -> Result<bool> {
        // SAFETY: plain calls. `ProcessOutput` gets a sample if it needs one,
        // and what it leaves in the structure is taken out exactly once.
        unsafe {
            loop {
                let mine = if self.card.is_some() {
                    None
                } else {
                    let need = self.transform.GetOutputStreamInfo(0)?.cbSize as usize;
                    if self.sample.as_ref().is_none_or(|(n, ..)| *n < need) {
                        let (s, b) = self.session.sample(need)?;
                        self.sample = Some((need, s, b));
                    }
                    self.sample.as_ref().map(|(_, s, _)| s.clone())
                };
                let mut o = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(mine), ..Default::default() }];
                let done = self.transform.ProcessOutput(0, &mut o, &mut 0);
                let sample = ManuallyDrop::take(&mut o[0].pSample);
                drop(ManuallyDrop::take(&mut o[0].pEvents));
                match done {
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        self.refused = true;
                        self.agree()?;
                        self.refused = false;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => bail!("the video data had no picture"),
                    Err(e) => return Err(e).context("decoding"),
                    Ok(()) => {
                        let sample = sample.context("the decoder returned nothing")?;
                        if sample.GetSampleTime()? != self.time {
                            return Ok(false);
                        }
                        ensure!(sample.GetUINT32(&MFSampleExtension_FrameCorruption).unwrap_or(0) == 0, "a damaged picture");
                        self.read(&sample, out)?;
                        return Ok(true);
                    }
                }
            }
        }
    }

    fn read(&mut self, sample: &IMFSample, out: &mut Picture) -> Result<()> {
        if let Some(card) = &mut self.card {
            return card.read(sample, &self.area, out);
        }
        // SAFETY: the locked memory has the length it says, and is used only
        // until `Unlock`.
        unsafe {
            let buffer = sample.GetBufferByIndex(0)?;
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut data, None, Some(&mut len))?;
            let copied = self.area.copy(std::slice::from_raw_parts(data, len as usize), self.stride, out);
            buffer.Unlock()?;
            copied
        }
    }
}

/// Does this data hold a picture that stands on its own?
fn stands_alone(data: &[u8]) -> bool {
    data.windows(4).any(|w| w[..3] == [0, 0, 1] && (16..=21).contains(&(w[3] >> 1 & 63)))
}

impl Decoder for Windows {
    fn name(&self) -> String {
        self.card.as_ref().map_or_else(|| "Windows, on the processor".into(), |c| format!("Windows, on {}", c.name))
    }

    fn decode(&mut self, data: &[u8], out: &mut Picture) -> Result<()> {
        ensure!(!self.refused, "unexpected video format");
        // The decoder would quietly wait, or make something up.
        ensure!(!self.fresh || stands_alone(data), "a picture came before the video's description");
        let len = data.len() + END.len();
        let (sample, buffer) = self.session.sample(len)?;
        self.time += TICK;
        // SAFETY: the buffer was made with `len` bytes.
        unsafe {
            let mut to = std::ptr::null_mut();
            buffer.Lock(&mut to, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
            std::ptr::copy_nonoverlapping(END.as_ptr(), to.add(data.len()), END.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(len as u32)?;
            sample.SetSampleTime(self.time)?;
            sample.SetSampleDuration(TICK)?;
            self.transform.ProcessInput(0, &sample, 0).context("reading the video")?;
        }
        while !self.take(out)? {}
        self.fresh = false;
        Ok(())
    }

    fn reset(&mut self) -> Result<()> {
        self.fresh = true;
        if self.refused {
            self.transform = Self::prepare(&self.session, &self.card)?;
            self.refused = false;
            return Ok(());
        }
        // SAFETY: a plain call.
        unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0).context("restarting the video decoder") }
    }
}

#[cfg(test)]
pub mod tests {
    use std::process::Command;

    use super::super::decoder_tests::{self, strips};
    use super::*;

    const ROUTE: &str = "RR_DECODER";

    /// Lets the tests of other modules use a decoder that isn't this
    /// computer's first choice: RR_DECODER=card or processor.
    pub fn chosen() -> Option<Result<Box<dyn Decoder>>> {
        let d = match std::env::var(ROUTE).ok()?.as_str() {
            "card" => Windows::on_card().context("no graphics card for this"),
            _ => Windows::on_processor(),
        };
        Some(d.map(|d| Box::new(d) as _))
    }

    /// All tests that decode video, once more for each way Windows can do it.
    #[test]
    fn windows_decoder_passes_the_same_tests() {
        for (route, works) in [("card", Windows::on_card().is_some()), ("processor", Windows::on_processor().is_ok())] {
            if !works {
                eprintln!("skipped: Windows can't decode on the {route} here");
                continue;
            }
            let run = |what: &str| {
                let o = Command::new(std::env::current_exe().unwrap()).args(["--nocapture", "--test-threads=1", what]).env(ROUTE, route).output().unwrap();
                let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
                println!("On the {route}:\n{text}");
                assert!(!text.contains("running 0 tests"));
                o.status.success()
            };
            assert!(run("hp::decoder_tests"), "{route}");
            // This one needs 60 pictures a second while other tests run too.
            assert!((0..3).any(|_| run("hp::tests::a_live_session")), "{route}");
        }
    }

    /// Not a test: how long a session waits for its decoder, after the first.
    #[test]
    #[ignore]
    fn measure_start() {
        for _ in 0..4 {
            for make in [|| Windows::on_card().unwrap(), || Windows::on_processor().unwrap()] {
                let t = std::time::Instant::now();
                let mut d = make();
                let made = t.elapsed();
                d.decode(FIRST, &mut Picture::default()).unwrap();
                println!("{}: {made:.1?}, with its first picture {:.1?}", d.name(), t.elapsed());
            }
        }
    }

    #[test]
    fn a_missing_decoder_is_explained() {
        let Ok(s) = Session::start() else { return eprintln!("skipped: no Media Foundation here") };
        let e = format!("{:#}", s.decoder(GUID::from_u128(0x5ca1ab1e)).unwrap_err());
        assert!(e.contains("Install \"HEVC Video Extensions\""), "{e}");
    }

    /// Such a video as the very first thing once made the decoder hang.
    #[test]
    fn starts_with_a_foreign_video() {
        let other = decoder_tests::areas()[2];
        for _ in 0..2 {
            for mut dec in Windows::on_card().into_iter().chain(Windows::on_processor().ok()) {
                let mut p = Picture::default();
                for _ in 0..2 {
                    let e = dec.decode(other, &mut p).unwrap_err().to_string();
                    assert!(e.contains("unexpected video format"), "{e}");
                    assert!(dec.decode(strips()[0], &mut p).is_err(), "not before a reset");
                    dec.reset().unwrap();
                    dec.decode(strips()[0], &mut p).unwrap();
                    dec.reset().unwrap();
                }
            }
        }
    }

    #[test]
    fn needs_a_picture_that_stands_on_its_own() {
        for mut dec in Windows::on_card().into_iter().chain(Windows::on_processor().ok()) {
            let mut p = Picture::default();
            assert!(dec.decode(strips()[1], &mut p).is_err());
            for (n, s) in strips()[..3].iter().enumerate() {
                dec.decode(s, &mut p).unwrap_or_else(|e| panic!("{}, {n}: {e:#}", dec.name()));
            }
        }
    }
}
