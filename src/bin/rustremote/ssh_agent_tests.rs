//! The system's own ssh logs in with a key that only exists in memory, at a
//! server inside the test. Everything stays on this computer.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use russh::keys::key::safe_rng;
use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, Msg};
use russh::{Channel, ChannelId};
use rustremote::ssh_key;

use super::*;
use crate::launch::{self, ResolvedCreds};
use crate::store::{Protocol, Session};

/// Lets one key in, as anybody.
#[derive(Clone)]
struct Door(PublicKey);

impl server::Handler for Door {
    type Error = russh::Error;

    async fn auth_publickey(&mut self, _: &str, key: server::VerifiedPublicKey<'_>) -> std::result::Result<Auth, russh::Error> {
        Ok(if key.public_key.key_data() == self.0.key_data() { Auth::Accept } else { Auth::reject() })
    }
    async fn channel_open_session(&mut self, _: Channel<Msg>, reply: server::ChannelOpenHandle, _: &mut server::Session) -> std::result::Result<(), russh::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn exec_request(&mut self, ch: ChannelId, _: &[u8], s: &mut server::Session) -> std::result::Result<(), russh::Error> {
        s.channel_success(ch)?;
        s.data(ch, "you are in\n")?;
        s.exit_status_request(ch, 0)?;
        s.close(ch)
    }
}

fn server(key: PublicKey) -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let mut config = server::Config::default();
        config.keys = vec![PrivateKey::random(&mut safe_rng(), Algorithm::Ed25519).unwrap()];
        config.auth_rejection_time = Duration::ZERO;
        let config = Arc::new(config);
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            while let Ok((s, _)) = l.accept().await {
                let (config, door) = (config.clone(), Door(key.clone()));
                tokio::spawn(async move {
                    if let Ok((_, s)) = server::start_stream(config, s, door).await {
                        let _ = s.await;
                    }
                });
            }
        });
    });
    port
}

/// Runs ssh the way a tab does. What it printed, and what it complained about.
fn ssh(s: &Session, user: &str, agent: &Agent) -> (String, String) {
    let c = ResolvedCreds { username: user.into(), domain: String::new(), password: String::new() };
    let mut args = launch::ssh_args(s, &c);
    agent.fit(&mut args);
    let mut run = Command::new(launch::find_ssh().unwrap());
    launch::no_console(&mut run);
    let out = run.args(&args).stdin(Stdio::null()).output().unwrap();
    (String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

fn session(port: u16) -> Session {
    let mut s = Session { host: "127.0.0.1".into(), port, protocol: Protocol::Ssh, ..Default::default() };
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    s.ssh.extra_args = format!("-F none -o StrictHostKeyChecking=no -o UserKnownHostsFile={null} -o BatchMode=yes");
    s.ssh.remote_command = "go".into();
    s
}

#[test]
fn ssh_logs_in_with_a_key_from_memory() {
    if launch::find_ssh().is_none() {
        return;
    }
    let kept = ssh_key::generate("test").unwrap();
    let public = PublicKey::from_openssh(&ssh_key::show(&kept).unwrap().public).unwrap();
    let s = session(server(public));
    let start = |user: &str| Agent::start(Offer::new(&kept, user, false).unwrap()).unwrap();

    let agent = start("tester");
    for _ in 0..3 {
        let (out, err) = ssh(&s, "tester", &agent); // again, as after a lost connection
        assert!(out.contains("you are in"), "{out}{err}");
    }
    // Several at once: a tab opened twice.
    std::thread::scope(|t| {
        let all: Vec<_> = (0..4).map(|_| t.spawn(|| ssh(&s, "tester", &agent))).collect();
        for r in all {
            let (out, err) = r.join().unwrap();
            assert!(out.contains("you are in"), "{out}{err}");
        }
    });
    let (out, err) = ssh(&s, "root", &agent);
    assert!(!out.contains("you are in") && err.contains("Permission denied"), "only for its own user: {out}{err}");

    // With the session, the agent ends.
    let at = agent.at.clone();
    drop(agent);
    std::thread::sleep(Duration::from_millis(500));
    #[cfg(windows)]
    assert!(std::fs::File::options().read(true).write(true).open(&at).is_err());
    #[cfg(not(windows))]
    assert!(!at.exists());

    // A key the server doesn't know is refused, and no other is tried.
    let other = Agent::start(Offer::new(&ssh_key::generate("").unwrap(), "", false).unwrap()).unwrap();
    let (out, err) = ssh(&s, "tester", &other);
    assert!(!out.contains("you are in") && err.contains("Permission denied"), "{out}{err}");
}

#[test]
fn a_server_never_gets_this_agent() {
    let agent = Agent::start(Offer::new(&ssh_key::generate("").unwrap(), "", false).unwrap()).unwrap();
    let all = |a: &str| a.split(' ').map(String::from).collect::<Vec<_>>();
    let forward = |args: &[String]| args.iter().find(|a| a.starts_with("ForwardAgent=")).cloned().unwrap();
    let mine = agent.at.to_string_lossy().replace('\\', "/");

    let mut args = all("-l me -o ForwardAgent=yes -- host -A");
    agent.fit(&mut args);
    assert_eq!(forward(&args), "ForwardAgent=no", "the first one counts");
    assert_eq!(args.last().unwrap(), "-A", "after the host it is the command's");
    assert!(args[1].contains(&mine) && args[..8].iter().step_by(2).all(|a| a == "-o"));

    let mut args = all("-A -- host");
    agent.fit(&mut args);
    assert!(!args.contains(&"-A".to_string()) && !forward(&args).contains(&mine), "{args:?}");
}
