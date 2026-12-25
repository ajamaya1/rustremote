//! RustRemote - connection manager for VNC (built-in viewer) and RDP (FreeRDP).

#![cfg_attr(windows, windows_subsystem = "windows")]

mod announce;
mod app;
#[cfg(any(windows, target_os = "macos"))]
mod cloud_rules;
#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", path = "cloudpc_mac.rs")]
mod cloudpc;
#[cfg_attr(not(windows), path = "pty_unix.rs")]
mod conpty;
mod fonts;
#[cfg_attr(not(windows), allow(dead_code))]
mod launch;
#[cfg(target_os = "macos")]
mod macwindow;
mod nearby;
#[cfg(any(windows, target_os = "macos"))]
mod place;
#[cfg_attr(not(windows), path = "rdp_iron.rs")]
mod rdp_embed;
mod ssh_agent;
mod ssh_key_ui;
mod sync_ui;
mod tabs;
mod tailscale;
mod theme;
mod transfer;
mod update;
mod vault_ui;
mod term_tab;
mod vnc_tab;
#[cfg_attr(not(windows), allow(dead_code))]
mod winrdp;
#[cfg(windows)]
mod wincursor;
#[cfg(windows)]
mod wintitle;

use anyhow::{bail, Context, Result};
use eframe::egui;
use rustremote::rfb::{self, FixedCredentials};
use rustremote::tuning::Quality;
use rustremote::{session, viewer};
// Shared with the iPad app; here so that `crate::vault` and the like still work.
use rustremote::{audit, passkey, secrets, store, sync_vault, vault, winsec};

fn main() {
    winsec::harden_process();
    // Some TLS code writes each connection's keys to the file this names, for
    // debugging. Nothing here should: forget it before any thread starts, for
    // this program and the ones it starts.
    std::env::remove_var("SSLKEYLOGFILE");
    // Started by ssh.exe as SSH_ASKPASS: answer the prompt and exit.
    // (Windows only: elsewhere ssh always runs in a tab and asks there.)
    if let (true, Ok(key)) = (cfg!(windows), std::env::var(launch::ASKPASS_ENV)) {
        let prompt = std::env::args().nth(1).unwrap_or_default();
        std::process::exit(askpass(&key, &prompt));
    }
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--vnc-viewer") {
        // Child-process mode started by the GUI for a VNC session.
        let code = match run_vnc_viewer(&args[2..]) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("ERROR: {e:#}");
                1
            }
        };
        std::process::exit(code);
    }

    // Two copies would each save the whole vault from memory and undo each
    // other's changes. Held until the program ends.
    let _instance = match claim_data_dir(&store::data_dir(), std::time::Duration::from_secs(5)) {
        Ok(lock) => lock,
        Err(AlreadyRunning) => {
            tell_already_running();
            return;
        }
    };
    launch::forget_leftover_passwords();
    #[cfg(target_os = "macos")]
    rustremote::mac_menu::before_start();

    if let Err(e) = eframe::run_native(theme::NAME, window_options(), Box::new(|cc| Ok(Box::new(app::App::new(cc))))) {
        eprintln!("{} failed to start: {e}", theme::NAME);
    }
}

fn window_options() -> eframe::NativeOptions {
    let viewport = egui::ViewportBuilder::default().with_title(format!("{} {}", theme::NAME, env!("CARGO_PKG_VERSION"))).with_inner_size([1150.0, 720.0]).with_min_inner_size([760.0, 480.0]);
    // Title bar and taskbar (Explorer and the Start menu use the one in the exe).
    #[cfg(windows)]
    let viewport = match eframe::icon_data::from_png_bytes(include_bytes!("../../../assets/icon-256.png")) {
        Ok(icon) => viewport.with_icon(icon),
        Err(_) => viewport,
    };
    // Keep the app's own icon in the Dock instead of the toolkit's. The session
    // list goes up to the top of the window, around its three buttons.
    #[cfg(target_os = "macos")]
    let viewport = viewport.with_icon(egui::IconData::default()).with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false);
    eframe::NativeOptions {
        viewport,
        // Waiting for the monitor keeps pictures and input queued for up to
        // three refreshes. Windows shows whole pictures anyway; `App::update`
        // limits the rate instead.
        vsync: !cfg!(windows),
        ..Default::default()
    }
}

struct AlreadyRunning;

/// Locks the data folder for this process; the system lets go when it ends,
/// however it ends. Waits a little for a copy that is just closing. `Ok(None)`:
/// this disk can't lock files, so run without.
fn claim_data_dir(dir: &std::path::Path, wait: std::time::Duration) -> Result<Option<std::fs::File>, AlreadyRunning> {
    let _ = std::fs::create_dir_all(dir);
    let Ok(f) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("instance.lock")) else { return Ok(None) };
    let start = std::time::Instant::now();
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(Some(f)),
            Err(std::fs::TryLockError::WouldBlock) if start.elapsed() >= wait => return Err(AlreadyRunning),
            Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(std::fs::TryLockError::Error(_)) => return Ok(None),
        }
    }
}

