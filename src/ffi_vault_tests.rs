//! Looking after the vault, the way the iPad app does.

use super::*;

const NEW: &str = "another four made up words";
const EXPORT: &str = "purple ladder seventeen";

fn fresh() -> Home {
    let h = home();
    create(MASTER, FAST).unwrap();
    h
}

fn opens(password: &str, code: &str) -> i32 {
    rr_vault_lock();
    *lock(&WRONG) = (0, None);
    take(unsafe { rr_vault_open(s(password), s(code)) }).0
}

/// Stands in for Face ID: always the same key, and the secret depends on the vault.
fn face(challenge: &[u8; 32], _: &[&[u8]]) -> anyhow::Result<(usize, vault::Key)> {
    Ok((0, Zeroizing::new(challenge.map(|b| b ^ 0x55))))
}
fn no_face(_: &[u8; 32], _: &[&[u8]]) -> anyhow::Result<(usize, vault::Key)> {
    anyhow::bail!(passkey::CANCELLED)
}

fn with_face() -> Home {
    let h = fresh();
    vault::with(|v| {
        let c = v.passkey_challenge();
        let made = passkey::Created { id: vec![1; 40], secret: face(&c, &[]).unwrap().1 };
        v.add_passkey("This device", &c, &made).unwrap();
    });
    h
}

