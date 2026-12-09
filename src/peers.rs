//! Other lair nodes on the user's Tailscale network: finding them, trusting them, and generating on them.
//!
//! lair talks to the local `tailscaled` over its Unix socket (a named pipe on Windows). Discovery lists
//! the tailnet's online machines and asks each whether it runs lair; trust uses `whois`, so a request
//! that arrives from a machine in the same tailnet needs no token. Nodes paired over the LAN (see
//! [`crate::lan`]) join them, carrying their secret. Nothing here involves any service outside them.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::generation::{Event, Msg, Params};
use crate::lan::{Codes, Lan, Pairs};
use crate::models::ModelEntry;

const PROBE_TIMEOUT: Duration = Duration::from_millis(1500);
const WHOIS_TTL: Duration = Duration::from_secs(300);
/// More than any LocalAPI answer lair reads; `status` grows by about 1 KB per tailnet machine.
const LOCAL_API_MAX: u64 = 16 * 1024 * 1024;

/// Where tailscaled listens for its LocalAPI.
#[cfg(unix)]
pub const TAILSCALE_SOCKET: &str = "/var/run/tailscale/tailscaled.sock";
#[cfg(windows)]
pub const TAILSCALE_SOCKET: &str = r"\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled";

/// What a node says about itself at `GET /lair/v1/node`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NodeInfo {
    pub name: String,
    pub version: String,
    pub models: Vec<ModelEntry>,
    /// Generations running or queued there; older nodes don't say.
    #[serde(default)]
    pub active: u32,
    /// Takes tasks from the user's other machines now (see [`crate::remote`]); older nodes don't.
    #[serde(default)]
    pub tasks: bool,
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
    /// `http://host:port`, reached over the tailnet or the LAN.
    base: String,
    /// What its requests carry, when it was paired over the LAN.
    secret: Option<String>,
}

pub struct Peers {
    socket: Option<PathBuf>,
    port: u16,
    http: reqwest::Client,
    nodes: RwLock<Vec<Node>>,
    whois: Mutex<HashMap<IpAddr, (Instant, bool)>>,
    /// Nodes paired over the LAN, and the code that pairs the next one.
    pub pairs: Pairs,
    pub codes: Codes,
    /// Set once the server announces itself on the LAN (`--lan`).
    lan: OnceLock<Lan>,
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
    /// `socket` is tailscaled's; without one there, only the peers named in the settings or paired
    /// (kept in `pairs`) are used.
    pub fn new(socket: PathBuf, port: u16, http: reqwest::Client, pairs: PathBuf) -> Self {
        let socket = listening(&socket).then_some(socket);
        Self {
            socket,
            port,
            http,
            nodes: RwLock::default(),
            whois: Mutex::default(),
            pairs: Pairs::load(pairs),
            codes: Codes::default(),
            lan: OnceLock::new(),
        }
    }

    /// Announces this node as `name` on the local network and starts looking for others there.
    pub fn start_lan(&self, name: &str) -> Result<()> {
        let _ = self.lan.set(Lan::start(name, self.port)?);
        Ok(())
    }

    /// Where mDNS last saw the node called `name`.
    pub fn seen_on_lan(&self, name: &str) -> Option<String> {
        self.lan.get()?.seen(name)
    }

    /// The nodes mDNS sees, sorted by name; `None` when this node isn't on the LAN (`--lan`).
    pub fn lan_nodes(&self) -> Option<Vec<(String, String)>> {
        let mut all: Vec<_> = self.lan.get()?.all().into_iter().collect();
        all.sort();
        Some(all)
    }

    /// The port this node's server listens on.
    pub fn port(&self) -> u16 {
        self.port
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
        let socket = self.socket.as_ref().context("no Tailscale socket")?;
        tokio::time::timeout(PROBE_TIMEOUT, async { local_http(connect(socket).await?, path).await })
            .await
            .context("tailscaled didn't answer in time")?
    }

