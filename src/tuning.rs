//! Connection-quality profiles for slow or high-latency links (cellular etc).

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Pixel format sent to the server in SetPixelFormat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    pub bpp: u8,
    pub depth: u8,
    pub big_endian: bool,
    pub max: [u16; 3],
    pub shift: [u8; 3],
}

impl PixelFormat {
    /// 24-bit colour in 32-bit pixels (0x00RRGGBB). Full quality.
    pub const RGB888: Self = Self { bpp: 32, depth: 24, big_endian: false, max: [255, 255, 255], shift: [16, 8, 0] };
    /// 16-bit colour: half the data, barely visible difference.
    pub const RGB565: Self = Self { bpp: 16, depth: 16, big_endian: false, max: [31, 63, 31], shift: [11, 5, 0] };
    /// 8-bit, 256 colours: a quarter of the data. Looks posterised but usable.
    pub const BGR233: Self = Self { bpp: 8, depth: 8, big_endian: false, max: [7, 7, 3], shift: [0, 3, 6] };

    pub fn to_bytes(&self) -> [u8; 16] {
        let [r, g, b] = self.max.map(u16::to_be_bytes);
        [
            self.bpp, self.depth, self.big_endian as u8, 1, // true colour
            r[0], r[1], g[0], g[1], b[0], b[1],
            self.shift[0], self.shift[1], self.shift[2], 0, 0, 0,
        ]
    }

    pub fn bytes_per_pixel(&self) -> usize {
        (self.bpp / 8) as usize
    }

    /// ZRLE "compressed pixel" size: 3 bytes for 32bpp formats whose colour
    /// bits fit in the low 24 bits, otherwise the full pixel size.
    pub fn cpixel_bytes(&self) -> usize {
        let fits = (0..3).all(|i| ((self.max[i] as u32) << self.shift[i]) < (1 << 24));
        if self.bpp == 32 && self.depth <= 24 && fits { 3 } else { self.bytes_per_pixel() }
    }

    /// Converts raw pixel bytes to 0x00RRGGBB.
    pub fn decode(&self, b: &[u8]) -> u32 {
        let v: u32 = if self.big_endian {
            b.iter().fold(0, |a, &x| (a << 8) | x as u32)
        } else {
            b.iter().rev().fold(0, |a, &x| (a << 8) | x as u32)
        };
        if *self == Self::RGB565 {
            let (r, g, b) = ((v >> 11) & 31, (v >> 5) & 63, v & 31);
            return (((r * 255 + 15) / 31) << 16) | (((g * 255 + 31) / 63) << 8) | ((b * 255 + 15) / 31);
        }
        let ch = |i: usize| {
            let max = self.max[i] as u32;
            let c = (v >> self.shift[i]) & max;
            (c * 255 + max / 2) / max
        };
        (ch(0) << 16) | (ch(1) << 8) | ch(2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Quality {
    /// Measure the round-trip time at connect and pick the colours. Re-measured
    /// on every reconnect. The frame rate adapts all the time (see pace.rs).
    /// ("Broadband" was the default before 0.4.2, by mistake.)
    #[default]
    #[serde(alias = "Broadband")]
    Auto,
    /// Same network: full colour, no throttling.
    Lan,
    /// Home internet / VPN: full colour.
    #[serde(rename = "FullColour")]
    Broadband,
    /// Cellular / hotspot / high latency: 16-bit colour, up to 30 fps.
    Cellular,
    /// Very poor links: 256 colours, up to 10 fps.
    VerySlow,
}

#[derive(Clone, Copy, Debug)]
pub struct Tuning {
    pub pf: PixelFormat,
    /// Time between update requests while the link keeps up (the highest
    /// frame rate). Slower links get fewer, see pace.rs.
    pub min_frame: Duration,
    /// Minimum time between mouse-move messages (clicks are never delayed).
    pub pointer_interval: Duration,
}

impl Quality {
    pub const ALL: [Quality; 5] = [Quality::Auto, Quality::Lan, Quality::Broadband, Quality::Cellular, Quality::VerySlow];

    /// Picks the concrete profile for a measured round-trip time.
    pub fn resolve(self, rtt: Duration) -> (Quality, Tuning) {
        let q = match self {
            Quality::Auto if rtt < Duration::from_millis(15) => Quality::Lan,
            Quality::Auto if rtt < Duration::from_millis(70) => Quality::Broadband,
            Quality::Auto => Quality::Cellular,
            q => q,
        };
        (q, q.tuning())
    }

    pub fn tuning(self) -> Tuning {
        let ms = Duration::from_millis;
        match self {
            Quality::Auto => Quality::Broadband.tuning(),
            Quality::Lan => Tuning { pf: PixelFormat::RGB888, min_frame: ms(16), pointer_interval: ms(0) },
            Quality::Broadband => Tuning { pf: PixelFormat::RGB888, min_frame: ms(16), pointer_interval: ms(16) },
            Quality::Cellular => Tuning { pf: PixelFormat::RGB565, min_frame: ms(33), pointer_interval: ms(20) },
            Quality::VerySlow => Tuning { pf: PixelFormat::BGR233, min_frame: ms(100), pointer_interval: ms(50) },
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Auto => "auto",
            Quality::Lan => "lan",
            Quality::Broadband => "broadband",
            Quality::Cellular => "cellular",
            Quality::VerySlow => "slow",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Quality::Auto => "Auto (measure latency and adapt)",
            Quality::Lan => "LAN (best quality)",
            Quality::Broadband => "Broadband / VPN",
            Quality::Cellular => "Cellular / high latency (16-bit colour)",
            Quality::VerySlow => "Very slow (256 colours)",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Quality::ALL.into_iter().find(|q| q.as_str().eq_ignore_ascii_case(s))
    }
}
