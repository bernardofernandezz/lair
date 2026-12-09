//! Other lair nodes on the same local network, for people without Tailscale. They are found with mDNS
//! (`_lair._tcp`) and used only once paired: `lair pair` on one node shows a short one-time code,
//! `lair pair <code> <node>` on the other sends it, and both keep one long random secret that their
//! requests then carry as a bearer token. Finding a node never makes it trusted.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::util::constant_time_eq;

const SERVICE: &str = "_lair._tcp.local.";
/// How long a pairing code can be entered, and how many guesses burn it.
pub const CODE_TTL: Duration = Duration::from_secs(300);
const CODE_TRIES: u32 = 5;
/// Wrong guesses across all codes before redeeming stops for `LOCKOUT`: a new code resets a code's own
/// tries, so this is what bounds guessing when codes keep being issued.
const MAX_FAILURES: u32 = 20;
const LOCKOUT: Duration = Duration::from_secs(600);

/// A pairing code waiting to be entered on the other node.
struct Code {
    digits: String,
    at: Instant,
    tries: u32,
}

/// The one pairing code this node shows at a time, and the wrong guesses made against any code.
#[derive(Default)]
pub struct Codes(Mutex<CodeState>);

#[derive(Default)]
struct CodeState {
    code: Option<Code>,
    failures: u32,
    locked_until: Option<Instant>,
}

impl Codes {
    /// A new six-digit code, replacing any earlier one.
    pub fn issue(&self) -> Result<String> {
        let digits = format!("{:06}", getrandom::u64().context("no randomness from the system")? % 1_000_000);
        self.0.lock().unwrap().code = Some(Code { digits: digits.clone(), at: Instant::now(), tries: 0 });
        Ok(digits)
    }

    /// Whether `guess` is the current code. A right guess uses it up; so do time and too many wrong ones.
    /// After `MAX_FAILURES` wrong guesses overall, every guess fails for `LOCKOUT`.
    pub fn redeem(&self, guess: &str) -> bool {
        let mut st = self.0.lock().unwrap();
        if st.locked_until.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        let Some(code) = st.code.as_mut() else {
            return false;
        };
        code.tries += 1;
        let fresh = code.at.elapsed() < CODE_TTL;
        let ok = fresh && constant_time_eq(guess.as_bytes(), code.digits.as_bytes());
        if ok || !fresh || code.tries >= CODE_TRIES {
            st.code = None;
        }
        if ok {
            st.failures = 0;
        } else if fresh {
            st.failures += 1;
            if st.failures >= MAX_FAILURES {
                (st.failures, st.locked_until, st.code) = (0, Some(Instant::now() + LOCKOUT), None);
                eprintln!("too many wrong pairing codes; pairing is locked for {} minutes", LOCKOUT.as_secs() / 60);
            }
        }
        ok
    }
}

/// A node paired with this one: where it was paired, and the secret both send each other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Paired {
    pub name: String,
    /// `host:port` it was reached at when paired.
    pub addr: String,
    pub secret: String,
}

/// The paired nodes, kept in `<data>/paired.json`.
pub struct Pairs {
    path: PathBuf,
    list: RwLock<Vec<Paired>>,
}

