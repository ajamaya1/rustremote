//! End-to-end protocol test against a tiny fake VNC server on localhost.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use flate2::{Compress, Compression, FlushCompress};
use rustremote::net::{self, Shared};
use rustremote::rfb::{self, FixedCredentials};
use rustremote::tuning::{PixelFormat, Quality};
use rustremote::viewer;

#[test]
fn pixel_formats_decode() {
    assert_eq!(PixelFormat::RGB888.decode(&[0x33, 0x22, 0x11, 0]), 0x112233);
    // 565 little-endian: pure red = 0xF800, pure green = 0x07E0, blue = 0x001F
    assert_eq!(PixelFormat::RGB565.decode(&0xF800u16.to_le_bytes()), 0xFF0000);
    assert_eq!(PixelFormat::RGB565.decode(&0x07E0u16.to_le_bytes()), 0x00FF00);
    assert_eq!(PixelFormat::RGB565.decode(&0x001Fu16.to_le_bytes()), 0x0000FF);
    // BGR233: r bits 0-2, g bits 3-5, b bits 6-7
    assert_eq!(PixelFormat::BGR233.decode(&[0b00_000_111]), 0xFF0000);
    assert_eq!(PixelFormat::BGR233.decode(&[0b11_000_000]), 0x0000FF);
    assert_eq!(PixelFormat::RGB888.cpixel_bytes(), 3);
    assert_eq!(PixelFormat::RGB565.cpixel_bytes(), 2);
    assert_eq!(PixelFormat::BGR233.cpixel_bytes(), 1);
}

fn read_n(s: &mut impl Read, n: usize) -> Vec<u8> {
    let mut v = vec![0; n];
    s.read_exact(&mut v).unwrap();
    v
}

#[test]
fn cellular_profile_end_to_end() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        // Version: answer like macOS does.
        s.write_all(b"RFB 003.889\n").unwrap();
        assert_eq!(read_n(&mut s, 12), b"RFB 003.008\n");
        // Security: offer "None" only.
        s.write_all(&[1, 1]).unwrap();
        assert_eq!(read_n(&mut s, 1), [1]);
        s.write_all(&0u32.to_be_bytes()).unwrap(); // SecurityResult OK
        assert_eq!(read_n(&mut s, 1), [1]); // ClientInit shared
        // ServerInit 4x2, some pixel format, name "test"
        let mut init = vec![0, 4, 0, 2];
        init.extend_from_slice(&PixelFormat::RGB888.to_bytes());
        init.extend_from_slice(&4u32.to_be_bytes());
        init.extend_from_slice(b"test");
        s.write_all(&init).unwrap();

        // SetPixelFormat must ask for 16-bit colour.
        let spf = read_n(&mut s, 20);
        assert_eq!(spf[0], 0);
        assert_eq!(spf[4], 16, "cellular profile should request 16bpp");
        // SetEncodings must include the cursor pseudo-encoding.
        let hdr = read_n(&mut s, 4);
        assert_eq!(hdr[0], 2);
        let n = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
        let encs: Vec<i32> = read_n(&mut s, n * 4).chunks(4).map(|c| i32::from_be_bytes(c.try_into().unwrap())).collect();
        assert!(encs.contains(&16) && encs.contains(&-239), "encodings: {encs:?}");

        // Two pipelined update requests arrive straight away.
        let reqs = read_n(&mut s, 20);
        assert_eq!((reqs[0], reqs[1]), (3, 0), "first request is full");
        assert_eq!((reqs[10], reqs[11]), (3, 1), "second request is incremental");

        // FramebufferUpdate: one ZRLE rect (solid red tile, 2-byte cpixel)
        // and one cursor rect.
        let mut zr = vec![1u8]; // solid tile
        zr.extend_from_slice(&0xF800u16.to_le_bytes());
        let mut z = Compress::new(Compression::default(), true);
        let mut zout = Vec::with_capacity(256);
        z.compress_vec(&zr, &mut zout, FlushCompress::Sync).unwrap();

        let mut msg = vec![0u8, 0, 0, 2];
        msg.extend_from_slice(&[0, 0, 0, 0, 0, 4, 0, 2]); // x y w h
        msg.extend_from_slice(&16i32.to_be_bytes());
        msg.extend_from_slice(&(zout.len() as u32).to_be_bytes());
        msg.extend_from_slice(&zout);
        // cursor 2x2 with hotspot (1,1): green pixels, mask: top-left + bottom-right
        msg.extend_from_slice(&[0, 1, 0, 1, 0, 2, 0, 2]);
        msg.extend_from_slice(&(-239i32).to_be_bytes());
        for _ in 0..4 {
            msg.extend_from_slice(&0x07E0u16.to_le_bytes());
        }
        msg.extend_from_slice(&[0b1000_0000, 0b0100_0000]);
        s.write_all(&msg).unwrap();

        // After the update, the client asks for the next one.
        let next = read_n(&mut s, 10);
        assert_eq!((next[0], next[1]), (3, 1));
        std::thread::sleep(Duration::from_millis(200));
    });

    let mut stream = viewer::connect("127.0.0.1", port).unwrap();
    let info = rfb::handshake(&mut stream, &mut FixedCredentials { username: String::new(), password: String::new() }, Quality::Cellular).unwrap();
    let tuning = info.tuning;
    assert_eq!((info.width, info.height, info.name.as_str()), (4, 2, "test"));

    let shared = Arc::new(Shared::new(4, 2, stream.try_clone().unwrap()));
    let (tx, _rx) = mpsc::channel();
    net::spawn_reader(stream, shared.clone(), tx, tuning, std::time::Duration::ZERO);

    let start = Instant::now();
    loop {
        let have_cursor = shared.cursor.lock().unwrap().is_some();
        let red = shared.fb.lock().unwrap().pixels.iter().all(|&p| p == 0xFF0000);
        if have_cursor && red {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "timed out waiting for update");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(shared.cursor_changed.load(Ordering::Acquire));
    let c = shared.cursor.lock().unwrap().clone().unwrap();
    assert_eq!((c.w, c.h, c.hot_x, c.hot_y), (2, 2, 1, 1));
    assert_eq!(c.pixels, vec![0x00FF00; 4]);
    assert_eq!(c.mask, vec![true, false, false, true]);

    server.join().unwrap();
}
