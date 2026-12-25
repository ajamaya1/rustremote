//! The iPad's side, against a pretend computer with a vault of its own.

use std::sync::atomic::{AtomicU16, AtomicUsize};

use super::super::tests::{home, ok, s, take, FAST, MASTER, NONE};
use super::*;
use crate::sync::service::Around;
use crate::tailnet::Facts;

pub(super) static PORT: AtomicU16 = AtomicU16::new(0);

struct Computer(Mutex<Vault>);

impl Host for Computer {
    fn vault(&self, f: Look) -> Option<anyhow::Result<()>> {
        Some(lock(&self.0).sync(f))
    }
    fn write(&self, path: &Path, data: &[u8]) -> anyhow::Result<()> {
        crate::winsec::write_private(path, data)
    }
    fn protect(&self, _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    fn unprotect(&self, _: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        None
    }
    fn around(&self) -> Around {
        let lab = Facts { host_name: "lab".into(), os: "macOS".into(), ips: vec!["100.64.0.9".parse().unwrap()], online: true, ..Default::default() };
        Around { addresses: vec!["127.0.0.1".parse().unwrap()], computers: Some(vec![lab]) }
    }
    fn allowed(&self, ip: IpAddr) -> bool {
        ip.is_loopback()
    }
    fn port(&self) -> u16 {
        PORT.load(Ordering::Relaxed)
    }
    fn changed(&self) {}
    fn log(&self, _: &str, _: &str) {}
}

extern "C" fn count(n: *mut c_void, what: i32) {
    assert_eq!(what, RR_WAKE_STATE);
    unsafe { &*n.cast::<AtomicUsize>() }.fetch_add(1, Ordering::SeqCst);
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(40);
    while !f() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn an_ipad_joins_a_computer_and_shares_with_it() {
    let h = home();
    static WOKEN: AtomicUsize = AtomicUsize::new(0);
    let context = (&raw const WOKEN).cast_mut().cast::<c_void>();
    PORT.store(std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port(), Ordering::Relaxed);

    assert_eq!(take(rr_sync_start(count, context)).0, RR_LOCKED);
    create(MASTER, FAST).unwrap();
    assert_eq!(take(unsafe { rr_sync_join(s("127.0.0.1"), s("12345678"), s("iPad")) }).0, RR_ERROR, "not started");
    ok(rr_sync_start(count, context));

    // The computer has a session with a password, and shows a code.
    let dir = h.1.join("computer");
    let mut v = Vault::create(&dir, "another fine password", FAST, false).unwrap();
    let mut st = v.store().clone();
    st.sessions.push(Session { id: "00000000000000a1".into(), name: "Lab".into(), host: "lab.example".into(), ..Default::default() });
    v.save_store(st).unwrap();
    v.save_secret(&secrets::session_key("00000000000000a1"), Some("pw")).unwrap();
    let computer = Arc::new(Computer(Mutex::new(v)));
    let hub = Service::open(&dir, computer.clone());
    hub.turn_on("Office").unwrap();
    wait("it listens", || hub.status().reachable);
    let code = hub.invite().unwrap();
    assert!(take(unsafe { rr_sync_join(s("lab"), s(&code), s("iPad")) }).1.contains("Tailscale address"));
    ok(unsafe { rr_sync_join(s("127.0.0.1"), s(&code), s("iPad")) });

    let sessions = || ok(rr_sessions())["sessions"].clone();
    let tend = || {
        if hub.needs_update() {
            hub.update().unwrap().unwrap();
        }
    };
    wait("the session came over", || {
        tend();
        sessions()[0]["host"] == "lab.example"
    });
    assert_eq!(sessions()[0]["has_password"], true);
    wait("the app was told", || WOKEN.load(Ordering::SeqCst) > 0);
    let state = ok(rr_sync_state());
    assert!(state["on"] == true && state["ready"] == true && state["warning"].is_null(), "{state}");
    assert_eq!(state["devices"].as_array().unwrap().iter().map(|d| d["name"].as_str().unwrap()).collect::<Vec<_>>(), ["iPad", "Office"]);
    wait("what the computer sees", || ok(rr_sync_network())["computers"][0]["host"] == "100.64.0.9");

    // Deleted here: gone there. And back again.
    let there = || lock(&computer.0).store().sessions.len();
    ok(unsafe { rr_session_delete(s("00000000000000a1")) });
    wait("deleted there too", || {
        tend();
        there() == 0
    });
    let gone = ok(rr_sync_deleted());
    assert_eq!(gone[0]["name"], "Lab");
    assert!(gone[0]["about"].as_str().unwrap().contains("on iPad, 30 days left"), "{gone}");
    ok(unsafe { rr_sync_bring_back(s(gone[0]["version"].as_str().unwrap())) });
    wait("back on both", || {
        tend();
        there() == 1 && sessions()[0]["has_password"] == true
    });

    // Locking ends it, with the callback.
    rr_vault_lock();
    let n = WOKEN.load(Ordering::SeqCst);
    assert!(lock(&SYNC).is_none());
    for r in [rr_sync_state(), rr_sync_deleted(), rr_sync_network(), rr_sync_off()] {
        assert_eq!(take(r).0, RR_LOCKED);
    }
    ok(unsafe { rr_vault_open(s(MASTER), NONE) });
    ok(rr_sync_start(count, context));
    wait("ready again", || ok(rr_sync_state())["ready"] == true);
    assert_eq!((ok(rr_sync_state())["devices"].as_array().unwrap().len(), WOKEN.load(Ordering::SeqCst)), (2, n));

    // Removed there, it says so here.
    let me = hub.status().devices.iter().find(|d| !d.this).unwrap().id;
    hub.remove(me).unwrap();
    rr_sync_now();
    wait("it hears that it is out", || {
        rr_sync_now();
        ok(rr_sync_state())["removed"] == true
    });
    assert!(ok(rr_sync_state())["warning"].as_str().unwrap().contains("Your sessions stay here"));
    ok(rr_sync_start_over());
    assert_eq!((ok(rr_sync_state())["on"].clone(), sessions().as_array().unwrap().len()), (false.into(), 1));
    assert_eq!(take(unsafe { rr_sync_remove(s("nonsense")) }).0, RR_ERROR);
    rr_sync_dismiss();
    rr_sync_stop();
}