impl Pairs {
    /// What `path` holds; nothing when it is missing, or unreadable (with a warning).
    pub fn load(path: PathBuf) -> Self {
        let list = match std::fs::read(&path) {
            Ok(raw) => serde_json::from_slice(&raw).unwrap_or_else(|e| {
                eprintln!("warning: ignoring {}: {e}", path.display());
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Self { path, list: RwLock::new(list) }
    }

    pub fn list(&self) -> Vec<Paired> {
        self.list.read().unwrap().clone()
    }

    /// Keeps `p`, replacing an earlier pairing with the same node.
    pub fn add(&self, p: Paired) -> Result<()> {
        let mut list = self.list.write().unwrap();
        list.retain(|q| q.name != p.name);
        list.push(p);
        self.save(&list)
    }

    /// Forgets `name`; `false` when it wasn't paired.
    pub fn remove(&self, name: &str) -> Result<bool> {
        let mut list = self.list.write().unwrap();
        let before = list.len();
        list.retain(|q| q.name != name);
        if list.len() == before {
            return Ok(false);
        }
        self.save(&list)?;
        Ok(true)
    }

    /// Whether `bearer` is the secret of the node paired at `from`. A secret is only good from the address
    /// it was paired at, so one that leaks can't be used from elsewhere. Every secret is compared, so the
    /// time taken says nothing about which one came close.
    pub fn trusts(&self, bearer: &str, from: IpAddr) -> bool {
        self.list.read().unwrap().iter().fold(false, |ok, p| {
            let here = p.addr.parse::<SocketAddr>().is_ok_and(|a| a.ip().to_canonical() == from.to_canonical());
            (constant_time_eq(bearer.as_bytes(), p.secret.as_bytes()) & here) | ok
        })
    }

    /// Readable by this user only: the file holds the secrets.
    fn save(&self, list: &[Paired]) -> Result<()> {
        let tmp = self.path.with_extension("tmp");
        // A stale tmp file from a crash would keep its own, possibly wider, mode.
        let _ = std::fs::remove_file(&tmp);
        let mut file = std::fs::OpenOptions::new();
        file.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
        file.open(&tmp)
            .and_then(|mut f| f.write_all(&serde_json::to_vec_pretty(list)?))
            .and_then(|()| std::fs::rename(&tmp, &self.path))
            .with_context(|| format!("saving {}", self.path.display()))
    }
}

/// 32 random bytes as hex: the secret two paired nodes share.
pub fn secret() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).context("no randomness from the system")?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Whether `s` is shaped like [`secret`]'s output; what another node sends is checked before it is kept.
pub fn is_secret(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A node name another node gave: up to 64 characters, no `@` (it splits `model@node`), no control characters.
pub fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.contains('@') || name.chars().any(char::is_control) {
        bail!("{name:?} is not a usable node name");
    }
    Ok(name.to_owned())
}

/// This node announced on the local network, and the lair nodes seen there: name → `ip:port`.
pub struct Lan {
    _daemon: mdns_sd::ServiceDaemon,
    seen: Arc<RwLock<HashMap<String, String>>>,
}

impl Lan {
    // shortcut: announced under the name it had at start; a renamed node shows on the LAN after a restart.
    pub fn start(name: &str, port: u16) -> Result<Self> {
        let daemon = mdns_sd::ServiceDaemon::new()?;
        let label: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        // A host name of its own, so the machine's `<host>.local` records are left alone.
        let host = format!("lair-{label}.local.");
        let txt = [("v", env!("CARGO_PKG_VERSION"))];
        let info = mdns_sd::ServiceInfo::new(SERVICE, name, &host, "", port, &txt[..])?.enable_addr_auto();
        daemon.register(info)?;
        let events = daemon.browse(SERVICE)?;
        let seen = Arc::new(RwLock::new(HashMap::new()));
        let map = seen.clone();
        std::thread::spawn(move || {
            while let Ok(event) = events.recv() {
                match event {
                    mdns_sd::ServiceEvent::ServiceResolved(s) => {
                        if let Some((name, addr)) = entry(s.get_fullname(), &s.get_addresses_v4(), s.get_port()) {
                            map.write().unwrap().insert(name, addr);
                        }
                    }
                    mdns_sd::ServiceEvent::ServiceRemoved(_, full) => {
                        map.write().unwrap().remove(&mdns_sd::instance_name_unescaped(&full));
                    }
                    _ => {}
                }
            }
        });
        Ok(Self { _daemon: daemon, seen })
    }

    /// Where `name` was last seen on the LAN.
    pub fn seen(&self, name: &str) -> Option<String> {
        self.seen.read().unwrap().get(name).cloned()
    }

    /// Every node seen on the LAN: name → `ip:port`.
    pub fn all(&self) -> HashMap<String, String> {
        self.seen.read().unwrap().clone()
    }
}

/// The node name and `ip:port` a resolved `_lair._tcp` service gives, if it has an IPv4 address.
fn entry(fullname: &str, v4: &HashSet<Ipv4Addr>, port: u16) -> Option<(String, String)> {
    // shortcut: a guess by range when a node answers with several addresses, and never IPv6; probe each if
    // that bites. Home-LAN ranges first, then other private ones (Docker's bridges are in 172.16/12), loopback last.
    let rank = |ip: &Ipv4Addr| match ip.octets() {
        [192, 168, ..] => 0,
        [10, ..] => 1,
        _ if ip.is_private() => 2,
        _ if ip.is_loopback() => 4,
        _ => 3,
    };
    let ip = v4.iter().min_by_key(|ip| (rank(ip), **ip))?;
    if !fullname.ends_with(SERVICE) || port == 0 {
        return None;
    }
    let name = check_name(&mdns_sd::instance_name_unescaped(fullname)).ok()?;
    Some((name, format!("{ip}:{port}")))
}

/// `lair pair`: shows a code, pairs with the node that showed one, or forgets a node, through the
/// running `lair serve` at `server`.
pub async fn cli(server: &str, code: Option<String>, node: Option<String>, forget: Option<String>) -> Result<()> {
    let http = crate::net::client();
    let base = format!("{}/lair/v1/pair", server.trim_end_matches('/'));
    let req = match (&forget, &code, &node) {
        (Some(name), ..) => http.delete(format!("{base}/{name}")),
        (None, Some(code), Some(node)) => http.post(&base).json(&json!({ "code": code, "node": node })),
        _ => http.post(format!("{base}/code")).json(&json!({})),
    };
    let req = match std::env::var("LAIR_TOKEN") {
        Ok(t) if !t.is_empty() => req.bearer_auth(t),
        _ => req,
    };
    let resp = req.send().await.with_context(|| format!("is `lair serve` running at {server}?"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("{server} answered {status}: {}", resp.text().await.unwrap_or_default());
    }
    if let Some(name) = forget {
        println!("forgot {name}; it can't use this node any more");
        return Ok(());
    }
    let v: Value = resp.json().await?;
    match code {
        Some(_) => println!("paired with {0}; its models show up as model@{0}", v["name"].as_str().unwrap_or_default()),
        None => {
            let (code, name) = (v["code"].as_str().unwrap_or_default(), v["name"].as_str().unwrap_or_default());
            println!("pairing code {code} (one use, for 5 minutes)");
            println!("on the other machine, run: lair pair {code} {name}");
            println!("(or name this one by its address, as host:port, if it isn't started with --lan)");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_works_once_and_not_after_too_many_guesses_or_too_long() {
        let codes = Codes::default();
        assert!(!codes.redeem("000000"), "no code shown yet");
        let code = codes.issue().unwrap();
        assert_eq!(code.len(), 6);
        assert!(codes.redeem(&code));
        assert!(!codes.redeem(&code), "used up");

        let code = codes.issue().unwrap();
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for _ in 0..CODE_TRIES - 1 {
            assert!(!codes.redeem(wrong));
        }
        assert!(!codes.redeem(wrong));
        assert!(!codes.redeem(&code), "burned by the guesses");

        let code = codes.issue().unwrap();
        codes.0.lock().unwrap().code.as_mut().unwrap().at = Instant::now().checked_sub(CODE_TTL).unwrap();
        assert!(!codes.redeem(&code), "expired");
        assert!(codes.0.lock().unwrap().code.is_none(), "and gone");

        let first = codes.issue().unwrap();
        let second = codes.issue().unwrap();
        assert!(first == second || !codes.redeem(&first), "a new code replaces the old one");
    }

    #[test]
    fn fresh_codes_dont_buy_endless_guesses() {
        let codes = Codes::default();
        for _ in 0..MAX_FAILURES {
            let code = codes.issue().unwrap();
            assert!(!codes.redeem(if code == "000000" { "000001" } else { "000000" }));
        }
        assert!(codes.0.lock().unwrap().locked_until.is_some(), "locked after {MAX_FAILURES} misses");
        let code = codes.issue().unwrap();
        assert!(!codes.redeem(&code), "even the right code fails while locked");
        codes.0.lock().unwrap().locked_until = Some(Instant::now());
        let code = codes.issue().unwrap();
        assert!(codes.redeem(&code), "and works again after the lockout");
    }

    #[test]
    fn only_a_paired_secret_is_trusted_and_it_survives_a_restart() {
        let path = std::env::temp_dir().join(format!("lair-paired-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let pairs = Pairs::load(path.clone());
        let s = secret().unwrap();
        assert!(is_secret(&s) && s != secret().unwrap());
        let desk: IpAddr = "192.168.1.20".parse().unwrap();
        assert!(!pairs.trusts(&s, desk));
        pairs.add(Paired { name: "desk".into(), addr: "192.168.1.20:8080".into(), secret: s.clone() }).unwrap();
        assert!(pairs.trusts(&s, desk));
        assert!(pairs.trusts(&s, "::ffff:192.168.1.20".parse().unwrap()), "IPv4-mapped is the same host");
        assert!(!pairs.trusts(&s, "192.168.1.66".parse().unwrap()), "not from another address");
        assert!(!pairs.trusts("", desk));
        assert!(!pairs.trusts(&s[..63], desk));
        let again = Pairs::load(path.clone());
        assert_eq!(again.list(), pairs.list());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(again.remove("desk").unwrap());
        assert!(!again.remove("desk").unwrap());
        assert!(!again.trusts(&s, desk));
        assert!(Pairs::load(path.clone()).list().is_empty());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn discovered_services_give_a_name_and_an_address() {
        let ips: HashSet<Ipv4Addr> = ["192.168.1.30".parse().unwrap(), "192.168.1.20".parse().unwrap()].into();
        assert_eq!(entry("desk._lair._tcp.local.", &ips, 8080), Some(("desk".into(), "192.168.1.20:8080".into())));
        assert_eq!(entry(r"my\.box._lair._tcp.local.", &ips, 9000).unwrap().0, "my.box");
        let many: HashSet<Ipv4Addr> = ["127.0.0.1", "100.93.144.37", "172.24.0.1", "192.168.1.102", "192.168.1.100"]
            .map(|ip| ip.parse().unwrap())
            .into();
        assert_eq!(
            entry("desk._lair._tcp.local.", &many, 1).unwrap().1,
            "192.168.1.100:1",
            "the LAN, not Docker or loopback"
        );
        let alone: HashSet<Ipv4Addr> = ["127.0.0.1".parse().unwrap()].into();
        assert_eq!(entry("desk._lair._tcp.local.", &alone, 1).unwrap().1, "127.0.0.1:1", "on this machine");
        assert_eq!(entry("desk._http._tcp.local.", &ips, 8080), None, "another service");
        assert_eq!(entry("desk._lair._tcp.local.", &HashSet::new(), 8080), None, "no IPv4 address");
        assert_eq!(entry("a@b._lair._tcp.local.", &ips, 8080), None, "would break model@node");
        assert!(check_name("  doom ").is_ok_and(|n| n == "doom"));
        assert!(check_name("").is_err() && check_name(&"x".repeat(65)).is_err());
        assert!(!is_secret("not hex") && !is_secret(&"g".repeat(64)));
    }
}
