//! The SSH_ASKPASS helper mode of rustremote.exe, run exactly as ssh runs it.
#![cfg(windows)]

use std::process::{Command, Output};

#[test]
fn askpass_answers_only_the_sessions_own_prompts() {
    let id = format!("test{}", std::process::id());
    let key = format!("temp:{id}");
    // Stands in for %TEMP%, where the SSH window notes when ssh started.
    let temp = std::env::temp_dir().join(format!("rr-askpass-{id}"));
    let stamp = temp.join("RustRemote").join(format!("ssh-{id}.start"));
    std::fs::create_dir_all(stamp.parent().unwrap()).unwrap();
    let entry = keyring::Entry::new("RustRemote", &key).unwrap();
    entry.set_password("s3cret pass").unwrap();

    let run = |prompt: &str, key: &str, host: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rustremote"));
        c.arg(prompt).env("RUSTREMOTE_ASKPASS", key).env("RUSTREMOTE_ASKPASS_KEY", "C:\\Users\\me\\.ssh\\id_ed25519");
        c.env("TMP", &temp).env("TEMP", &temp).env_remove("RUSTREMOTE_ASKPASS_HOST");
        if let Some(h) = host {
            c.env("RUSTREMOTE_ASKPASS_HOST", h);
        }
        c.output().unwrap()
    };
    const PASSWORD: &str = "me@host's password: ";
    const PASSPHRASE: &str = "Enter passphrase for key 'C:\\Users\\me/.ssh/id_ed25519': ";

    let not_started = run(PASSWORD, &key, Some("host"));
    std::fs::write(&stamp, b"").unwrap();
    let password = run(PASSWORD, &key, Some("host"));
    let passphrase = run(PASSPHRASE, &key, Some("host"));
    let refused = [
        ("ssh didn't just start", not_started),
        ("a prompt it doesn't know", run("Verification code: ", &key, Some("host"))),
        ("another machine", run("me@bastion's password: ", &key, Some("host"))),
        ("no machine given", run(PASSWORD, &key, None)),
        ("another key", run("Enter passphrase for key 'C:\\other': ", &key, Some("host"))),
        ("no such entry", run(PASSWORD, "temp:doesnotexist", Some("host"))),
        ("a saved password", run(PASSWORD, "session:0a", Some("host"))),
    ];
    let _ = entry.delete_credential();
    let _ = std::fs::remove_dir_all(&temp);

    let said = |o: &Output| (o.status.success(), String::from_utf8_lossy(&o.stdout).trim_end().to_string());
    assert_eq!(said(&password), (true, "s3cret pass".into()));
    assert_eq!(said(&passphrase), (true, "s3cret pass".into()));
    for (why, out) in &refused {
        assert_eq!(said(out), (false, String::new()), "{why}");
    }
}
