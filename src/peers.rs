//! Other lair nodes on the user's Tailscale network: finding them, trusting them, and generating on them.
//!
//! lair talks to the local `tailscaled` over its Unix socket. Discovery lists the tailnet's online
//! machines and asks each whether it runs lair; trust uses `whois`, so a request that arrives from a
//! machine in the same tailnet needs no token. Nothing here involves any service outside the tailnet.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::generation::{Event, Msg, Params};
use crate::models::ModelEntry;

const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const WHOIS_TTL: Duration = Duration::from_secs(300);

/// What a node says about itself at `GET /lair/v1/node`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NodeInfo {
    pub name: String,
    pub version: String,
    pub models: Vec<ModelEntry>,
    /// Generations running or queued there; older nodes don't say.
    #[serde(default)]
    pub active: u32,
}

/// What `GET /settings` says about Tailscale on this machine.
#[derive(Debug, Serialize)]
pub struct TailStatus {
    pub running: bool,
    /// tailscaled's BackendState: Running, Stopped, NeedsLogin…
    pub state: String,
    pub host: String,
    pub dns: String,
    pub ips: Vec<String>,
    /// How another machine of the tailnet opens this lair.
    pub url: Option<String>,
}

#[derive(Clone, Debug)]
struct Node {
    info: NodeInfo,
    /// `http://host:port`, reached over the tailnet.
    base: String,
}

pub struct Peers {
    socket: Option<PathBuf>,
    port: u16,
    http: reqwest::Client,
    nodes: RwLock<Vec<Node>>,
    whois: Mutex<HashMap<IpAddr, (Instant, bool)>>,
}

/// Tailscale addresses: 100.64.0.0/10 and fd7a:115c:a1e0::/48.
fn is_tailscale_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            a == 100 && (64..128).contains(&b)
        }
        IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
    }
}

impl Peers {
    /// `socket` is tailscaled's; without one there, only the peers named in the settings are used.
    pub fn new(socket: PathBuf, port: u16, http: reqwest::Client) -> Self {
        let socket = socket.exists().then_some(socket);
        Self { socket, port, http, nodes: RwLock::default(), whois: Mutex::default() }
    }

    /// Whether other nodes on the tailnet can be found.
    pub fn on_tailnet(&self) -> bool {
        self.socket.is_some()
    }

    /// This node's name when no setting gives one: its Tailscale host name, else the machine's.
    pub async fn auto_name(&self) -> String {
        let host = match self.status().await {
            Some(s) if !s.host.is_empty() => s.host,
            _ => std::fs::read_to_string("/etc/hostname")
                .map(|h| h.trim().to_owned())
                .ok()
                .or_else(|| std::env::var("COMPUTERNAME").ok())
                .unwrap_or_default(),
        };
        if host.is_empty() { "lair".to_owned() } else { host }
    }

    /// What discovery last said about the other nodes, for the settings UI.
    pub fn found(&self) -> Vec<NodeInfo> {
        self.nodes.read().unwrap().iter().map(|n| n.info.clone()).collect()
    }

    #[cfg(unix)]
    fn local_api(&self) -> Result<reqwest::Client> {
        let socket = self.socket.as_ref().context("no Tailscale socket")?;
        Ok(reqwest::Client::builder().unix_socket(socket.as_path()).timeout(PROBE_TIMEOUT).build()?)
    }

    // shortcut: no tailnet discovery on Windows, where tailscaled listens on a named pipe; `--peer` still
    // works. Talk to the pipe if Windows users ask for discovery.
    #[cfg(not(unix))]
    fn local_api(&self) -> Result<reqwest::Client> {
        self.socket.as_ref().context("no Tailscale socket")?;
        bail!("tailscaled can't be reached through a socket on this system")
    }

