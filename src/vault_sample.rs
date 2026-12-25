//! What is in the sample vaults and exports in tests/data, for the tests of the
//! library and of the app.

use crate::secrets::{credential_key, session_key};
use crate::store::{Protocol, RdpNetwork};
use crate::vault::Vault;

/// Everything in the sample files is here.
pub(crate) fn check_sample(v: &Vault) {
    let store = v.store();
    let by = |n: u8| store.sessions.iter().find(|s| s.id == format!("00000000000000a{n}")).unwrap();
    assert_eq!(store.sessions.len(), 4);
    let mac = by(1);
    assert_eq!((mac.name.as_str(), mac.group.as_str(), mac.protocol, mac.port), ("Studio 東京", "مكتب", Protocol::Vnc, 5900));
    assert_eq!((mac.host.as_str(), mac.username.as_str(), mac.vnc.live, mac.vnc.view_only), ("studio.example", "sam", false, true));
    assert_eq!(v.get_secret(&session_key(&mac.id)).as_deref(), Some("made-up-mac-password"));
    let pc = by(2);
    assert_eq!((pc.protocol, pc.port, pc.credential_id.as_deref()), (Protocol::Rdp, 3390, Some("00000000000000c1")));
    assert!(pc.rdp.network == RdpNetwork::Cellular && pc.rdp.strict_cert && pc.rdp.gateway == "gateway.example");
    let sh = by(3);
    assert_eq!((sh.protocol, sh.notes.as_str(), sh.ssh.forwards.as_str()), (Protocol::Ssh, "line one\nline two", "L 8080:localhost:80"));
    assert_eq!(sh.ssh.tmux_session, "main");
    assert_eq!(v.get_secret(&session_key(&sh.id)).as_deref(), Some("made-up-box-password"));
    let cloud = by(4);
    assert!(cloud.protocol == Protocol::CloudPc && cloud.cloud.stay_signed_in);
    let c = store.credential("00000000000000c1").unwrap();
    assert_eq!((c.name.as_str(), c.username.as_str(), c.domain.as_str()), ("Lab admin", "admin", "EXAMPLE"));
    assert_eq!(v.get_secret(&credential_key(&c.id)).as_deref(), Some("made-up-admin-password"));
}
