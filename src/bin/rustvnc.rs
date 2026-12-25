//! rustvnc - command-line VNC viewer (prompts for credentials in the console).
//!
//! Usage: rustvnc [options] [host[:display | ::port]]

use anyhow::{bail, Context, Result};
use rustremote::rfb::{self, ConsoleCredentials, RecordingCredentials};
use rustremote::tuning::Quality;
use rustremote::{prompt, session, viewer};

fn main() {
    rustremote::harden::harden_process();
    if let Err(e) = run() {
        eprintln!("\nError: {e:#}");
        let _ = prompt::line("\nPress Enter to exit...");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let (mut host, mut user, mut swap, mut view_only) = (None, None, true, false);
    let mut quality = Quality::Auto;
    let (mut clipboard, mut allow_public, mut allow_old_login) = (true, false, false);
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-u" | "--user" => user = Some(it.next().context("--user needs a value")?),
            "--no-swap" => swap = false,
            "--view-only" => view_only = true,
            "--no-clipboard" => clipboard = false,
            "--allow-public" => allow_public = true,
            "--allow-old-login" => allow_old_login = true,
            "-q" | "--quality" => {
                let v = it.next().context("--quality needs a value")?;
                quality = Quality::parse(&v).context("quality must be auto, lan, broadband, cellular or slow")?;
            }
            "-h" | "--help" => {
                println!(
                    "rustvnc - VNC viewer\n\n\
                     Usage: rustvnc [options] [host[:display | ::port]]\n\n\
                     Options:\n  \
                     -u, --user NAME   macOS username (for Apple Remote Desktop login)\n  \
                     --no-swap         don't map Windows Ctrl to Mac Command\n  \
                     --view-only       watch only, send no input\n  \
                     --no-clipboard    don't share the clipboard\n  \
                     --allow-public    allow unencrypted VNC to a public internet address\n  \
                     --allow-old-login  allow a Mac login that can't check it's really your Mac\n  \
                     -q, --quality Q   auto (default) | lan | broadband | cellular | slow\n"
                );
                return Ok(());
            }
            s if s.starts_with('-') => bail!("unknown option {s} (try --help)"),
            s => host = Some(s.to_string()),
        }
    }

    println!("rustvnc - VNC viewer");
    let target = match host {
        Some(h) => h,
        None => prompt::line_nonempty("VNC server (e.g. my-mac.local or 192.168.1.20): ")?,
    };
    let (host, port) = viewer::parse_target(&target)?;
    println!("Connecting to {host}:{port} ...");
    let mut stream = viewer::connect(&host, port)?;
    let allow_public = allow_public && !rustremote::policy::get().no_public_vnc;
    let clipboard = clipboard && !rustremote::policy::get().no_clipboard;
    viewer::check_peer(&stream, allow_public)?;
    let mut creds = RecordingCredentials { inner: ConsoleCredentials { user_hint: user }, username: String::new(), password: String::new() };
    let info = rfb::handshake_with(&mut stream, &mut creds, quality, allow_old_login)?;
    println!("Connected to \"{}\" ({}x{})", info.name, info.width, info.height);
    if swap {
        println!("Keyboard: Ctrl = Command, Windows key = Control, Alt = Option (use --no-swap to change)");
    }
    println!("Connection: {}", session::describe(&info));
    let title = info.name.clone();
    let pointer = info.tuning.pointer_interval;
    let reconnect = session::connector_with(host, port, creds.username, creds.password, quality, allow_public, false, allow_old_login, Default::default());
    let sess = session::start(stream, info, Some(reconnect))?;
    viewer::run(sess, &viewer::ViewerOptions { swap, clipboard, view_only, title }, pointer)
}