    /// Asks every online tailnet machine, every `manual` `host[:port]` and every paired node whether it
    /// runs lair. The node called `me` is this one.
    pub async fn refresh(&self, me: &str, manual: &[String]) {
        let mut candidates: Vec<(String, Option<String>)> = manual.iter().map(|p| (self.base(p), None)).collect();
        if let Ok(status) = self.local_get("status").await {
            for peer in status["Peer"].as_object().into_iter().flat_map(|m| m.values()) {
                if peer["Online"].as_bool() == Some(true)
                    && let Some(dns) = peer["DNSName"].as_str()
                {
                    candidates.push((self.base(dns.trim_end_matches('.')), None));
                }
            }
        }
        for p in self.pairs.list() {
            // Only where it was paired: anyone on the LAN can announce a paired name over mDNS, and the
            // secret must not follow the name there.
            // shortcut: a node whose address changes (DHCP) has to be paired again; reserve its address.
            candidates.push((self.base(&p.addr), Some(p.secret)));
        }
        let mut probes = tokio::task::JoinSet::new();
        for (base, secret) in candidates {
            let mut ask = self.http.get(format!("{base}/lair/v1/node"));
            if let Some(s) = &secret {
                ask = ask.bearer_auth(s);
            }
            probes.spawn(async move {
                let _ = crate::egress::request(crate::egress::Kind::Peers); // never refused
                let info: NodeInfo = ask.timeout(PROBE_TIMEOUT).send().await.ok()?.json().await.ok()?;
                Some(Node { info, base, secret })
            });
        }
        let mut found: Vec<Node> =
            probes.join_all().await.into_iter().flatten().filter(|n| n.info.name != me).collect();
        found.sort_by(|a, b| a.info.name.cmp(&b.info.name));
        found.dedup_by(|a, b| a.info.name == b.info.name);
        *self.nodes.write().unwrap() = found;
    }

    /// `http://host:port`, with this node's port when `host` names none.
    pub fn base(&self, host: &str) -> String {
        if host.contains(':') { format!("http://{host}") } else { format!("http://{host}:{}", self.port) }
    }

    /// Generations running on `node`, as it last said.
    pub fn active(&self, node: &str) -> u32 {
        self.nodes.read().unwrap().iter().find(|n| n.info.name == node).map_or(0, |n| n.info.active)
    }

