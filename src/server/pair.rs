//! `/lair/v1/pair`: pairing with another lair node on the LAN; see [`crate::lan`]. The node that shows
//! the code answers `/pair/accept`, the only route open without a token; the other one's `lair pair`
//! asks its own server to send the code.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, ApiResult, AppState, bad, missing};
use crate::lan::{self, Paired};

type S = State<Arc<AppState>>;

const PAIR_TIMEOUT: Duration = Duration::from_secs(10);

/// Behind the token check.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/pair", get(list).post(pair))
        .route("/pair/code", post(code))
        .route("/pair/{name}", delete(forget))
}

/// Open: the node asking has no secret yet. The one-time code is what it proves.
pub fn open() -> Router<Arc<AppState>> {
    Router::new().route("/pair/accept", post(accept))
}

/// A new code to enter on the other node; it replaces any earlier one. The JSON body is required so a
/// web page can't issue codes through the browser: a cross-site JSON POST needs a CORS preflight, which
/// `/lair/v1` never grants.
async fn code(State(s): S, Json(_): Json<Value>) -> ApiResult<Json<Value>> {
    let (code, ttl) = (s.lair.peers.codes.issue()?, lan::CODE_TTL.as_secs());
    Ok(Json(json!({ "code": code, "name": s.lair.node_name(), "expires_in": ttl })))
}

/// For the settings UI: whether this node is on the LAN, the nodes seen there, and the paired ones.
/// Never the secrets: the browser has no use for them.
async fn list(State(s): S) -> Json<Value> {
    let peers = &s.lair.peers;
    let paired = peers.pairs.list();
    let is_paired = |name: &str| paired.iter().any(|p| p.name == name);
    let seen = peers.lan_nodes();
    let seen: Vec<Value> = (seen.iter().flatten())
        .map(|(name, addr)| json!({ "name": name, "addr": addr, "paired": is_paired(name) }))
        .collect();
    let paired: Vec<Value> = paired.iter().map(|p| json!({ "name": p.name, "addr": p.addr })).collect();
    Json(json!({ "lan": s.lan, "name": s.lair.node_name(), "seen": seen, "paired": paired }))
}

#[derive(Deserialize)]
struct Accept {
    code: String,
    name: String,
    /// Where the asking node's server listens, on the address it asked from.
    port: u16,
}

/// The other node entered this node's code: both now share a new secret.
async fn accept(
    State(s): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Json(r): Json<Accept>,
) -> ApiResult<Json<Value>> {
    let name = lan::check_name(&r.name).map_err(bad)?;
    if r.port == 0 {
        return Err(bad(anyhow::anyhow!("no port to reach the asking node at")));
    }
    let peers = &s.lair.peers;
    if !peers.codes.redeem(r.code.trim()) {
        return Err(ApiError(StatusCode::UNAUTHORIZED, "wrong or expired pairing code".into()));
    }
    let addr = SocketAddr::new(from.ip().to_canonical(), r.port).to_string();
    let secret = lan::secret()?;
    peers.pairs.add(Paired { name: name.clone(), addr: addr.clone(), secret: secret.clone() })?;
    eprintln!("paired with {name} at {addr}");
    Ok(Json(json!({ "name": s.lair.node_name(), "secret": secret })))
}

#[derive(Deserialize)]
struct Pair {
    code: String,
    /// The node that showed the code: its name as seen on the LAN, or `host[:port]`.
    node: String,
}

/// Sends `code` to the node that showed it and keeps the secret it answers with.
async fn pair(State(s): S, Json(r): Json<Pair>) -> ApiResult<Json<Value>> {
    let (peers, me) = (&s.lair.peers, s.lair.node_name());
    let node = r.node.trim();
    let addr = peers.seen_on_lan(node).unwrap_or_else(|| node.to_owned());
    if node == me || addr.is_empty() || addr.contains(['/', ' ', '@']) {
        return Err(bad(anyhow::anyhow!("{node:?} is neither a node seen on the LAN nor a host:port")));
    }
    let base = peers.base(&addr);
    let _ = crate::egress::request(crate::egress::Kind::Peers); // never refused
    let answer = s
        .lair
        .http
        .post(format!("{base}/lair/v1/pair/accept"))
        .json(&json!({ "code": r.code.trim(), "name": me, "port": peers.port() }))
        .timeout(PAIR_TIMEOUT)
        .send()
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, format!("{node} didn't answer: {e}")))?;
    let status = answer.status();
    // Kept as the address that answered, not the name typed: the node's requests come from that IP, and
    // its secret is only good from there.
    let addr = answer.remote_addr().map_or(addr, |a| SocketAddr::new(a.ip().to_canonical(), a.port()).to_string());
    if !status.is_success() {
        let why = answer.text().await.unwrap_or_default();
        return Err(ApiError(StatusCode::BAD_GATEWAY, format!("{node} answered {status}: {why}")));
    }
    let v: Value = answer.json().await.map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e.to_string()))?;
    let name = lan::check_name(v["name"].as_str().unwrap_or_default()).map_err(bad)?;
    let secret = v["secret"]
        .as_str()
        .filter(|s| lan::is_secret(s))
        .ok_or_else(|| bad(anyhow::anyhow!("{node} sent no usable secret")))?;
    peers.pairs.add(Paired { name: name.clone(), addr, secret: secret.to_owned() })?;
    // Its models show up now rather than at the next minute's refresh.
    peers.refresh(&me, &s.lair.config().peers).await;
    Ok(Json(json!({ "name": name })))
}

/// Unpairs `name`: its secret stops working here at once.
async fn forget(State(s): S, Path(name): Path<String>) -> ApiResult<StatusCode> {
    match s.lair.peers.pairs.remove(&name)? {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(missing(format!("{name} isn't paired"))),
    }
}
