use super::*;

/// Several computers often share a name ("ubuntu", "localhost").
#[test]
#[ignore = "defect: computers with the same name change places at every refresh (tailscale.rs reads peers into a HashMap, tailnet::computers only sorts by online and name)"]
fn computers_with_the_same_name_keep_their_order_between_refreshes() {
    let peers: serde_json::Map<_, _> = (1..=8)
        .map(|n| (format!("k{n}"), serde_json::json!({"HostName": "ubuntu", "OS": "linux", "Online": true, "TailscaleIPs": [format!("100.64.0.{n}")]})))
        .collect();
    let json = serde_json::json!({"BackendState": "Running", "Self": {"UserID": 1}, "Peer": peers}).to_string();
    let first = parse(json.as_bytes());
    for _ in 0..20 {
        assert_eq!(parse(json.as_bytes()), first);
    }
}

#[test]
fn an_answer_from_a_newer_tailscale_still_lists_computers() {
    let json = br#"{"Version":"9","BackendState":"Running","Health":[],"Self":{"UserID":1,"New":{}},
        "Peer":{"a":{"HostName":"box","OS":"linux","TailscaleIPs":["100.64.0.2"],"Online":true,"UserID":1,"Later":[1]}}}"#;
    let Some(State::On(d)) = parse(json) else { panic!("not understood") };
    assert_eq!((d.len(), d[0].name.as_str(), d[0].mine), (1, "box", true));
}

/// Without a user of its own nothing can be told apart, so no saved login is used.
#[test]
fn without_knowing_who_is_signed_in_no_computer_gets_a_saved_login() {
    let json = br#"{"BackendState":"Running","Peer":{"a":{"HostName":"box","OS":"linux","TailscaleIPs":["100.64.0.2"],"Online":true}}}"#;
    let Some(State::On(d)) = parse(json) else { panic!("not understood") };
    let s = Session { host: "100.64.0.2".into(), protocol: Protocol::Ssh, ..Session::default() };
    assert!(!d[0].mine && d[0].saved(std::slice::from_ref(&s)).is_none());
}
