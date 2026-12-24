//! A hostile server in place of a Mac with live video, up to the login.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};

use proptest::collection::vec;
use proptest::prelude::*;
use rustremote::hp;

/// Connects to a server that says `script` and then hangs up.
fn connect(script: Vec<u8>) -> bool {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let mut server = l.accept().unwrap().0;
    let t = std::thread::spawn(move || {
        let _ = server.write_all(&script);
        let _ = server.shutdown(Shutdown::Write);
        // Until the viewer is gone: closing earlier could lose the script.
        let _ = server.read_to_end(&mut Vec::new());
    });
    let ok = hp::connect(s, "someone", "test-only", "fuzz".into(), hp::decoder).is_ok();
    t.join().unwrap();
    ok
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn any_answer_ends_in_an_error(junk in vec(any::<u8>(), 0..400), types in vec(any::<u8>(), 0..6), status: u32) {
        prop_assert!(!connect(junk.clone()));
        let greeting = [&b"RFB 003.889\n"[..], &[types.len() as u8 + 1, 33], &types].concat();
        prop_assert!(!connect([&greeting[..], &junk].concat()));
        // A login step of any length, cut off or filled with junk.
        prop_assert!(!connect([&greeting[..], &status.to_be_bytes(), &junk].concat()));
        prop_assert!(!connect([&greeting[..], &(junk.len() as u32).to_be_bytes(), &junk].concat()));
    }

    #[test]
    fn scrolling_any_distance(x: u16, y: u16, dx: i32, dy: i32) {
        prop_assert_eq!(hp::scroll(x, y, dx, dy).len(), 58);
    }
}
