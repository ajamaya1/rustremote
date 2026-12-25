//! Who made this program? It is only started if its maker's signature checks out.

use std::fs::File;
use std::path::Path;

/// Checks that `path` is signed by one of `makers` (Windows: the organization
/// in the certificate; Mac: the Apple team). While the result is held, the
/// file can't be changed on Windows.
#[cfg(windows)]
pub fn check(path: &Path, makers: &[&str]) -> Option<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    const FILE_SHARE_READ: u32 = 1; // nobody may write, rename or delete it
    let f = File::options().read(true).share_mode(FILE_SHARE_READ).open(path).ok()?;
    let name = signer(f.as_raw_handle() as isize, path)?;
    makers.iter().any(|m| m.eq_ignore_ascii_case(&name)).then_some(f)
}

/// The organization that signed the file, if Windows trusts the signature.
#[cfg(windows)]
fn signer(file: isize, path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_ATTR_TYPE};
    use windows_sys::Win32::Security::WinTrust::*;
    const ORGANIZATION: &[u8] = b"2.5.4.10\0";
    let path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: all structures are plain data and live until the second call,
    // which frees what the first one allocated. The provider data and the
    // certificate in it are only read in between, after checking for null.
    unsafe {
        let mut info: WINTRUST_FILE_INFO = std::mem::zeroed();
        info.cbStruct = std::mem::size_of_val(&info) as u32;
        info.pcwszFilePath = path.as_ptr();
        info.hFile = file;
        let mut d: WINTRUST_DATA = std::mem::zeroed();
        d.cbStruct = std::mem::size_of_val(&d) as u32;
        d.dwUIChoice = WTD_UI_NONE;
        d.fdwRevocationChecks = WTD_REVOKE_NONE;
        d.dwUnionChoice = WTD_CHOICE_FILE;
        d.Anonymous.pFile = &mut info;
        d.dwStateAction = WTD_STATEACTION_VERIFY;
        d.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let ok = WinVerifyTrust(-1, &mut action, (&mut d as *mut WINTRUST_DATA).cast()) == 0;
        let mut name = None;
        if ok {
            let prov = WTHelperProvDataFromStateData(d.hWVTStateData);
            let sign = if prov.is_null() { std::ptr::null_mut() } else { WTHelperGetProvSignerFromChain(prov, 0, 0, 0) };
            if !sign.is_null() && (*sign).csCertChain > 0 && !(*sign).pasCertChain.is_null() {
                let cert = (*(*sign).pasCertChain).pCert; // the first one is the signer's own
                let mut buf = [0u16; 256];
                let n = CertGetNameStringW(cert, CERT_NAME_ATTR_TYPE, 0, ORGANIZATION.as_ptr().cast(), buf.as_mut_ptr(), buf.len() as u32) as usize;
                name = (n > 1).then(|| String::from_utf16_lossy(&buf[..n - 1]));
            }
        }
        d.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(-1, &mut action, (&mut d as *mut WINTRUST_DATA).cast());
        name
    }
}

#[cfg(target_os = "macos")]
pub fn check(path: &Path, makers: &[&str]) -> Option<File> {
    let f = File::open(path).ok()?;
    makers.iter().any(|team| {
        let rule = format!("-R=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
        let mut c = std::process::Command::new("/usr/bin/codesign");
        c.args(["--verify", "--strict", &rule]).arg(path).env_clear().stdin(std::process::Stdio::null());
        c.output().is_ok_and(|o| o.status.success())
    }).then_some(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn only_the_right_maker_counts() {
        // Always there and signed in the file itself (most of Windows is
        // signed in a list elsewhere, which doesn't count).
        let Some(edge) = ["C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe"].iter().map(Path::new).find(|p| p.exists()) else { return };
        let held = check(edge, &["Microsoft Corporation"]).expect("signed by Microsoft");
        assert!(File::options().write(true).open(edge).is_err(), "can't be changed while it is held");
        drop(held);
        assert!(check(edge, &["Agilebits"]).is_none());
        // One changed byte.
        let dir = std::env::temp_dir().join(format!("rr-sig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("copy.exe");
        std::fs::copy(edge, &copy).unwrap();
        assert!(check(&copy, &["Microsoft Corporation"]).is_some());
        let mut d = std::fs::read(&copy).unwrap();
        let at = d.len() / 2;
        d[at] ^= 1;
        std::fs::write(&copy, d).unwrap();
        assert!(check(&copy, &["Microsoft Corporation"]).is_none());
        let me = std::env::current_exe().unwrap();
        assert!(check(&me, &["", "Agilebits"]).is_none(), "not signed");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn only_the_right_maker_counts() {
        let me = std::env::current_exe().unwrap();
        assert!(check(&me, &["2BUA8C4S2C"]).is_none(), "signed by nobody");
        assert!(check(Path::new("/bin/ls"), &["2BUA8C4S2C"]).is_none(), "Apple's own");
        assert!(check(Path::new("/nowhere"), &["2BUA8C4S2C"]).is_none());
    }
}
