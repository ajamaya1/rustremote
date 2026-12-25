//! The rules for Windows 365 pages, the same on Windows (Microsoft Edge
//! WebView2), the Mac and the iPad (Apple's WebKit): which pages may open, what
//! is refused, and how a session's sign-in is kept or wiped. How a page is
//! shown is up to each app.

use std::path::{Path, PathBuf};

use crate::policy::Policies;
use crate::store::{self, Session};

/// Microsoft's page with your Cloud PCs.
pub const HOME: &str = "https://windows.cloud.microsoft/";

pub const NO_DOWNLOADS: &str = "A download was blocked: files can't be saved from this tab.";
pub const NO_UPLOADS: &str = "Files can't be sent from this tab.";
pub const NO_CAMERA: &str = "The microphone and camera can't be used in this tab.";
pub const NO_LOCATION: &str = "Your location can't be used in this tab.";
pub const NOT_ENCRYPTED: &str = "Blocked a page that isn't encrypted (https).";
pub const WINDOW_NOT_ENCRYPTED: &str = "Blocked a window that isn't encrypted (https).";

/// Only encrypted pages may open in the tab.
pub fn allowed(url: &str) -> bool {
    url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://")) || url == "about:blank"
}

/// "https://login.microsoftonline.com/x?y" -> "login.microsoftonline.com".
pub fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.rsplit('@').next().unwrap_or("")
}

/// May this page load? `main`: it takes the place of the whole page, not of a
/// part of it. The error is the text to show.
pub fn may_open(url: &str, main: bool, download: bool) -> Result<(), &'static str> {
    if download {
        return Err(NO_DOWNLOADS);
    }
    if main && !allowed(url) {
        return Err(NOT_ENCRYPTED);
    }
    Ok(())
}

/// May the server's answer be shown? `disposition` is its Content-Disposition
/// header: does it ask for the answer to be saved as a file?
pub fn may_show(can_show: bool, disposition: &str) -> Result<(), &'static str> {
    let is_file = disposition.trim_start().to_ascii_lowercase().starts_with("attachment");
    if can_show && !is_file { Ok(()) } else { Err(NO_DOWNLOADS) }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum NewWindow {
    Block,
    /// A Cloud PC wants its own browser tab: use this one.
    ThisTab,
    /// Small sign-in windows open as such: they talk to the page that opened them.
    Popup,
}

/// A page asks for a new window. `sized`: it also said how big.
pub fn new_window(url: &str, sized: bool) -> NewWindow {
    match (allowed(url), sized) {
        (false, _) => NewWindow::Block,
        (true, false) => NewWindow::ThisTab,
        (true, true) => NewWindow::Popup,
    }
}

/// Is nothing kept (a private window)? Yes, unless the user chose otherwise
/// and no company rule forbids it.
pub fn private(s: &Session, p: &Policies) -> bool {
    !s.cloud.stay_signed_in || p.no_saved_passwords
}

/// A session's id as a file or folder name. Ids come from the vault, which can
/// be filled by importing a file: one that isn't a plain word (it could name a
/// folder elsewhere, which would then be written to or deleted) is hashed.
pub fn file_id(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let plain = !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if plain {
        return id.into();
    }
    Sha256::digest(id.as_bytes()).iter().take(16).map(|b| format!("{b:02x}")).collect()
}

/// WebKit names a sign-in's storage with a UUID: made from the session's id.
pub fn store_id(id: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(format!("rustremote windows 365 {}", file_id(id)));
    let mut b: [u8; 16] = hash[..16].try_into().unwrap();
    b[6] = b[6] & 0x0f | 0x80; // the form for made-up UUIDs, never all zeros
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02X}")).collect();
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

fn web_dir() -> PathBuf {
    let local = if cfg!(windows) { std::env::var_os("LOCALAPPDATA") } else { None };
    let base = match (std::env::var_os("RUSTREMOTE_DATA_DIR"), local) {
        (None, Some(d)) => PathBuf::from(d).join("RustRemote"),
        _ => store::data_dir(),
    };
    base.join("web")
}

/// The folder of one session's kept sign-in. On Windows, Edge's files are in
/// it (cookies and cache). On a Mac or iPad it only says that there is one:
/// WebKit keeps the files in a place of its own.
pub fn profile_dir(id: &str) -> PathBuf {
    web_dir().join(file_id(id))
}

