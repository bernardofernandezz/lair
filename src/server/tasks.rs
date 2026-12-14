//! `/lair/v1/tasks`: background tasks this server runs (see [`crate::tasks`]), and `/lair/v1/remote/run`,
//! where another of the user's machines hands this one a task (see [`crate::remote`]).

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::{ApiError, ApiResult, AppState, bad};
use crate::tasks::{self, Task};
use crate::util::constant_time_eq;

type S = State<Arc<AppState>>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/tasks", get(list).post(start))
        .route("/tasks/{id}", get(show).delete(discard))
        .route("/tasks/{id}/apply", post(apply))
        .route("/remote/run", post(remote).layer(DefaultBodyLimit::max(crate::remote::MAX_BODY)))
}

/// Tasks act on this machine's checkout: only someone at this machine starts, applies or drops one.
pub(super) fn here(from: SocketAddr) -> ApiResult<()> {
    if from.ip().to_canonical().is_loopback() {
        return Ok(());
    }
    Err(ApiError(StatusCode::FORBIDDEN, "only this machine can start, apply or discard its tasks".into()))
}

fn root() -> ApiResult<std::path::PathBuf> {
    tasks::root().map_err(Into::into)
}

async fn list() -> ApiResult<Json<Vec<Task>>> {
    Ok(Json(tasks::list(&root()?)?))
}

#[derive(Deserialize)]
struct Start {
    prompt: String,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<crate::generation::Reasoning>,
    /// The folder it works on, like a Code-mode conversation's; unset is the workspace.
    #[serde(default)]
    folder: Option<String>,
}

async fn start(State(s): S, ConnectInfo(from): ConnectInfo<SocketAddr>, Json(r): Json<Start>) -> ApiResult<Json<Task>> {
    here(from)?;
    let (machine, prompt) = tasks::target(&r.prompt);
    let folder = r.folder.filter(|f| !f.is_empty()).map(|f| crate::project::folder(&f)).transpose().map_err(bad)?;
    let ask = tasks::Ask { prompt, folder, machine, model: r.model, effort: r.effort, system: None };
    Ok(Json(tasks::start(&s.lair, &root()?, ask).map_err(bad)?))
}

/// A task, the tail of its log and its changes as a unified diff.
async fn show(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let root = root()?;
    let t = tasks::get(&root, &id).map_err(|e| ApiError(StatusCode::NOT_FOUND, format!("{e:#}")))?;
    let (tail, patch) = (tasks::tail(&root, &t.id, tasks::TAIL), tasks::patch(&root, &t.id));
    Ok(Json(json!({ "task": t, "tail": tail, "patch": String::from_utf8_lossy(&patch) })))
}

async fn apply(ConnectInfo(from): ConnectInfo<SocketAddr>, Path(id): Path<String>) -> ApiResult<Json<Task>> {
    here(from)?;
    Ok(Json(tasks::apply(&root()?, &id).map_err(|e| ApiError(StatusCode::CONFLICT, format!("{e:#}")))?))
}

async fn discard(ConnectInfo(from): ConnectInfo<SocketAddr>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    here(from)?;
    tasks::discard(&root()?, &id).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Whether the request comes from a machine this node trusts, whatever `--token` and `--lan` say about
/// the rest of the API: this machine, a tailnet machine (unless that trust is off), a paired node, or
/// a client with the token.
async fn trusted(s: &AppState, from: SocketAddr, headers: &HeaderMap) -> bool {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    from.ip().to_canonical().is_loopback()
        || s.token.as_deref().is_some_and(|t| constant_time_eq(bearer.as_bytes(), t.as_bytes()))
        || s.lair.peers.pairs.trusts(bearer, from.ip())
        || (s.lair.config().trust_tailnet() && s.lair.peers.trusts(from.ip()).await)
}

/// Runs a task another machine sent, streaming its steps and then its diff as server-sent events.
async fn remote(
    State(s): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !trusted(&s, from, &headers).await {
        return ApiError(StatusCode::UNAUTHORIZED, "tasks are taken only from machines this one trusts".into())
            .into_response();
    }
    if let Some(why) = crate::remote::refusal(&s.lair) {
        return ApiError(StatusCode::FORBIDDEN, why.into()).into_response();
    }
    let req = match serde_json::from_slice::<crate::remote::Request>(&body) {
        Ok(r) => r,
        Err(e) => return bad(e).into_response(),
    };
    let rx = crate::remote::serve(s.lair.clone(), req);
    let events = UnboundedReceiverStream::new(rx).map(|p| {
        let (name, data) = crate::sse::frame(&p);
        Ok::<_, Infallible>(axum::response::sse::Event::default().event(name).data(data))
    });
    Sse::new(events).keep_alive(KeepAlive::default()).into_response()
}
