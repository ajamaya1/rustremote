//! Shares text through the clipboard. The app owns the device's clipboard; this
//! only talks to the PC.

use super::{lock, Shared};
use ironrdp::cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp::cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest, FileContentsResponse, FormatDataRequest,
    FormatDataResponse, LockDataId,
};
use std::sync::Arc;
use zeroize::Zeroizing;

/// Longest text shared, either way, as it is on the wire.
const MAX_BYTES: usize = 16 << 20;
const TEXT: ClipboardFormatId = ClipboardFormatId::CF_UNICODETEXT;

/// Text is wiped from memory when it is replaced: it may be a password.
#[derive(Default)]
pub struct Clip {
    enabled: bool,
    /// The channel is set up.
    ready: bool,
    /// What we offer to the PC.
    local: Option<Zeroizing<String>>,
    /// Offered before the channel was ready.
    unsent: bool,
    /// What the PC has on its clipboard, if that came to us.
    remote: Option<Zeroizing<String>>,
    /// We asked for the PC's text.
    asked: bool,
}

impl Clip {
    pub fn new(enabled: bool) -> Self {
        Self { enabled, ..Self::default() }
    }

    pub fn forget(&mut self) {
        *self = Self::default();
    }

    fn formats(&self) -> Vec<ClipboardFormat> {
        self.local.iter().map(|_| ClipboardFormat::new(TEXT)).collect()
    }
}

fn send(sh: &Shared, m: ClipboardMessage) {
    let sender = lock(&sh.input).sender();
    if let Some(s) = sender {
        let _ = s.send_clipboard(m); // fails only when the connection is gone
    }
}

pub fn offer(sh: &Shared, text: &str) -> bool {
    let mut c = lock(&sh.clip);
    if !c.enabled || text.encode_utf16().count() * 2 >= MAX_BYTES {
        return false;
    }
    if c.remote.as_ref().is_some_and(|r| r.as_str() == text) {
        return true; // it came from there
    }
    c.remote = None;
    c.local = (!text.is_empty()).then(|| Zeroizing::new(text.to_string()));
    c.unsent = !c.ready;
    if c.ready {
        let formats = c.formats();
        drop(c);
        send(sh, ClipboardMessage::SendInitiateCopy(formats));
    }
    true
}

/// Windows ends lines with CR LF.
fn to_windows(text: &str) -> Zeroizing<String> {
    let unix = Zeroizing::new(text.replace("\r\n", "\n"));
    Zeroizing::new(unix.replace('\n', "\r\n"))
}

/// UTF-16 up to the first zero, with plain line ends.
fn from_windows(data: &[u8]) -> String {
    let units = data.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).take_while(|u| *u != 0);
    let text: String = char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
    text.replace("\r\n", "\n")
}

/// Makes the clipboard's end of each new connection.
pub struct Factory(pub Arc<Shared>);

impl CliprdrBackendFactory for Factory {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        let mut c = lock(&self.0.clip);
        (c.ready, c.asked, c.remote) = (false, false, None);
        drop(c);
        Box::new(Backend(self.0.clone()))
    }
}

struct Backend(Arc<Shared>);

impl std::fmt::Debug for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Backend")
    }
}

ironrdp::core::impl_as_any!(Backend);

impl CliprdrBackend for Backend {
    fn max_message_size(&self) -> Option<usize> {
        Some(MAX_BYTES + 64)
    }

    fn temporary_directory(&self) -> &str {
        ".cliprdr"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty() // text only: no files, no locks
    }

    /// Part of setting up the channel: must be answered, also with nothing.
    fn on_request_format_list(&mut self) {
        let mut c = lock(&self.0.clip);
        c.unsent = false;
        let formats = c.formats();
        drop(c);
        send(&self.0, ClipboardMessage::SendInitiateCopy(formats));
    }

    fn on_ready(&mut self) {
        let mut c = lock(&self.0.clip);
        c.ready = true;
        let unsent = std::mem::take(&mut c.unsent);
        let formats = c.formats();
        drop(c);
        if unsent {
            send(&self.0, ClipboardMessage::SendInitiateCopy(formats));
        }
    }

    fn on_process_negotiated_capabilities(&mut self, _: ClipboardGeneralCapabilityFlags) {}

    fn on_remote_copy(&mut self, formats: &[ClipboardFormat]) {
        let has_text = formats.iter().any(|f| f.id() == TEXT);
        let mut c = lock(&self.0.clip);
        // The PC's clipboard is its own again, so ours isn't needed there.
        (c.local, c.remote, c.unsent, c.asked) = (None, None, false, has_text);
        drop(c);
        if has_text {
            send(&self.0, ClipboardMessage::SendInitiatePaste(TEXT));
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        let text = lock(&self.0.clip).local.clone().filter(|_| request.format == TEXT);
        let answer = match text {
            Some(t) => FormatDataResponse::new_unicode_string(&to_windows(&t)),
            None => FormatDataResponse::new_error(),
        };
        send(&self.0, ClipboardMessage::SendFormatData(answer));
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if response.is_error() || response.data().len() > MAX_BYTES {
            return;
        }
        let text = from_windows(response.data());
        let mut c = lock(&self.0.clip);
        if !std::mem::take(&mut c.asked) || text.is_empty() {
            return;
        }
        c.remote = Some(Zeroizing::new(text.clone()));
        drop(c);
        self.0.tell(|cb| cb.clipboard(text));
    }

    fn on_file_contents_request(&mut self, _: FileContentsRequest) {}
    fn on_file_contents_response(&mut self, _: FileContentsResponse<'_>) {}
    fn on_lock(&mut self, _: LockDataId) {}
    fn on_unlock(&mut self, _: LockDataId) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ends_and_odd_text() {
        assert_eq!(to_windows("a\nb\r\nc").as_str(), "a\r\nb\r\nc");
        let wire = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        assert_eq!(from_windows(&wire("é😀\r\nx\0hidden")), "é😀\nx");
        assert_eq!(from_windows(&[0x00, 0xd8, 0x41, 0x00, 0x42]), "\u{fffd}A", "half a character, and an odd byte");
        assert_eq!(from_windows(&[]), "");
    }
}
