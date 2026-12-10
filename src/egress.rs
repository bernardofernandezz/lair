//! What left this machine since lair started, by where it went: the proof behind "nothing leaves".
//! Every outbound request lair makes passes [`request`] first, which is also where airplane mode
//! (`--offline`, `LAIR_OFFLINE=1`, `/offline`) refuses it.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use anyhow::{Result, bail};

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
    /// Cloud model providers the user brought a key for (see [`crate::cloud`]).
    Cloud,
}

const NAMES: [&str; 6] = ["hub", "web", "peers", "update", "skills", "cloud"];

/// Requests and bytes received, per `Kind`.
static COUNTS: [[AtomicU64; 2]; 6] = [const { [AtomicU64::new(0), AtomicU64::new(0)] }; 6];

/// Airplane mode: every request but the ones to the user's own machines is refused.
static OFFLINE: AtomicBool = AtomicBool::new(false);

/// Cloud requests by host: requests, bytes sent, bytes received. Prompts go out, so what was sent counts here.
static HOSTS: Mutex<BTreeMap<String, [u64; 3]>> = Mutex::new(BTreeMap::new());

pub const OFFLINE_REFUSAL: &str =
    "airplane mode is on, so lair sends nothing off this machine (turn it off with /offline or in Settings)";

/// What airplane mode can't stop, since lair doesn't make those requests itself.
pub const OFFLINE_GAPS: &str = "airplane mode covers lair's own requests; MCP servers and the agent's commands \
reach the network on their own unless the sandbox is strict";

pub fn offline() -> bool {
    OFFLINE.load(Relaxed)
}

pub fn set_offline(on: bool) {
    OFFLINE.store(on, Relaxed);
}

/// Counts one request; call it before sending, so failed requests count too. In airplane mode it refuses
/// instead, except for the user's own machines (tailnet and LAN peers), which stay reachable.
pub fn request(kind: Kind) -> Result<()> {
    if refused(offline(), kind) {
        bail!(OFFLINE_REFUSAL);
    }
    COUNTS[kind as usize][0].fetch_add(1, Relaxed);
    Ok(())
}

fn refused(offline: bool, kind: Kind) -> bool {
    offline && !matches!(kind, Kind::Peers)
}

/// One cloud request to `host` that sent `sent` bytes: refused in airplane mode, else counted under
/// `cloud` and by host.
pub fn cloud(host: &str, sent: usize) -> Result<()> {
    if cfg!(test) {
        return Ok(()); // the fake providers of cloud.rs's tests would show in the UI's tests
    }
    request(Kind::Cloud)?;
    let mut hosts = HOSTS.lock().unwrap();
    let h = hosts.entry(host.to_owned()).or_default();
    h[0] += 1;
    h[1] += sent as u64;
    Ok(())
}

pub fn cloud_received(host: &str, bytes: usize) {
    if cfg!(test) {
        return;
    }
    received(Kind::Cloud, bytes);
    HOSTS.lock().unwrap().entry(host.to_owned()).or_default()[2] += bytes as u64;
}

/// `(host, requests, sent, received)` per cloud host reached.
pub fn hosts() -> Vec<(String, u64, u64, u64)> {
    HOSTS.lock().unwrap().iter().map(|(h, c)| (h.clone(), c[0], c[1], c[2])).collect()
}

pub fn received(kind: Kind, bytes: usize) {
    COUNTS[kind as usize][1].fetch_add(bytes as u64, Relaxed);
}

/// `(name, requests, bytes)` per kind, in `Kind` order.
pub fn tally() -> [(&'static str, u64, u64); 6] {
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
    let (text, left) = sent_badge(tally);
    if offline() { (format!("✈ offline · {text}"), left) } else { (text, left) }
}

fn sent_badge(tally: &[(&str, u64, u64)]) -> (String, bool) {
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

/// Every destination reached so far, for `/privacy`; cloud requests by host, with what was sent.
pub fn breakdown(tally: &[(&str, u64, u64)], hosts: &[(String, u64, u64, u64)]) -> String {
    let mut parts: Vec<String> = tally
        .iter()
        .filter(|t| t.1 > 0 && t.0 != "cloud")
        .map(|&(name, n, bytes)| {
            let name = if name == "peers" { "tailnet peers (your machines)" } else { name };
            format!("{name}: {n} requests, {} received", format_bytes(bytes))
        })
        .collect();
    parts.extend(hosts.iter().map(|(host, n, sent, got)| {
        format!("{host}: {n} requests, {} sent, {} received", format_bytes(*sent), format_bytes(*got))
    }));
    let said = if parts.is_empty() { "nothing has left this machine".into() } else { parts.join(" · ") };
    if offline() { format!("airplane mode on: outbound requests are refused · {said}") } else { said }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_badge_keeps_the_tailnet_local_and_prefers_sizes_past_a_megabyte() {
        let mut t =
            [("hub", 0, 0), ("web", 0, 0), ("peers", 0, 0), ("update", 0, 0), ("skills", 0, 0), ("cloud", 0, 0)];
        assert_eq!(badge(&t), ("⛨ local".into(), false));
        t[2] = ("peers", 9, 4096);
        assert_eq!(badge(&t), ("⛨ local · tailnet".into(), false));
        t[0] = ("hub", 2, 1_288_490_189);
        t[1] = ("web", 3, 40_000);
        assert_eq!(badge(&t), ("↑ hub 1.2 GB · web 3".into(), true));
    }

    #[test]
    fn airplane_mode_refuses_all_but_the_users_own_machines() {
        for kind in [Kind::Hub, Kind::Web, Kind::Update, Kind::Skills, Kind::Cloud] {
            assert!(refused(true, kind) && !refused(false, kind));
        }
        assert!(!refused(true, Kind::Peers));
    }

    #[test]
    fn cloud_hosts_say_what_was_sent() {
        let hosts = [("api.anthropic.com".to_owned(), 2, 3 << 20, 4096)];
        let t = [("cloud", 2, 4096)];
        assert_eq!(breakdown(&t, &hosts), "api.anthropic.com: 2 requests, 3 MB sent, 4 KB received");
    }

    #[test]
    fn loopback_urls_are_not_egress() {
        assert!(is_loopback("http://127.0.0.1:11434") && is_loopback("http://localhost:11434/api/chat"));
        assert!(is_loopback("http://[::1]:8080"));
        assert!(!is_loopback("http://10.0.0.2:11434") && !is_loopback("https://huggingface.co"));
    }
}