fn already_running() -> String {
    format!("{} is already running. Switch to the window that is open.", theme::NAME)
}

#[cfg(windows)]
fn tell_already_running() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND};
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (t, c) = (w(&already_running()), w(theme::NAME));
    unsafe { MessageBoxW(0 as _, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND) };
}
#[cfg(not(windows))]
fn tell_already_running() {
    let text = already_running();
    eprintln!("{text}");
    rfd::MessageDialog::new().set_title(theme::NAME).set_description(text).show();
}

/// SSH_ASKPASS helper. Passwords/passphrases come from the credential store
/// entry named in the environment; host-key questions are asked in a dialog.
fn askpass(key: &str, prompt: &str) -> i32 {
    // Only the temporary entry made for this connection, never a saved one.
    let Some(id) = launch::askpass_id(key) else { return 1 };
    let host = std::env::var(launch::ASKPASS_HOST_ENV).ok();
    let key_file = std::env::var(launch::ASKPASS_KEY_ENV).ok();
    match launch::askpass_kind(prompt, host.as_deref(), key_file.as_deref()) {
        launch::Askpass::HostKey => {
            let yes = confirm_dialog(&format!("{} - new SSH host key", theme::NAME), prompt);
            if !yes {
                launch::askpass_stop(id);
            }
            println!("{}", if yes { "yes" } else { "no" });
            return 0;
        }
        launch::Askpass::Password if !launch::askpass_in_time(id) => {}
        launch::Askpass::Password | launch::Askpass::Passphrase => {
            if let Some(p) = secrets::get(key) {
                println!("{p}");
                return 0;
            }
        }
        launch::Askpass::Refuse => {}
    }
    1
}

#[cfg(windows)]
fn confirm_dialog(title: &str, text: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO};
    let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (t, c) = (w(text), w(title));
    unsafe { MessageBoxW(0 as _, t.as_ptr(), c.as_ptr(), MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND) == IDYES }
}
#[cfg(not(windows))]
fn confirm_dialog(_: &str, _: &str) -> bool {
    false
}

/// `--vnc-viewer --host H --port P [--user U] [--title T] [--no-swap] [--view-only]`
/// The password is read from the first line of stdin.
fn run_vnc_viewer(args: &[String]) -> Result<()> {
    let (mut host, mut port, mut user, mut title) = (None, 5900u16, String::new(), None);
    let (mut swap, mut view_only) = (true, false);
    let (mut clipboard, mut allow_public, mut allow_old_login) = (true, false, false);
    let mut quality = Quality::Auto;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--host" => host = it.next().cloned(),
            "--port" => port = it.next().context("--port needs a value")?.parse().context("bad port")?,
            "--user" => user = it.next().cloned().unwrap_or_default(),
            "--title" => title = it.next().cloned(),
            "--no-swap" => swap = false,
            "--no-clipboard" => clipboard = false,
            "--allow-public" => allow_public = true,
            "--allow-old-login" => allow_old_login = true,
            "--view-only" => view_only = true,
            "--quality" => quality = it.next().and_then(|q| Quality::parse(q)).context("bad --quality")?,
            other => bail!("unknown viewer option {other}"),
        }
    }
    let host = host.context("--host is required")?;

    let mut password = String::new();
    let _ = std::io::stdin().read_line(&mut password);
    let password = password.trim_end_matches(['\r', '\n']).to_string();

    eprintln!("Connecting to {host}:{port} ...");
    let mut stream = viewer::connect(&host, port)?;
    let allow_public = allow_public && !rustremote::policy::get().no_public_vnc;
    let clipboard = clipboard && !rustremote::policy::get().no_clipboard;
    viewer::check_peer(&stream, allow_public)?;
    let creds = FixedCredentials { username: user, password };
    let info = rfb::handshake_with(&mut stream, &mut creds.clone(), quality, allow_old_login)?;
    eprintln!("Connected to \"{}\" ({}x{}): {}", info.name, info.width, info.height, session::describe(&info));
    let title = title.unwrap_or_else(|| info.name.clone());
    let pointer = info.tuning.pointer_interval;
    let reconnect = session::connector_with(host, port, creds.username.clone(), creds.password.clone(), quality, allow_public, false, allow_old_login, Default::default());
    let sess = session::start(stream, info, Some(reconnect))?;
    viewer::run(sess, &viewer::ViewerOptions { swap, clipboard, view_only, title }, pointer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_copy_per_data_folder() {
        let dir = std::env::temp_dir().join(format!("rr-one-{}", store::new_id()));
        let now = std::time::Duration::ZERO;
        let first = claim_data_dir(&dir, now);
        assert!(matches!(first, Ok(Some(_))));
        assert!(claim_data_dir(&dir, now).is_err());
        drop(first);
        // Another test starting a process (fork, then exec) can keep the lock
        // for a moment: the child holds the file until it execs. The app
        // waits too (5 s), so wait a little here as well.
        assert!(matches!(claim_data_dir(&dir, std::time::Duration::from_secs(3)), Ok(Some(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod more_tests;
