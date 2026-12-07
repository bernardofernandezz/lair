//! What left this machine since lair started, by where it went: the proof behind "nothing leaves".

use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::tui::theme::format_bytes;

#[derive(Clone, Copy)]
pub enum Kind {
    /// Hugging Face: search, file listings and model downloads.
    Hub,
    /// The agent's web_search and fetch_url, and downloads from other sites.
    Web,
    /// The user's own machines on the tailnet.
    Peers,
    Update,
    Skills,
}

const NAMES: [&str; 5] = ["hub", "web", "peers", "update", "skills"];

/// Requests and bytes received, per `Kind`.
static COUNTS: [[AtomicU64; 2]; 5] = [const { [AtomicU64::new(0), AtomicU64::new(0)] }; 5];

/// Counts one request; call it before sending, so failed requests count too.
pub fn request(kind: Kind) {
    COUNTS[kind as usize][0].fetch_add(1, Relaxed);
}

pub fn received(kind: Kind, bytes: usize) {
    COUNTS[kind as usize][1].fetch_add(bytes as u64, Relaxed);
}

/// `(name, requests, bytes)` per kind, in `Kind` order.
pub fn tally() -> [(&'static str, u64, u64); 5] {
    std::array::from_fn(|i| (NAMES[i], COUNTS[i][0].load(Relaxed), COUNTS[i][1].load(Relaxed)))
}

/// Whether `url` points at this machine, which is not egress.
pub fn is_loopback(url: &str) -> bool {
    let url = reqwest::Url::parse(url);
    let host = url.as_ref().ok().and_then(|u| u.host_str()).map(|h| h.trim_matches(['[', ']']));
    host.is_some_and(|h| h.eq_ignore_ascii_case("localhost") || h.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
}

/// The footer's badge, and whether anything left for beyond the user's own machines:
/// `⛨ local`, `⛨ local · tailnet`, or e.g. `↑ hub 1.2 GB · web 3`.
/// Sizes stand in for counts once they pass a megabyte, which is when they say more.
pub fn badge(tally: &[(&str, u64, u64)]) -> (String, bool) {
    let parts: Vec<String> = tally
        .iter()
        .filter(|&&(name, n, _)| name != "peers" && n > 0)
        .map(
            |&(name, n, bytes)| {
                if bytes >= 1 << 20 { format!("{name} {}", format_bytes(bytes)) } else { format!("{name} {n}") }
            },
        )
        .collect();
    if !parts.is_empty() {
        (format!("↑ {}", parts.join(" · ")), true)
    } else if tally.iter().any(|&(name, n, _)| name == "peers" && n > 0) {
        ("⛨ local · tailnet".into(), false)
    } else {
        ("⛨ local".into(), false)
    }
}

/// Every destination reached so far, for `/privacy`.
pub fn breakdown(tally: &[(&str, u64, u64)]) -> String {
    let parts: Vec<String> = tally
        .iter()
        .filter(|t| t.1 > 0)
        .map(|&(name, n, bytes)| {
            let name = if name == "peers" { "tailnet peers (your machines)" } else { name };
            format!("{name}: {n} requests, {} received", format_bytes(bytes))
        })
        .collect();
    if parts.is_empty() { "nothing has left this machine".into() } else { parts.join(" · ") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_keeps_the_tailnet_local_and_prefers_sizes_past_a_megabyte() {
        let mut t = [("hub", 0, 0), ("web", 0, 0), ("peers", 0, 0), ("update", 0, 0), ("skills", 0, 0)];
        assert_eq!(badge(&t), ("⛨ local".into(), false));
        t[2] = ("peers", 9, 4096);
        assert_eq!(badge(&t), ("⛨ local · tailnet".into(), false));
        t[0] = ("hub", 2, 1_288_490_189);
        t[1] = ("web", 3, 40_000);
        assert_eq!(badge(&t), ("↑ hub 1.2 GB · web 3".into(), true));
    }

    #[test]
    fn loopback_urls_are_not_egress() {
        assert!(is_loopback("http://127.0.0.1:11434") && is_loopback("http://localhost:11434/api/chat"));
        assert!(is_loopback("http://[::1]:8080"));
        assert!(!is_loopback("http://10.0.0.2:11434") && !is_loopback("https://huggingface.co"));
    }
}
