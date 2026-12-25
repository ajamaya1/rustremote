//! The computers one of the owner's computers sees on Tailscale, for an iPad:
//! apps there can't ask Tailscale themselves.
//!
//! This is information and nothing more. It never gets into the vault, the
//! shelf or any file, each list replaces the one before, and it never decides
//! which saved login is used: the computers are not marked as the user's own.

use std::net::IpAddr;
use std::time::Duration;

use super::service::tailscale;
use super::{In, Out};
use crate::tailnet::{self, Computer, Facts, MAX_COMPUTERS};

/// The longest list that is accepted.
pub const MAX: usize = 1 << 20;
const MAX_TEXT: usize = 255;
const MAX_IPS: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    /// `mine` is always false, and `known_as` has addresses only.
    pub computers: Vec<Computer>,
    /// The device that saw them.
    pub from: String,
    /// When, by this device's clock, in milliseconds since 1970.
    pub seen: u64,
}

/// `age`: how long ago Tailscale was asked. An age and not a time, because
/// the clocks may disagree.
pub(crate) fn pack(computers: &[Facts], age: Duration) -> Vec<u8> {
    let text = |t: &str| {
        let end = (0..=t.len().min(MAX_TEXT)).rev().find(|n| t.is_char_boundary(*n)).unwrap_or(0);
        t[..end].to_string()
    };
    let mut o = Out::default();
    o.u64(age.as_millis() as u64).list(computers.iter().take(MAX_COMPUTERS), |o, c| {
        o.bytes(text(&c.host_name).as_bytes()).bytes(text(&c.dns_name).as_bytes()).bytes(text(&c.os).as_bytes()).u8(c.online.into());
        o.list(c.ips.iter().take(MAX_IPS), |o, ip| {
            o.bytes(ip.to_string().as_bytes());
        });
    });
    o.0
}

pub(crate) fn unpack(b: &[u8], now: u64, from: String) -> Option<Network> {
    let mut i = In(b);
    let age = i.u64()?;
    let facts = i.list(MAX_COMPUTERS, |i| {
        let (host_name, dns_name, os, online) = (i.text(MAX_TEXT)?, i.text(MAX_TEXT)?, i.text(MAX_TEXT)?, i.flag()?);
        let ips = i.list(MAX_IPS, |i| i.text(64)?.parse::<IpAddr>().ok())?;
        Some(Facts { host_name, dns_name, os, ips: ips.into_iter().filter(|a| tailscale(*a)).collect(), online, mine: false })
    })?;
    i.end()?;
    let mut computers = tailnet::computers(facts);
    computers.iter_mut().for_each(|c| c.known_as.retain(|k| k.parse::<IpAddr>().is_ok()));
    Some(Network { computers, from, seen: now.saturating_sub(age) })
}