    /// This machine as tailscaled sees it, for the settings UI; `None` when tailscaled doesn't answer.
    pub async fn status(&self) -> Option<TailStatus> {
        let s = self.local_get("status").await.ok()?;
        let me = &s["Self"];
        let dns = me["DNSName"].as_str().unwrap_or_default().trim_end_matches('.').to_owned();
        let ips: Vec<String> = me["TailscaleIPs"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let host = if dns.is_empty() { ips.first().cloned().unwrap_or_default() } else { dns.clone() };
        Some(TailStatus {
            running: s["BackendState"].as_str() == Some("Running"),
            state: s["BackendState"].as_str().unwrap_or("Unknown").to_owned(),
            host: me["HostName"].as_str().unwrap_or_default().to_owned(),
            url: (!host.is_empty()).then(|| format!("http://{host}:{}", self.port)),
            dns,
            ips,
        })
    }

    /// Whether a Tailscale socket was found at all (tailscaled installed here).
    pub fn has_socket(&self) -> bool {
        self.socket.is_some()
    }

    async fn local_get(&self, path: &str) -> Result<Value> {
        Ok(self
            .local_api()?
            .get(format!("http://local-tailscaled.sock/localapi/v0/{path}"))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?)
    }

    /// Asks every online tailnet machine, and every `manual` `host[:port]`, whether it runs lair.
    /// The node called `me` is this one.
    pub async fn refresh(&self, me: &str, manual: &[String]) {
        let mut candidates: Vec<String> = manual.iter().map(|p| self.base(p)).collect();
        if let Ok(status) = self.local_get("status").await {
            for peer in status["Peer"].as_object().into_iter().flat_map(|m| m.values()) {
                if peer["Online"].as_bool() == Some(true)
                    && let Some(dns) = peer["DNSName"].as_str()
                {
                    candidates.push(self.base(dns.trim_end_matches('.')));
                }
            }
        }
        let mut probes = tokio::task::JoinSet::new();
        for base in candidates {
            let http = self.http.clone();
            probes.spawn(async move {
                crate::egress::request(crate::egress::Kind::Peers);
                let info: NodeInfo = http
                    .get(format!("{base}/lair/v1/node"))
                    .timeout(PROBE_TIMEOUT)
                    .send()
                    .await
                    .ok()?
                    .json()
                    .await
                    .ok()?;
                Some(Node { info, base })
            });
        }
        let mut found: Vec<Node> =
            probes.join_all().await.into_iter().flatten().filter(|n| n.info.name != me).collect();
        found.sort_by(|a, b| a.info.name.cmp(&b.info.name));
        found.dedup_by(|a, b| a.info.name == b.info.name);
        *self.nodes.write().unwrap() = found;
    }

    fn base(&self, host: &str) -> String {
        if host.contains(':') { format!("http://{host}") } else { format!("http://{host}:{}", self.port) }
    }

    /// Generations running on `node`, as it last said.
    pub fn active(&self, node: &str) -> u32 {
        self.nodes.read().unwrap().iter().find(|n| n.info.name == node).map_or(0, |n| n.info.active)
    }

    /// Models on other nodes, named `model@node`.
    pub fn models(&self) -> Vec<ModelEntry> {
        self.nodes
            .read()
            .unwrap()
            .iter()
            .flat_map(|n| {
                n.info.models.iter().map(move |m| ModelEntry {
                    id: format!("{}@{}", m.id, n.info.name),
                    node: Some(n.info.name.clone()),
                    ..m.clone()
                })
            })
            .collect()
    }

    /// Where `node` is reached, if discovery found it.
    pub fn base_of(&self, node: &str) -> Option<String> {
        self.nodes.read().unwrap().iter().find(|n| n.info.name == node).map(|n| n.base.clone())
    }

    /// Splits `model@node` and finds the node, if it is one we know.
    pub fn locate(&self, id: &str) -> Option<(String, String)> {
        let (model, node) = id.rsplit_once('@')?;
        let nodes = self.nodes.read().unwrap();
        let n = nodes.iter().find(|n| n.info.name == node)?;
        n.info.models.iter().any(|m| m.id == model).then(|| (n.base.clone(), model.to_owned()))
    }

    /// Whether `ip` is a machine in this node's tailnet, checked with tailscaled's `whois` and cached.
    pub async fn trusts(&self, ip: IpAddr) -> bool {
        if !is_tailscale_ip(ip) || self.socket.is_none() {
            return false;
        }
        if let Some((at, ok)) = self.whois.lock().unwrap().get(&ip)
            && at.elapsed() < WHOIS_TTL
        {
            return *ok;
        }
        let ok = self.local_get(&format!("whois?addr={ip}:0")).await.is_ok_and(|w| w["Node"].is_object());
        self.whois.lock().unwrap().insert(ip, (Instant::now(), ok));
        ok
    }

    /// Generates on another node. Dropping the receiver stops it (the remote sees the disconnect).
    pub fn generate(
        &self,
        base: String,
        model: String,
        msgs: Vec<Msg>,
        params: Params,
    ) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let http = self.http.clone();
        tokio::spawn(async move {
            let body = json!({ "model": model, "messages": msgs, "params": params });
            let result = async {
                crate::egress::request(crate::egress::Kind::Peers);
                let mut resp = http
                    .post(format!("{base}/lair/v1/generate"))
                    .json(&body)
                    .timeout(Duration::from_secs(3600))
                    .send()
                    .await?;
                if !resp.status().is_success() {
                    bail!("the remote node answered {}: {}", resp.status(), resp.text().await.unwrap_or_default());
                }
                let mut buf = String::new();
                while let Some(chunk) = resp.chunk().await? {
                    crate::egress::received(crate::egress::Kind::Peers, chunk.len());
                    buf.push_str(&String::from_utf8_lossy(&chunk));
                    while let Some(end) = buf.find("\n\n") {
                        let frame: String = buf.drain(..end + 2).collect();
                        let Some(event) = crate::sse::parse::<Event>(&frame) else {
                            continue;
                        };
                        let last = matches!(event, Event::Done(_) | Event::Failed { .. });
                        if tx.send(event).is_err() || last {
                            return Ok(());
                        }
                    }
                }
                bail!("the remote node closed the stream early")
            }
            .await;
            if let Err(e) = result {
                let _ = tx.send(Event::Failed { message: format!("{e:#}") });
            }
        });
        rx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tailscale_ranges() {
        assert!(is_tailscale_ip("100.93.144.37".parse().unwrap()));
        assert!(is_tailscale_ip("100.127.255.255".parse().unwrap()));
        assert!(!is_tailscale_ip("100.128.0.1".parse().unwrap()));
        assert!(!is_tailscale_ip("192.168.0.10".parse().unwrap()));
        assert!(is_tailscale_ip("fd7a:115c:a1e0::429:9026".parse().unwrap()));
        assert!(!is_tailscale_ip("::1".parse().unwrap()));
    }

    #[test]
    fn remote_models_are_named_after_their_node() {
        let p = Peers::new(PathBuf::new(), 8080, reqwest::Client::new());
        let info = NodeInfo {
            name: "doom".into(),
            version: "0.1.0".into(),
            models: vec![ModelEntry { id: "qwen".into(), thinks: true, ..Default::default() }],
            active: 2,
        };
        *p.nodes.write().unwrap() = vec![Node { info, base: "http://doom:8080".into() }];
        assert_eq!(p.models()[0].id, "qwen@doom");
        assert_eq!(p.locate("qwen@doom"), Some(("http://doom:8080".into(), "qwen".into())));
        assert_eq!(p.locate("other@doom"), None);
        assert_eq!(p.locate("qwen"), None);
        assert_eq!((p.active("doom"), p.active("nowhere")), (2, 0));
        let old: NodeInfo = serde_json::from_str(
            r#"{"name":"old","version":"0.2.0","models":[{"id":"m","thinks":false,"loaded":true,"size":5,"ctx":8192}]}"#,
        )
        .unwrap();
        assert_eq!((old.active, old.models[0].tps, old.models[0].ctx), (0, 0.0, 8192), "a 0.2 node still parses");
    }
}
