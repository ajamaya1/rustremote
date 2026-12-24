//! How smooth is VNC on a given link? A server whose screen changes 60 times a
//! second sits behind a link with a set delay and bandwidth. Like real servers,
//! it merges update requests that arrive before it has something to send.
//! Measured at the client: frames per second, the longest freeze, and how old
//! the picture is when it arrives.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use rustremote::session;
use rustremote::tuning::Quality;

struct Link {
    one_way_ms: AtomicU64,
    /// Server to client.
    bytes_per_s: AtomicU64,
}

/// One direction of the link: at most ~128 KB wait in front of the bottleneck,
/// as in a real send buffer; then each piece arrives after the delay.
fn pipe(mut from: TcpStream, mut to: TcpStream, link: Arc<Link>, limited: bool) {
    let (tx, rx) = mpsc::sync_channel::<(Instant, Vec<u8>)>(4096);
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut free_at = Instant::now();
        while let Ok(n @ 1..) = from.read(&mut buf) {
            let now = Instant::now();
            free_at = free_at.max(now);
            if limited {
                free_at += Duration::from_secs_f64(n as f64 / link.bytes_per_s.load(SeqCst) as f64);
                std::thread::sleep(free_at.saturating_duration_since(now + Duration::from_millis(2)));
            }
            if tx.send((free_at + Duration::from_millis(link.one_way_ms.load(SeqCst)), buf[..n].to_vec())).is_err() {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        for (due, data) in rx {
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
            if to.write_all(&data).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
}

fn read_n(s: &mut impl Read, n: usize) -> std::io::Result<Vec<u8>> {
    let mut v = vec![0; n];
    s.read_exact(&mut v)?;
    Ok(v)
}

struct Server {
    /// When each frame was drawn; the frame number is in the first 32 pixels.
    drawn: Mutex<Vec<Instant>>,
    paused: AtomicBool,
    requests: AtomicUsize,
    /// Time it takes to make a picture; its start is sent before that.
    making_ms: AtomicU64,
}

const W: usize = 160;

fn serve(mut s: TcpStream, height: usize, srv: Arc<Server>) -> std::io::Result<()> {
    s.set_nodelay(true)?;
    let _ = socket2::SockRef::from(&s).set_send_buffer_size(64 << 10);
    s.write_all(b"RFB 003.889\n")?;
    read_n(&mut s, 12)?;
    s.write_all(&[1, 1])?;
    read_n(&mut s, 1)?;
    s.write_all(&0u32.to_be_bytes())?;
    read_n(&mut s, 1)?;
    let mut init = vec![0, W as u8, (height >> 8) as u8, height as u8];
    init.extend([32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0, 0, 0, 0, 1, b'x']);
    s.write_all(&init)?;
    let bpp = read_n(&mut s, 20)?[4] as usize / 8;
    let n = read_n(&mut s, 4)?[3] as usize;
    read_n(&mut s, n * 4)?;

    let pending = Arc::new(AtomicBool::new(false));
    let (p2, srv2, mut rd) = (pending.clone(), srv.clone(), s.try_clone()?);
    std::thread::spawn(move || {
        while let Ok(t) = read_n(&mut rd, 1) {
            let rest = match t[0] {
                3 => 9,
                4 => 7,
                5 => 5,
                other => panic!("unexpected client message {other}"),
            };
            if read_n(&mut rd, rest).is_err() {
                break;
            }
            if t[0] == 3 {
                srv2.requests.fetch_add(1, SeqCst);
                p2.store(true, SeqCst);
            }
        }
    });
    let mut next = Instant::now();
    loop {
        next += Duration::from_micros(16_667);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        next = next.max(Instant::now() - Duration::from_millis(17));
        if srv.paused.load(SeqCst) || !pending.swap(false, SeqCst) {
            continue;
        }
        let id = {
            let mut d = srv.drawn.lock().unwrap();
            d.push(Instant::now());
            d.len() - 1
        };
        let mut msg = vec![0u8, 0, 0, 1, 0, 0, 0, 0, 0, W as u8, (height >> 8) as u8, height as u8, 0, 0, 0, 0];
        for i in 0..W * height {
            let on = i < 32 && id >> i & 1 == 1;
            msg.resize(msg.len() + bpp, if on { 0xff } else { 0 });
        }
        let making = Duration::from_millis(srv.making_ms.load(SeqCst));
        s.write_all(&msg[..16])?;
        std::thread::sleep(making);
        s.write_all(&msg[16..])?;
    }
}

#[derive(Debug)]
struct Seen {
    fps: f64,
    longest_gap_ms: u128,
    age_ms: u128,
}

struct Rig {
    link: Arc<Link>,
    srv: Arc<Server>,
    sess: session::Session,
    /// The same socket, to ask the system about it.
    probe: TcpStream,
}

impl Rig {
    fn new(rtt_ms: u64, mbit: f64, height: usize) -> Self {
        let link = Arc::new(Link { one_way_ms: AtomicU64::new(rtt_ms / 2), bytes_per_s: AtomicU64::new((mbit * 125_000.0) as u64) });
        let srv = Arc::new(Server { drawn: Mutex::new(Vec::new()), paused: AtomicBool::new(false), requests: AtomicUsize::new(0), making_ms: AtomicU64::new(0) });
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
        let (up, port) = (server.local_addr().unwrap().port(), proxy.local_addr().unwrap().port());
        let s2 = srv.clone();
        std::thread::spawn(move || serve(server.accept().unwrap().0, height, s2));
        let l2 = link.clone();
        std::thread::spawn(move || {
            let client = proxy.accept().unwrap().0;
            let server = TcpStream::connect(("127.0.0.1", up)).unwrap();
            let _ = (client.set_nodelay(true), server.set_nodelay(true));
            let _ = socket2::SockRef::from(&server).set_recv_buffer_size(64 << 10);
            pipe(client.try_clone().unwrap(), server.try_clone().unwrap(), l2.clone(), false);
            pipe(server, client, l2, true);
        });
        let conn = session::connector("127.0.0.1".into(), port, String::new(), String::new(), Quality::Auto, false, false);
        let (session::Link::Classic(stream), info) = conn().unwrap() else { panic!() };
        let probe = stream.try_clone().unwrap();
        let sess = session::start(stream, info, None).unwrap();
        let rig = Rig { link, srv, sess, probe };
        rig.delay(rtt_ms);
        rig
    }

    fn delay(&self, rtt_ms: u64) {
        self.link.one_way_ms.store(rtt_ms / 2, SeqCst);
        self.sess.shared.simulated_rtt_us.store(rtt_ms * 1000, SeqCst);
    }

    fn frame(&self) -> usize {
        let fb = self.sess.shared.fb.lock().unwrap();
        (0..32).filter(|i| fb.pixels[*i] != 0).map(|i| 1 << i).sum()
    }

    /// Let it settle, then watch the picture.
    fn watch(&self, settle: Duration, how_long: Duration) -> Seen {
        std::thread::sleep(settle);
        let (start, mut last, mut last_at) = (Instant::now(), self.frame(), Instant::now());
        let (mut frames, mut gap, mut ages) = (0u32, Duration::ZERO, Vec::new());
        while start.elapsed() < how_long {
            std::thread::sleep(Duration::from_millis(1));
            let f = self.frame();
            if f != last {
                let now = Instant::now();
                gap = gap.max(now - last_at);
                ages.push((now - self.srv.drawn.lock().unwrap()[f]).as_millis());
                (last, last_at) = (f, now);
                frames += 1;
            }
        }
        gap = gap.max(last_at.elapsed());
        ages.sort();
        Seen { fps: frames as f64 / how_long.as_secs_f64(), longest_gap_ms: gap.as_millis(), age_ms: ages.get(ages.len() / 2).copied().unwrap_or(99_999) }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.sess.shared.close();
    }
}

const S: Duration = Duration::from_secs(1);

/// One test, so that the measurements don't disturb each other.
#[test]
fn stays_smooth_on_every_link() {
    let lan = Rig::new(2, 500.0, 40).watch(S, 3 * S);
    println!("LAN, 2 ms                            {lan:?}");
    let busy = Rig::new(2, 500.0, 40);
    busy.srv.making_ms.store(14, SeqCst);
    let busy = busy.watch(S, 3 * S);
    println!("LAN, server needs 14 ms per picture  {busy:?}");
    let far = Rig::new(150, 50.0, 40);
    let rtt_us = || rustremote::viewer::link_rtt(&far.probe).unwrap().as_micros();
    let seen = far.watch(2 * S, 3 * S);
    println!("150 ms, plenty of bandwidth          {seen:?}");
    // The system's own measurement only sees the hop to the simulated link.
    if cfg!(any(windows, target_os = "macos")) {
        assert!((1..50_000).contains(&rtt_us()), "live round trip: {} us", rtt_us());
    }
    drop(far);
    let far = seen;
    let sat = Rig::new(600, 50.0, 40).watch(3 * S, 3 * S);
    println!("600 ms, plenty of bandwidth          {sat:?}");
    // Every frame takes about 100 ms to send, so 10 a second is the most possible.
    let thin = Rig::new(150, 4.0, 160).watch(4 * S, 5 * S);
    println!("150 ms, frames fill the link         {thin:?}");

    let change = Rig::new(20, 50.0, 40);
    let before = change.watch(S, 2 * S);
    change.delay(250);
    let after = change.watch(2 * S, 3 * S);
    println!("20 ms that becomes 250 ms            {before:?} -> {after:?}");
    change.link.bytes_per_s.store(250_000, SeqCst);
    let slow = change.watch(4 * S, 4 * S);
    println!("... and then only 2 Mbit/s           {slow:?}");

    // Nothing changes on the screen: no stream of requests. Then it wakes up.
    change.srv.paused.store(true, SeqCst);
    std::thread::sleep(3 * S);
    let r = change.srv.requests.load(SeqCst);
    std::thread::sleep(2 * S);
    let idle = change.srv.requests.load(SeqCst) - r;
    change.srv.paused.store(false, SeqCst);
    let woke = change.watch(2 * S, 3 * S);
    println!("idle: {idle} requests in 2 s, then     {woke:?}");

    if std::env::var_os("RR_MEASURE_ONLY").is_some() {
        return;
    }
    assert!(lan.fps > 50.0 && lan.age_ms < 40, "{lan:?}");
    assert!(busy.fps > 50.0 && busy.age_ms < 50, "{busy:?}");
    assert!(far.fps > 22.0 && far.longest_gap_ms < 150 && far.age_ms < 130, "{far:?}");
    assert!(sat.fps > 20.0 && sat.longest_gap_ms < 200 && sat.age_ms < 380, "{sat:?}");
    assert!(thin.fps > 5.5 && thin.longest_gap_ms < 500 && thin.age_ms < 400, "{thin:?}");
    assert!(after.fps > 20.0 && after.longest_gap_ms < 200, "{after:?}");
    assert!(slow.fps > 6.5 && slow.age_ms < 400, "{slow:?}");
    assert!(idle <= 2, "{idle} requests while idle");
    assert!(woke.fps > 6.5, "{woke:?}");
}