/// Is there a kept sign-in for this session?
pub fn has_profile(id: &str) -> bool {
    Path::is_dir(&profile_dir(id))
}

/// A sign-in that must go but is still in use gets a note beside its folder,
/// so that it's removed later, also after a restart. `file_id` has no dots.
fn note(id: &str) -> PathBuf {
    web_dir().join(format!("{}.wipe", file_id(id)))
}

pub fn wipe_later(id: &str) {
    let _ = std::fs::write(note(id), b"");
}

pub fn wiped(id: &str) {
    let _ = std::fs::remove_file(note(id));
}

/// Is an earlier sign-in of this session still to be removed?
pub fn is_wiping(id: &str) -> bool {
    note(id).exists()
}

/// The sessions (as `file_id`s) whose sign-in is still to be removed.
pub fn to_wipe() -> Vec<String> {
    let Ok(dir) = std::fs::read_dir(web_dir()) else { return Vec::new() };
    dir.flatten().filter_map(|e| e.file_name().to_str()?.strip_suffix(".wipe").map(String::from)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_and_the_real_host_is_shown() {
        assert!(allowed(HOME) && allowed("HTTPS://x/") && allowed("about:blank"));
        for bad in ["http://windows.cloud.microsoft/", "file:///C:/x", "javascript:1", "ms-settings:", "", "https:/"] {
            assert!(!allowed(bad), "{bad}");
        }
        assert_eq!(host_of("https://login.microsoftonline.com/a?b=https://x.y/"), "login.microsoftonline.com");
        assert_eq!(host_of("https://login.microsoftonline.com@evil.example/a"), "evil.example");
        assert_eq!(host_of("https://h.example?x=/y"), "h.example");
    }

    #[test]
    fn pages_and_files() {
        assert_eq!(may_open(HOME, true, false), Ok(()));
        assert_eq!(may_open(HOME, true, true), Err(NO_DOWNLOADS));
        assert_eq!(may_open("http://x.example/", true, false), Err(NOT_ENCRYPTED));
        // Parts of a page: the web view itself refuses mixed content.
        assert_eq!(may_open("data:text/plain,x", false, false), Ok(()));
        for file in ["attachment", "Attachment; filename=x.html", " ATTACHMENT;x"] {
            assert_eq!(may_show(true, file), Err(NO_DOWNLOADS), "{file}");
        }
        assert!(may_show(true, "").is_ok() && may_show(true, "inline; filename=attachment").is_ok());
        assert_eq!(may_show(false, ""), Err(NO_DOWNLOADS));
    }

    #[test]
    fn new_windows() {
        for sized in [false, true] {
            assert_eq!(new_window("http://x.example/", sized), NewWindow::Block);
            assert_eq!(new_window("ms-windows-store:x", sized), NewWindow::Block);
        }
        assert_eq!(new_window(HOME, false), NewWindow::ThisTab);
        assert_eq!(new_window("https://login.microsoftonline.com/", true), NewWindow::Popup);
    }

    #[test]
    fn private_unless_chosen_and_allowed() {
        let mut s = Session::default();
        let (free, strict) = (Policies::default(), Policies { no_saved_passwords: true, ..Default::default() });
        assert!(private(&s, &free));
        s.cloud.stay_signed_in = true;
        assert!(!private(&s, &free) && private(&s, &strict));
    }

    #[test]
    fn an_imported_id_cannot_point_elsewhere() {
        for bad in ["", "..", "..\\..", "C:\\Users", "\\\\host\\share", "a/../../b"] {
            for p in [profile_dir(bad), note(bad)] {
                // Not compared with `web_dir()`: other tests move it meanwhile.
                assert_eq!(p.parent().and_then(Path::file_name), Some("web".as_ref()), "{bad}");
                assert!(p.file_name().is_some_and(|n| n.len() >= 32), "{bad}");
            }
        }
    }

    /// Sign-ins that Macs and iPads have already must stay findable.
    #[test]
    fn storage_names_never_change() {
        assert_eq!(store_id("0123456789abcdef"), "BEEB4C0E-2E19-8CA7-90CF-A8D9E22318AB");
        assert_eq!(store_id(".."), store_id(&file_id("..")));
        assert_ne!(store_id("a"), store_id("b"));
    }
}
