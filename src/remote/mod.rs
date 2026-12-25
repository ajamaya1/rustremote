//! What a connection offers the iPhone and iPad app, whatever its protocol.
//! `ffi.rs` calls it; `rdp.rs` and `ssh.rs` fit the two engines to it. (VNC is
//! older and is in `ffi.rs` itself.)

#[cfg(not(windows))]
pub mod rdp;
#[cfg(target_os = "ios")] // tested by tests/ssh.rs
pub mod ssh;

use serde_json::Value;
use zeroize::Zeroizing;

/// The user name and password to connect with.
pub struct Login {
    pub username: String,
    pub password: Zeroizing<String>,
}

/// The room a session has on this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct View {
    /// In real pixels.
    pub width: u32,
    pub height: u32,
    /// Real pixels per point, in percent.
    pub scale: u32,
    /// In characters, for a terminal.
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub cmd: bool,
    pub shift: bool,
    pub win: bool,
}

impl Mods {
    /// 1 Control, 2 Option, 4 Command, 8 Shift, 16 the Windows key.
    pub fn from_bits(b: u8) -> Self {
        Self { ctrl: b & 1 != 0, alt: b & 2 != 0, cmd: b & 4 != 0, shift: b & 8 != 0, win: b & 16 != 0 }
    }
}

/// A key as iOS reports it.
pub struct Press<'a> {
    /// USB HID usage.
    pub usage: u16,
    pub down: bool,
    pub mods: Mods,
    /// What it types now, and what it would type without modifiers.
    pub typed: &'a str,
    pub base: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    No,
    Yes,
    /// Yes, and don't ask about this computer again.
    Always,
}

pub type OnSize<'a> = &'a mut dyn FnMut(usize, usize);
/// x, y, width, height, the first pixel onwards, pixels from row to row.
pub type OnRect<'a> = &'a mut dyn FnMut(usize, usize, usize, usize, &[u32], usize);

/// A running connection. Dropping it ends it. What it can't do, does nothing.
pub trait Remote: Send + Sync {
    /// Hands over what is new in the picture; true if anything was.
    fn frame(&self, _size: OnSize, _rect: OnRect) -> bool {
        false
    }
    /// The next `frame` gives everything again.
    fn redraw(&self) {}
    /// `buttons`: 1 left, 2 middle, 4 right, 8 back, 16 forward.
    fn pointer(&self, _buttons: u8, _x: u16, _y: u16) {}
    fn scroll(&self, _dx: f32, _dy: f32) {}
    fn press(&self, _key: &Press) {}
    fn text(&self, _text: &str) {}
    fn release_all(&self) {}
    /// Text for the other side: its clipboard, or into a terminal. False if
    /// it can't be taken.
    fn paste(&self, _text: &str) -> bool {
        false
    }
    fn resize(&self, _view: View) {}
    /// Answers a question, if it is still open.
    fn answer(&self, _question: u64, _answer: Answer, _text: Zeroizing<String>) -> bool {
        false
    }
    /// A terminal's screen, with the lines that scrolled off since line `since`.
    fn terminal(&self, _since: u64) -> Value {
        Value::Null
    }
    /// The app is back in front: don't wait to reconnect.
    fn hurry(&self) {}
}

/// How a connection tells the app what happens. Called from its own thread.
pub trait Tell: Send + Sync + 'static {
    /// `status` is "connecting", "connected", "reconnecting" or "closed".
    fn status(&self, status: &'static str, reason: Option<String>);
    /// The login was refused: ask for another one before trying again.
    fn login_refused(&self);
    /// A question to show, with a number for the answer; None takes it away.
    fn ask(&self, question: Option<Value>);
    /// There is something new to draw.
    fn picture(&self);
    fn pointer(&self, _shape: Shape) {}
    fn clipboard(&self, _text: String) {}
    /// For the security log. Never a name, address or password.
    fn security(&self, _what: &str, _detail: &str) {}
}

/// The mouse pointer. Pixels are 0xAARRGGBB, with the colours multiplied by
/// the opacity as iOS wants them; none at all is an invisible pointer.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Shape {
    pub width: usize,
    pub height: usize,
    pub hot_x: usize,
    pub hot_y: usize,
    pub pixels: Vec<u32>,
}
