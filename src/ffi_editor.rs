//! What the iPad's session editor and its commands ask the core. One call,
//! told what to do, so that the words and keys are the desktop's own.

use super::*;
use crate::mac_keys::{parse_key_name, MAC_MENU};
use crate::store::RdpNetwork;
use crate::tuning::Quality;

/// `{"do": ...}`:
/// - `words`: the Mac commands, the choices of speed and network, and whether
///   the organization's rules turn the clipboard off.
/// - `key` with `name`: the keysym of a key typed for a custom shortcut, or 0.
/// - `address` with `text` and `port`: `{"host", "port"}` as typed in Quick
///   connect, or null.
/// - `duplicate` with `id`: copies a session with every setting and its saved
///   password and key. Gives back `{"id": ...}`.
///
/// # Safety
/// The text is readable during the call.
#[no_mangle]
pub unsafe extern "C" fn rr_editor(json: RrStr) -> RrReply {
    reply(|| {
        let (ask, id) = parse(&text(json)?)?;
        match ask["do"].as_str().unwrap_or_default() {
            "words" => words(),
            "key" => Ok(parse_key_name(ask["name"].as_str().unwrap_or_default()).unwrap_or(0).into()),
            "address" => Ok(address(ask["text"].as_str().unwrap_or_default(), number(&ask, "port") as u16)),
            "duplicate" => duplicate(&id),
            _ => Err(Fail(RR_ERROR, "Unknown request.".into())),
        }
    })
}

fn words() -> Answer {
    let commands: Vec<Value> = MAC_MENU
        .iter()
        .map(|(group, items)| {
            let items: Vec<Value> = items.iter().map(|c| json!({ "label": c.label, "keys": c.keys, "mods": c.mods, "key": c.key })).collect();
            json!({ "group": group, "items": items })
        })
        .collect();
    let choice = |value: serde_json::Result<Value>, label: &str| -> Result<Value, Fail> { Ok(json!({ "value": value.map_err(anyhow::Error::from)?, "label": label })) };
    let qualities = Quality::ALL.iter().map(|q| choice(serde_json::to_value(q), q.label())).collect::<Result<Vec<_>, _>>()?;
    let networks = RdpNetwork::ALL.iter().map(|n| choice(serde_json::to_value(n), n.label())).collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "commands": commands, "qualities": qualities, "networks": networks, "no_clipboard": policy::get().no_clipboard }))
}

/// "host", "host:port" or "[v6 address]:port". A bare IPv6 address has no port.
fn address(typed: &str, default: u16) -> Value {
    let typed = typed.trim();
    if typed.is_empty() || typed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Value::Null;
    }
    let port = |p: &str| p.parse::<u16>().ok().filter(|p| *p != 0);
    if let Some((host, rest)) = typed.strip_prefix('[').and_then(|t| t.split_once(']')) {
        let with = rest.strip_prefix(':').and_then(port);
        if rest.is_empty() || with.is_some() {
            return json!({ "host": host, "port": with.unwrap_or(default) });
        }
    }
    match typed.rsplit_once(':').and_then(|(h, p)| Some((h, port(p)?))) {
        Some((h, p)) if !h.contains(':') => json!({ "host": h, "port": p }),
        _ => json!({ "host": typed, "port": default }),
    }
}

/// "Office (copy)", then "Office (copy) 2", as on the computers.
fn duplicate(id: &str) -> Answer {
    let copy = change(|st| {
        let mut s = st.sessions.iter().find(|s| s.id == id).cloned().ok_or_else(|| anyhow!("That session is gone."))?;
        let want = format!("{} (copy)", s.name);
        let free = |n: &String| !st.sessions.iter().any(|t| t.name.eq_ignore_ascii_case(n));
        s.name = (1..).map(|n| if n == 1 { want.clone() } else { format!("{want} {n}") }).find(free).unwrap_or_default();
        s.id = store::new_id();
        let new = s.id.clone();
        st.sessions.push(s);
        Ok(new)
    })?;
    for (from, to) in [(secrets::session_key(id), secrets::session_key(&copy)), (secrets::session_ssh_key(id), secrets::session_ssh_key(&copy))] {
        if let Some(secret) = secrets::get(&from).map(Zeroizing::new) {
            secrets::set(&to, &secret).map_err(|e| Fail(RR_ERROR, format!("The copy has no saved password: {e:#}")))?;
        }
    }
    Ok(json!({ "id": copy }))
}