    /// Whether `node` said it takes tasks from other machines.
    pub fn takes_tasks(&self, node: &str) -> bool {
        self.nodes.read().unwrap().iter().any(|n| n.info.name == node && n.info.tasks)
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

    /// `req` to the node at `base`, carrying its secret when it was paired over the LAN.
    pub fn authed(&self, req: reqwest::RequestBuilder, base: &str) -> reqwest::RequestBuilder {
        match self.nodes.read().unwrap().iter().find(|n| n.base == base).and_then(|n| n.secret.clone()) {
            Some(s) => req.bearer_auth(s),
            None => req,
        }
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
        let ask = self.authed(self.http.post(format!("{base}/lair/v1/generate")), &base);
        tokio::spawn(async move {
            let body = json!({ "model": model, "messages": msgs, "params": params });
            let result = async {
                let _ = crate::egress::request(crate::egress::Kind::Peers); // never refused
                let mut resp = ask.json(&body).timeout(Duration::from_secs(3600)).send().await?;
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

/// Whether tailscaled's socket is there.
#[cfg(unix)]
fn listening(socket: &Path) -> bool {
    socket.exists()
}

/// Whether tailscaled's pipe is there. Opening a pipe is how Windows says whether a server listens on
/// it; busy means one does.
#[cfg(windows)]
fn listening(pipe: &Path) -> bool {
    match std::fs::OpenOptions::new().read(true).write(true).open(pipe) {
        Ok(_) => true,
        Err(e) => e.raw_os_error() == Some(ERROR_PIPE_BUSY),
    }
}

#[cfg(windows)]
const ERROR_PIPE_BUSY: i32 = 231;

#[cfg(unix)]
async fn connect(socket: &Path) -> Result<tokio::net::UnixStream> {
    Ok(tokio::net::UnixStream::connect(socket).await?)
}

// Unverified on a real Windows machine: written to Tailscale's documented pipe and tokio's pipe client.
#[cfg(windows)]
async fn connect(pipe: &Path) -> Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(pipe) {
            Ok(client) => return Ok(client),
            // Every instance of the pipe is serving another client; one frees up soon.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(e) => return Err(e.into()),
        }
    }
}

/// One GET of tailscaled's LocalAPI over `stream`, the same on a Unix socket and a Windows pipe. It
/// asks in HTTP/1.0, so the answer is never chunked and ends when tailscaled closes the connection.
async fn local_http(mut stream: impl AsyncRead + AsyncWrite + Unpin, path: &str) -> Result<Value> {
    let ask = format!("GET /localapi/v0/{path} HTTP/1.0\r\nHost: local-tailscaled.sock\r\n\r\n");
    stream.write_all(ask.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.take(LOCAL_API_MAX).read_to_end(&mut raw).await?;
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").context("tailscaled's answer has no body")?;
    let status = String::from_utf8_lossy(&raw[..end]).split(' ').nth(1).unwrap_or_default().to_owned();
    if status != "200" {
        bail!("tailscaled answered {status} to {path}");
    }
    Ok(serde_json::from_slice(&raw[end + 4..])?)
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
        let p = Peers::new(PathBuf::new(), 8080, reqwest::Client::new(), PathBuf::new());
        let info = NodeInfo {
            name: "doom".into(),
            version: "0.1.0".into(),
            models: vec![ModelEntry { id: "qwen".into(), thinks: true, ..Default::default() }],
            active: 2,
            tasks: false,
        };
        *p.nodes.write().unwrap() = vec![Node { info, base: "http://doom:8080".into(), secret: None }];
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

    #[tokio::test]
    async fn the_local_api_is_read_over_any_stream() {
        async fn answer(reply: &'static str) -> Result<Value> {
            let (ours, mut theirs) = tokio::io::duplex(4096);
            tokio::spawn(async move {
                let mut asked = [0u8; 256];
                let n = theirs.read(&mut asked).await.unwrap();
                assert!(asked[..n].starts_with(b"GET /localapi/v0/whois?addr=100.1.2.3:0 HTTP/1.0\r\n"));
                assert!(String::from_utf8_lossy(&asked[..n]).contains("Host: local-tailscaled.sock\r\n"));
                theirs.write_all(reply.as_bytes()).await.unwrap();
            });
            local_http(ours, "whois?addr=100.1.2.3:0").await
        }
        let ok = answer("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"Node\":{\"ID\":1}}").await;
        assert!(ok.unwrap()["Node"].is_object());
        assert!(answer("HTTP/1.1 403 Forbidden\r\n\r\ninvalid localapi request").await.is_err());
        assert!(answer("HTTP/1.1 200 OK\r\n").await.is_err(), "cut short");
    }

    #[test]
    fn paired_nodes_get_their_secret_and_others_dont() {
        let p = Peers::new(PathBuf::new(), 8080, reqwest::Client::new(), PathBuf::new());
        let info = |name: &str| NodeInfo {
            name: name.into(),
            version: "1.0.0".into(),
            models: vec![],
            active: 0,
            tasks: false,
        };
        *p.nodes.write().unwrap() = vec![
            Node { info: info("desk"), base: "http://192.168.1.20:8080".into(), secret: Some("s3cret".into()) },
            Node { info: info("doom"), base: "http://doom:8080".into(), secret: None },
        ];
        let auth = |base: &str| {
            let req = p.authed(p.http.get(format!("{base}/lair/v1/node")), base).build().unwrap();
            req.headers().get("authorization").map(|v| v.to_str().unwrap().to_owned())
        };
        assert_eq!(auth("http://192.168.1.20:8080").as_deref(), Some("Bearer s3cret"));
        assert_eq!(auth("http://doom:8080"), None);
        assert_eq!(auth("http://elsewhere:8080"), None);
    }
}
