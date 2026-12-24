//! High-latency + dropped-connection test: a proxy adds 150 ms each way
//! (300 ms round trip, like a poor cellular link) and the server kills the
//! first connection mid-session. The session must adapt and reconnect.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustremote::session::{self, Event};
use rustremote::tuning::Quality;

const ONE_WAY: Duration = Duration::from_millis(150);

/// Forwards bytes in one direction, delivering each chunk `ONE_WAY` late.
fn delayed_pipe(mut from: TcpStream, mut to: TcpStream) {
    let (tx, rx) = mpsc::channel::<(Instant, Vec<u8>)>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 65536];
        loop {
            match from.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((Instant::now() + ONE_WAY, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
    std::thread::spawn(move || {
        for (due, data) in rx {
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
            if to.write_all(&data).is_err() {
                break;
            }
        }
        let _ = to.shutdown(std::net::Shutdown::Both);
    });
}

fn latency_proxy(upstream_port: u16) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(client) = c else { break };
            let server = TcpStream::connect(("127.0.0.1", upstream_port)).unwrap();
            delayed_pipe(client.try_clone().unwrap(), server.try_clone().unwrap());
            delayed_pipe(server, client);
        }
    });
    port
}

fn read_n(s: &mut impl Read, n: usize) -> Vec<u8> {
    let mut v = vec![0; n];
    s.read_exact(&mut v).unwrap();
    v
}

/// Serves one connection: handshake, then a solid-colour 8x4 frame (Raw).
/// Returns the socket so the caller can drop or keep it.
fn serve(mut s: TcpStream, rgb565: u16) -> TcpStream {
    s.write_all(b"RFB 003.889\n").unwrap();
    read_n(&mut s, 12);
    s.write_all(&[1, 1]).unwrap();
    read_n(&mut s, 1);
    s.write_all(&0u32.to_be_bytes()).unwrap();
    read_n(&mut s, 1);
    let mut init = vec![0, 8, 0, 4];
    init.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    init.extend_from_slice(&2u32.to_be_bytes());
    init.extend_from_slice(b"hl");
    s.write_all(&init).unwrap();
    let spf = read_n(&mut s, 20);
    assert_eq!(spf[4], 16, "Auto on a 300 ms link should pick 16-bit colour");
    let hdr = read_n(&mut s, 4);
    read_n(&mut s, u16::from_be_bytes([hdr[2], hdr[3]]) as usize * 4);
    let first = read_n(&mut s, 10);
    assert_eq!(first[0], 3);
    let mut msg = vec![0u8, 0, 0, 1, 0, 0, 0, 0, 0, 8, 0, 4];
    msg.extend_from_slice(&0i32.to_be_bytes());
    for _ in 0..32 {
        msg.extend_from_slice(&rgb565.to_le_bytes());
    }
    s.write_all(&msg).unwrap();
    // Drain everything else the client sends.
    let mut rd = s.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut sink = [0u8; 4096];
        while rd.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
    });
    s
}

#[test]
fn adapts_to_latency_and_reconnects_after_drop() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let server_port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        // Connection 1: red, then the link "drops" after a moment.
        let (c1, _) = server.accept().unwrap();
        let c1 = serve(c1, 0xF800);
        std::thread::sleep(Duration::from_millis(800));
        let _ = c1.shutdown(std::net::Shutdown::Both);
        drop(c1);
        // Connection 2 (the reconnect): green, stays up.
        let (c2, _) = server.accept().unwrap();
        let _c2 = serve(c2, 0x07E0);
        std::thread::sleep(Duration::from_secs(30));
    });

    let port = latency_proxy(server_port);
    let conn = session::connector("127.0.0.1".into(), port, String::new(), String::new(), Quality::Auto, false, false);
    let (session::Link::Classic(stream), info) = conn().unwrap() else { panic!() };
    assert!(info.rtt >= Duration::from_millis(250), "measured rtt {:?}", info.rtt);
    assert_eq!(info.quality, Quality::Cellular);

    let sess = session::start(stream, info, Some(conn)).unwrap();
    let px = |s: &session::Session| s.shared.fb.lock().unwrap().pixels[0];

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut saw_red = false;
    let (mut reconnecting, mut reconnected) = (false, false);
    while Instant::now() < deadline {
        if px(&sess) == 0xFF0000 {
            saw_red = true;
        }
        match sess.events.recv_timeout(Duration::from_millis(20)) {
            Ok(Event::Reconnecting(_)) => reconnecting = true,
            Ok(Event::Reconnected(desc)) => {
                assert!(desc.contains("Cellular"), "{desc}");
                reconnected = true;
            }
            Ok(Event::Closed(e)) => panic!("session closed instead of reconnecting: {e:?}"),
            _ => {}
        }
        if reconnected && px(&sess) == 0x00FF00 {
            break;
        }
    }
    assert!(saw_red, "first frame never arrived");
    assert!(reconnecting && reconnected, "did not reconnect");
    assert_eq!(px(&sess), 0x00FF00, "screen did not update after reconnect");
}
