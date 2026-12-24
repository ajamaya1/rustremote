//! The SSH_ASKPASS helper mode of rustremote.exe, run exactly as ssh runs it.
#![cfg(windows)]

use std::process::Command;

#[test]
fn askpass_answers_password_prompts_from_credential_store() {
    let key = format!("temp:test-{}", std::process::id());
    let entry = keyring::Entry::new("RustRemote", &key).unwrap();
    entry.set_password("s3cret pass").unwrap();

    let run = |prompt: &str, key: &str| {
        Command::new(env!("CARGO_BIN_EXE_rustremote"))
            .arg(prompt)
            .env("RUSTREMOTE_ASKPASS", key)
            .output()
            .unwrap()
    };

    let out = run("me@host's password: ", &key);
    let pass = run("Enter passphrase for key 'C:\\Users\\me/.ssh/id_ed25519': ", &key);
    let unknown_prompt = run("Verification code: ", &key);
    let missing = run("me@host's password: ", "temp:does-not-exist");
    let _ = entry.delete_credential();

    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), "s3cret pass");
    assert_eq!(String::from_utf8_lossy(&pass.stdout).trim_end(), "s3cret pass");
    assert!(!unknown_prompt.status.success(), "must not answer prompts it doesn't understand");
    assert!(unknown_prompt.stdout.is_empty());
    assert!(!missing.status.success());
}
