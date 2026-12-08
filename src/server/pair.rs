//! `/lair/v1/pair`: pairing with another lair node on the LAN; see [`crate::lan`]. The node that shows
//! the code answers `/pair/accept`, the only route open without a token; the other one's `lair pair`
//! asks its own server to send the code.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, ApiResult, AppState, bad, missing};
use crate::lan::{self, Paired};

type S = State<Arc<AppState>>;

const PAIR_TIMEOUT: Duration = Duration::from_secs(10);

/// Behind the token check.
pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/pair", post(pair)).route("/pair/code", post(code)).route("/pair/{name}", delete(forget))
}

/// Open: the node asking has no secret yet. The one-time code is what it proves.
pub fn open() -> Router<Arc<AppState>> {
    Router::new().route("/pair/accept", post(accept))
}

/// A new code to enter on the other node; it replaces any earlier one.
async fn code(State(s): S) -> ApiResult<Json<Value>> {
    Ok(Json(json!({ "code": s.lair.peers.codes.issue()?, "name": s.lair.node_name() })))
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
    crate::egress::request(crate::egress::Kind::Peers);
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
