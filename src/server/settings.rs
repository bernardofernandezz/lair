//! `/lair/v1/settings`: what the UI saved, what the command line fixed, and the facts the settings
//! panel shows about this node.

use std::sync::Arc;

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use super::{ApiError, ApiResult, AppState, bad};

type S = State<Arc<AppState>>;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new().route("/settings", get(read).patch(write))
}

async fn read(State(s): S) -> ApiResult<Json<Value>> {
    let lair = &s.lair;
    let peers = &lair.peers;
    let config = lair.config();
    Ok(Json(json!({
        "saved": crate::config::Config::saved(&lair.store).redacted(),
        "flags": lair.flags().redacted(),
        "tailscale": { "socket": peers.has_socket(), "status": peers.status().await },
        "discovered": peers.found(),
        "system": {
            "version": env!("CARGO_PKG_VERSION"),
            "token": s.token.is_some(),
            "addr": s.addr,
            "name": lair.node_name(),
            "autoName": lair.auto_name(),
            "reasoning": lair.params().reasoning,
            "trustTailnet": config.trust_tailnet(),
            "workspace": lair.workspace.display().to_string(),
            "models": lair.models.local(),
            "cloud": lair.models.cloud.models(),
            "sandbox": crate::agent::sandbox::status(config.sandbox()),
            "acceptRemoteTasks": config.accept_remote_tasks(),
        },
    })))
}

/// `searxng` and `skillsIndex` stay out: each web search and skill install waits for the user's word, and
/// the app saves them from a phone too.
const LOCAL_ONLY: &[&str] =
    &["acceptRemoteTasks", "sandbox", "verify", "lsp", "providers", "router", "frontier", "offline", "trustTailnet"];

/// Changes some of what the UI saved; see [`crate::lair::Lair::save`].
async fn write(
    State(s): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Json(change): Json<Value>,
) -> ApiResult<StatusCode> {
    // Settings that run commands here, loosen confinement or send prompts elsewhere change only from
    // this machine, never from a peer or a token holder elsewhere.
    if LOCAL_ONLY.iter().any(|k| change.get(*k).is_some()) && !from.ip().to_canonical().is_loopback() {
        return Err(ApiError(StatusCode::FORBIDDEN, format!("only this machine can change {}", LOCAL_ONLY.join(", "))));
    }
    s.lair.save(change).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::path::PathBuf;

    use axum::body::Body;
    use axum::extract::connect_info::MockConnectInfo;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;
    use crate::config::Config;
    use crate::generation::Params;
    use crate::lair::{Lair, Parts};
    use crate::peers::Peers;
    use crate::store::Store;

    fn state() -> Arc<AppState> {
        let http = reqwest::Client::new();
        let workspace = std::env::temp_dir().join(format!("lair-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&workspace);
        std::fs::create_dir_all(&workspace).unwrap();
        let lair = Lair::new(Parts {
            engine: crate::engine::tests::test_engine(),
            peers: Peers::new(PathBuf::new(), 8080, http.clone(), PathBuf::new()),
            auto_name: "test".into(),
            store: Store::memory(),
            skills: crate::skills::Catalog::off(),
            assets: Default::default(),
            workspace,
            params: Params::default(),
            flags: Config::default(),
            saved: Config::default(),
            http,
            mcp: Default::default(),
        })
        .unwrap();
        Arc::new(AppState { lair: Arc::new(lair), token: None, addr: "127.0.0.1:0".into(), lan: false })
    }

    async fn call(s: &Arc<AppState>, method: &str, body: Option<Value>) -> (StatusCode, Value) {
        call_from(s, method, body, [127, 0, 0, 1]).await
    }

    async fn call_from(s: &Arc<AppState>, method: &str, body: Option<Value>, ip: [u8; 4]) -> (StatusCode, Value) {
        let req = Request::builder().method(method).uri("/lair/v1/settings");
        let req = match body {
            Some(b) => req.header("content-type", "application/json").body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let app = super::super::router(s.clone()).layer(MockConnectInfo(SocketAddr::from((ip, 9))));
        let resp = app.oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let text = String::from_utf8_lossy(&bytes);
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text.into_owned())))
    }

    #[tokio::test]
    async fn settings_report_and_update_sandbox_status() {
        let s = state();
        let (status, doc) = call(&s, "GET", None).await;
        assert_eq!(status, StatusCode::OK);
        let sb = &doc["system"]["sandbox"];
        assert_eq!(sb["mode"], "auto");
        assert!(sb["active"].is_boolean());
        assert!(sb["detail"].as_str().is_some_and(|d| !d.is_empty()));

        assert_eq!(call(&s, "PATCH", Some(json!({ "sandbox": "off" }))).await.0, StatusCode::NO_CONTENT);
        let (_, doc) = call(&s, "GET", None).await;
        assert_eq!(doc["saved"]["sandbox"], "off");
        assert_eq!(doc["system"]["sandbox"]["mode"], "off");
        assert_eq!(doc["system"]["sandbox"]["active"], false);
        assert!(doc["system"]["sandbox"]["backend"].is_null());

        assert_eq!(call(&s, "PATCH", Some(json!({ "sandbox": "strict" }))).await.0, StatusCode::NO_CONTENT);
        let (_, doc) = call(&s, "GET", None).await;
        assert_eq!(doc["system"]["sandbox"]["mode"], "strict");

        assert_eq!(call(&s, "PATCH", Some(json!({ "sandbox": "bogus" }))).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn another_machine_cannot_change_what_runs_commands_here() {
        let s = state();
        for key in LOCAL_ONLY {
            let (status, _) = call_from(&s, "PATCH", Some(json!({ *key: null })), [10, 0, 0, 2]).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{key}");
        }
        let cloud = [json!({ "offline": false }), json!({ "router": "hybrid", "frontier": "x@y" })];
        for change in cloud {
            let (status, _) = call_from(&s, "PATCH", Some(change.clone()), [10, 0, 0, 2]).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{change}");
            assert_eq!(call(&s, "PATCH", Some(change.clone())).await.0, StatusCode::NO_CONTENT, "{change}");
        }
        assert_eq!(call(&s, "PATCH", Some(json!({ "verify": "true" }))).await.0, StatusCode::NO_CONTENT);
        // The rest saves from the user's other devices.
        let (status, _) = call_from(&s, "PATCH", Some(json!({ "searxng": "http://search:8888" })), [10, 0, 0, 2]).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }
}