#[test]
fn the_master_password_changes_only_with_the_old_one() {
    let _h = fresh();
    ok(unsafe { rr_session_save(s(r#"{"name":"One"}"#), s("pw-one")) });
    let problem = |p: &str, file| take(unsafe { rr_vault_password_problem(s(p), file) });
    let (code, why) = problem("short", false);
    assert!(code == RR_ERROR && why.contains("15 characters"), "{why}");
    assert!(!problem("short", true).1.contains("master"));
    assert_eq!(problem(NEW, false).0, RR_OK);

    // The rule holds in the core, whatever the app lets through.
    assert_eq!(change_password(MASTER, "passwordpassword", FAST).unwrap_err().0, RR_ERROR);
    assert_eq!(change_password("not the password", NEW, FAST).unwrap_err().0, RR_WRONG_PASSWORD);
    change_password(MASTER, NEW, FAST).unwrap();
    assert_eq!(opens(MASTER, ""), RR_WRONG_PASSWORD);
    assert_eq!(opens(NEW, ""), RR_OK);
    assert_eq!(ok(rr_sessions())["sessions"][0]["has_password"], true);
    // The copy beside the vault doesn't open with the old one either.
    let bak = std::fs::read(store::data_dir().join("vault.rrv.bak")).unwrap();
    assert!(vault::open_export(&bak, MASTER, None).is_err() && vault::open_export(&bak, NEW, None).is_ok());
}

#[test]
fn guessing_in_settings_is_as_slow_as_on_the_lock_screen() {
    let _h = fresh();
    let check = |p: &str| take(unsafe { rr_vault_check(s(p)) }).0;
    assert_eq!(check(MASTER), RR_OK);
    for _ in 0..3 {
        assert_eq!(check("wrong"), RR_WRONG_PASSWORD);
    }
    assert_eq!(check(MASTER), RR_WAIT);
    assert_eq!(export(true, MASTER, EXPORT, FAST).unwrap_err().0, RR_WAIT);
    rr_vault_lock();
    assert_eq!(take(unsafe { rr_vault_open(s(MASTER), NONE) }).0, RR_WAIT);
}

#[test]
fn nothing_here_works_on_a_locked_vault() {
    let _h = fresh();
    let locks = LOCKS.load(Ordering::Acquire);
    rr_vault_lock();
    for r in unsafe { [rr_vault_check(s(MASTER)), rr_vault_change_password(s(MASTER), s(NEW)), rr_vault_stop_requiring_passkey(s(MASTER)), rr_security_log(), rr_export(true, s(MASTER), s(EXPORT))] } {
        assert_eq!(take(r).0, RR_LOCKED);
    }
    assert_eq!(use_code(&unlock::new_master_code(), FAST, face).unwrap_err().0, RR_LOCKED);
    assert_eq!(require_passkey(MASTER, &unlock::new_master_code(), face).unwrap_err().0, RR_LOCKED);
    // Locked and opened again while a new key was being made: not that vault.
    assert_eq!(opens(MASTER, ""), RR_OK);
    assert_eq!(still_open(locks, |_| Ok(())).unwrap_err().0, RR_LOCKED);
}

#[test]
fn requiring_the_passkey_needs_password_passkey_and_a_code() {
    let _h = with_face();
    let code = ok(rr_vault_new_code())["code"].as_str().unwrap().to_string();
    assert_eq!(require_passkey("wrong", &code, face).unwrap_err().0, RR_WRONG_PASSWORD);
    assert_eq!(require_passkey(MASTER, "made up", face).unwrap_err().0, RR_ERROR);
    assert_eq!(require_passkey(MASTER, &code, no_face).unwrap_err().0, RR_CANCELLED);
    assert_eq!(ok(rr_vault_state())["open"]["passkey_required"], false);
    require_passkey(MASTER, &code, face).unwrap();
    assert_eq!(ok(rr_vault_state())["password"], false, "the lock screen asks for both");

    assert_eq!(opens(MASTER, ""), RR_NEEDS_PASSKEY);
    assert_eq!(opens(&code, ""), RR_NEEDS_PASSKEY);
    assert_eq!(opens(MASTER, &unlock::new_master_code()), RR_WRONG_PASSWORD);
    rr_vault_lock();
    open_passkey(face).unwrap();
    assert_eq!(opens(MASTER, &code.to_lowercase()), RR_OK);

    assert_eq!(take(unsafe { rr_vault_stop_requiring_passkey(s("wrong")) }).0, RR_WRONG_PASSWORD);
    ok(unsafe { rr_vault_stop_requiring_passkey(s(MASTER)) });
    assert_eq!(opens(MASTER, ""), RR_OK);
}

#[test]
fn a_new_recovery_code_replaces_a_lost_password() {
    let _h = with_face();
    let code = unlock::new_master_code();
    assert_eq!(use_code(&code, FAST, no_face).unwrap_err().0, RR_CANCELLED);
    assert_eq!(opens(MASTER, ""), RR_OK, "nothing changed");
    use_code(&code, FAST, face).unwrap();
    assert_eq!(opens(MASTER, ""), RR_WRONG_PASSWORD);
    assert_eq!(opens(&code.to_lowercase().replace('-', " "), ""), RR_OK, "typed loosely");
    // It is the master password now, also where that is asked for.
    ok(unsafe { rr_vault_check(s(&code.to_lowercase())) });
    change_password(&code.replace('-', ""), NEW, FAST).unwrap();
    assert_eq!(opens(NEW, ""), RR_OK);
}

#[test]
fn an_export_moves_everything_to_a_new_vault() {
    let h = fresh();
    let id = ok(unsafe { rr_session_save(s(r#"{"name":"Server","protocol":"Ssh"}"#), s("pw-one")) })["id"].as_str().unwrap().to_string();
    ok(unsafe { rr_session_set_key(s(&id), s("-----BEGIN OPENSSH PRIVATE KEY-----\nmade up")) });
    ok(unsafe { rr_credential_save(s(r#"{"name":"Office","username":"someone"}"#), s("pw-two")) });
    // Belongs to this device, not to an item.
    vault::with(|v| v.save_secret("credential:tailscale-api", Some("tskey-made-up"))).unwrap().unwrap();

    assert_eq!(export(true, "wrong", EXPORT, FAST).unwrap_err().0, RR_WRONG_PASSWORD);
    assert_eq!(export(true, MASTER, "short", FAST).unwrap_err().0, RR_ERROR);
    let file = export(true, MASTER, EXPORT, FAST).unwrap();
    let bare = export(false, MASTER, EXPORT, FAST).unwrap();
    for secret in ["pw-one", "Server", "someone", "PRIVATE KEY", "tskey"] {
        assert!(!file.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret}");
    }
    drop(h);

    let _h = fresh();
    let open = |f: &[u8]| ok(unsafe { rr_import_open(RrStr { data: f.as_ptr(), len: f.len() }, s(EXPORT), NONE) });
    let c = open(&bare);
    assert_eq!((&c["sessions"], &c["credentials"], &c["passwords"], &c["keys"]), (&json!(1), &json!(1), &json!(0), &json!(0)));
    let c = open(&file);
    assert_eq!((&c["passwords"], &c["keys"], &c["items"][0]), (&json!(2), &json!(1), &json!({ "name": "Server", "session": true, "fate": "new" })));
    ok(rr_import_apply(c["id"].as_u64().unwrap(), false));
    let all = ok(rr_sessions());
    assert!(all["sessions"][0]["has_password"] == true && all["sessions"][0]["has_key"] == true && all["credentials"][0]["has_password"] == true);
    assert!(!vault::with(|v| v.has_secret("credential:tailscale-api")).unwrap());

    // Once more: nothing new. Then with something changed here.
    let fates = |c: &Value| c["items"].as_array().unwrap().iter().map(|i| i["fate"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(fates(&open(&file)), ["same", "same"]);
    ok(unsafe { rr_session_save(s(&json!({ "id": id, "name": "Mine" }).to_string()), NONE) });
    ok(unsafe { rr_credential_save(s(&json!({ "id": all["credentials"][0]["id"] }).to_string()), s("other")) });
    let c = open(&file);
    assert_eq!(fates(&c), ["changed", "changed"], "a different password counts too");
    assert_eq!(fates(&open(&bare)), ["changed", "same"], "without passwords there is nothing to compare");
    let c = open(&file);
    ok(rr_import_apply(c["id"].as_u64().unwrap(), false));
    assert_eq!(ok(rr_sessions())["sessions"][0]["name"], "Mine", "kept unless told otherwise");
    ok(rr_import_apply(open(&file)["id"].as_u64().unwrap(), true));
    assert_eq!(ok(rr_sessions())["sessions"][0]["name"], "Server");
}

/// Made by the released versions (tests/data).
#[test]
fn files_of_0_6_8_and_0_6_9_come_in() {
    for (file, password) in [
        (&include_bytes!("../tests/data/export-0.6.8.rrexport")[..], "amber kettle forty two"),
        (include_bytes!("../tests/data/export-0.6.9.rrexport"), "amber kettle forty two"),
        (include_bytes!("../tests/data/vault-0.6.8.rrv"), EXPORT),
        (include_bytes!("../tests/data/vault-0.6.9.rrv"), EXPORT),
    ] {
        let _h = fresh();
        let c = ok(unsafe { rr_import_open(RrStr { data: file.as_ptr(), len: file.len() }, s(password), NONE) });
        let n = c["sessions"].as_u64().unwrap();
        assert!(n > 0 && c["items"].as_array().unwrap().iter().all(|i| i["fate"] == "new"));
        let m = ok(rr_import_apply(c["id"].as_u64().unwrap(), false));
        assert_eq!((&m["sessions"], &m["credentials"], &m["passwords"]), (&c["sessions"], &c["credentials"], &c["passwords"]));
        assert_eq!(ok(rr_sessions())["sessions"].as_array().unwrap().len() as u64, n);
    }
}

#[test]
fn the_log_speaks_plainly_and_names_sessions() {
    let _h = fresh();
    let id = ok(unsafe { rr_session_save(s(r#"{"name":"Office PC"}"#), s("pw")) })["id"].as_str().unwrap().to_string();
    ok(unsafe { rr_session_set_key(s(&id), s("-----BEGIN OPENSSH PRIVATE KEY-----\nmade up")) });
    ok(rr_vault_set_auto_lock(5));
    let texts = || ok(rr_security_log())["entries"].as_array().unwrap().iter().map(|e| e["text"].as_str().unwrap().to_string())
        // The weak setting for tests is put right when unlocking.
        .filter(|t| t != "Vault encryption made stronger").collect::<Vec<_>>();
    assert_eq!(texts()[..3], ["Automatic lock set to 5 minutes", "SSH key saved for \"Office PC\"", "Password saved for \"Office PC\""]);
    assert_eq!(opens("wrong password", ""), RR_WRONG_PASSWORD);
    assert_eq!(opens(MASTER, ""), RR_OK);
    assert_eq!(texts()[..4], ["Vault unlocked with the master password", "Unlocking failed with the master password", "Vault locked", "Automatic lock set to 5 minutes"], "each once");
    ok(unsafe { rr_session_delete(s(&id)) });
    assert_eq!(texts()[..3], ["Password removed from a deleted session", "SSH key removed from a deleted session", "Session deleted"]);
    assert_eq!(ok(rr_security_log())["intact"], true);
    let log = audit::path(&store::data_dir());
    let text = std::fs::read_to_string(&log).unwrap();
    std::fs::write(&log, text.replacen("minutes=5", "minutes=9", 1)).unwrap();
    assert_eq!(ok(rr_security_log())["intact"], false);
}
