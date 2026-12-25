//! How sync talks to people: the same words on every device.

use super::service::{Attention, Info};

/// The one you sit at. "Devices" are all of them: one may be an iPad.
pub const HERE: &str = if cfg!(target_os = "ios") { "this iPad" } else { "this computer" };
pub const HERE_FIRST: &str = if cfg!(target_os = "ios") { "This iPad" } else { "This computer" };

/// What the person should know, in one or two short sentences.
pub fn words(a: &Attention) -> String {
    match a {
        Attention::RemovedBy(by) => format!("{HERE_FIRST} was removed on \"{by}\". It gets no more changes. Your sessions stay here."),
        Attention::Clock(name, minutes) => format!("The clock of \"{name}\" and the one here are {} apart. Set both to the right time, or an older change may win.", span(minutes * 60)),
        Attention::Quiet(d) => format!("No contact with your other devices for {}.", days(*d)),
        Attention::Newer(n) => format!("{} can't be shown yet. Update {} on {HERE}.", things(*n), crate::NAME),
        Attention::Deleted(n) => format!("{} deleted on another device. You can bring them back below for 30 days.", if *n == 1 { "1 entry was".into() } else { format!("{n} entries were") }),
        Attention::WrongCodes => "A wrong code was typed three times, so it no longer works. If that wasn't you, someone else on your Tailscale network tried.".into(),
        Attention::Problem(p) => p.clone(),
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub fn things(n: usize) -> String {
    if n == 1 { "1 entry".into() } else { format!("{n} entries") }
}
pub fn days(n: u64) -> String {
    if n == 1 { "1 day".into() } else { format!("{n} days") }
}
/// A detail in front of more text.
pub fn lead(detail: &str) -> String {
    if detail.is_empty() { String::new() } else { format!("{detail}, ") }
}

fn span(seconds: u64) -> String {
    let some = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match seconds {
        0..3600 => some((seconds / 60).max(1), "minute"),
        3600..86400 => some(seconds / 3600, "hour"),
        _ => some(seconds / 86400, "day"),
    }
}

/// Both in milliseconds since 1970.
pub fn ago(when: u64, now: u64) -> String {
    match when {
        // From before the device joined: nobody knows how old it is.
        0..=1_000_000 => "earlier".into(),
        _ if now.saturating_sub(when) < 60_000 => "just now".into(),
        _ => format!("{} ago", span((now - when) / 1000)),
    }
}

/// When this one last heard from it.
pub fn contact(d: &Info, now: u64) -> String {
    match d.last {
        _ if d.this => HERE.into(),
        0 => "no contact yet".into(),
        t => format!("last contact {}", ago(t, now)),
    }
}

/// Days since 1970 as 2026-12-24.
pub fn date(day: u64) -> String {
    crate::audit::format_time(day * 86400)[..10].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_in_words() {
        let now = 1_800_000_000_000;
        assert_eq!(ago(now - 5_000, now), "just now");
        assert_eq!(ago(now + 5_000_000, now), "just now", "a clock that is ahead");
        assert_eq!(ago(now - 60_000, now), "1 minute ago");
        assert_eq!(ago(now - 7_300_000, now), "2 hours ago");
        assert_eq!(ago(now - 3 * 86_400_000, now), "3 days ago");
        assert_eq!(ago(1, now), "earlier");
        assert_eq!(date(20_811), "2026-12-24");
    }

    #[test]
    fn every_warning_is_short() {
        for a in [Attention::RemovedBy("A".into()), Attention::Clock("A".into(), 90), Attention::Quiet(1), Attention::Newer(2), Attention::Deleted(1), Attention::WrongCodes, Attention::Problem("P".into())] {
            let w = words(&a);
            assert!(w.ends_with(['.', 'P']) && w.len() < 200, "{w}");
        }
    }
}
