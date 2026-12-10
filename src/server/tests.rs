//! The HTTP API driven through its router, without a socket. They share the process's one engine,
//! which has models only when `LAIR_TEST_MODEL` / `LAIR_TEST_EMBED_MODEL` name them; the tests that
//! need one are ignored otherwise.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::connect_info::MockConnectInfo;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{AppState, router};
use crate::config::Config;
use crate::generation::{Params, Reasoning};
use crate::lair::{Lair, Parts};
use crate::peers::Peers;
use crate::store::Store;

pub(crate) fn state(token: Option<&str>) -> Arc<AppState> {
    let http = reqwest::Client::new();
    // One workspace per server: tests run side by side, and some count the files in theirs.
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let workspace = std::env::temp_dir().join(format!("lair-api-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&workspace);
    std::fs::create_dir_all(&workspace).unwrap();
    let lair = Lair::new(Parts {
        engine: crate::engine::tests::test_engine(),
        peers: Peers::new(PathBuf::new(), 8080, http.clone(), workspace.join("paired.json")),
        auto_name: "test".into(),
        store: Store::memory(),
        skills: crate::skills::Catalog::off(),
        assets: Default::default(),
        workspace,
        params: Params {
            temperature: 0.0,
            top_p: 1.0,
            max_tokens: 64,
            reasoning: Reasoning::Off,
            ..Default::default()
        },
        flags: Config::default(),
        saved: Config::default(),
        http,
        mcp: Default::default(),
    })
    .unwrap();
    Arc::new(AppState { lair: Arc::new(lair), token: token.map(str::to_owned), addr: "127.0.0.1:0".into(), lan: false })
}

/// Serves `s` on a free port of this machine, for tests that need two servers talking.
pub(crate) async fn listen(s: Arc<AppState>) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = router(s).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });
    addr
}

/// One request through the whole router; returns status, headers, and JSON (or raw text).
async fn call_raw(
    s: &Arc<AppState>,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, header::HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(path);
    if let Some(t) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let req = match body {
        Some(b) => req.header(header::CONTENT_TYPE, "application/json").body(Body::from(b.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();
    let app = router(s.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024).await.unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    (status, headers, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

/// One request through the whole router; the body comes back as JSON (or a string, if it isn't).
async fn call(
    s: &Arc<AppState>,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, _, body) = call_raw(s, method, path, token, body).await;
    (status, body)
}

fn chat_model(s: &AppState) -> String {
    s.lair.models.local().into_iter().find(|m| m.chats()).expect("LAIR_TEST_MODEL must be a chat model").id
}

#[tokio::test]
async fn the_apis_ask_for_the_token_and_answer_unknown_things_with_404() {
    let s = state(Some("secret"));
    for path in ["/v1/models", "/api/tags", "/lair/v1/models"] {
        assert_eq!(call(&s, "GET", path, None, None).await.0, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(call(&s, "GET", path, Some("wrong"), None).await.0, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(call(&s, "GET", path, Some("secret"), None).await.0, StatusCode::OK, "{path}");
    }
    let open = state(None);
    let (status, list) = call(&open, "GET", "/v1/models", None, None).await;
    assert_eq!((status, list["object"].as_str()), (StatusCode::OK, Some("list")));
    assert_eq!(call(&open, "GET", "/v1/models/no-such-model", None, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&open, "GET", "/v1/nothing", None, None).await.0, StatusCode::NOT_FOUND);
    let (status, ps) = call(&open, "GET", "/api/ps", None, None).await;
    assert!(status == StatusCode::OK && ps["models"].is_array());
    assert_eq!(call(&open, "DELETE", "/lair/v1/models/no-such-model", None, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&open, "GET", "/lair/v1/hub/downloads?node=nowhere", None, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&open, "GET", "/lair/v1/hub/downloads?node=test", None, None).await.0, StatusCode::OK, "itself");
    let gone = json!({ "model": "no-such-model" });
    assert_eq!(call(&open, "DELETE", "/api/delete", None, Some(gone.clone())).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&open, "POST", "/api/show", None, Some(gone)).await.0, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn every_api_words_its_errors_its_own_way_even_before_its_handlers() {
    let s = state(Some("secret"));
    let (_, ollama) = call(&s, "GET", "/api/tags", None, None).await;
    assert!(ollama["error"].is_string(), "Ollama clients read a plain message: {ollama}");
    let (_, anthropic) = call(&s, "POST", "/v1/messages", None, Some(json!({}))).await;
    assert_eq!(anthropic["error"]["type"], "authentication_error", "{anthropic}");
    let (_, openai) = call(&s, "GET", "/v1/models", None, None).await;
    assert!(openai["error"]["message"].is_string(), "{openai}");
    let open = state(None);
    let (status, missing) = call(&open, "GET", "/api/nothing", None, None).await;
    assert!(status == StatusCode::NOT_FOUND && missing["error"].is_string(), "{missing}");
}

#[tokio::test]
async fn bad_requests_are_refused_before_anything_runs() {
    let s = state(None);
    let ask = |extra: Value| {
        let mut body = json!({ "messages": [{ "role": "user", "content": "hi" }] });
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        body
    };
    let (status, e) = call(&s, "POST", "/v1/chat/completions", None, Some(ask(json!({ "model": "nope" })))).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{e}");
    let format = json!({ "response_format": { "type": "yaml" } });
    let (status, e) = call(&s, "POST", "/v1/chat/completions", None, Some(ask(format))).await;
    assert!(status == StatusCode::BAD_REQUEST && e["error"]["message"].as_str().unwrap().contains("yaml"), "{e}");
    let empty = json!({ "messages": [] });
    assert_eq!(call(&s, "POST", "/v1/chat/completions", None, Some(empty)).await.0, StatusCode::BAD_REQUEST);
    let (status, e) = call(&s, "POST", "/v1/messages", None, Some(ask(json!({ "model": "nope" })))).await;
    assert!(status == StatusCode::NOT_FOUND && e["type"] == "error", "{e}");
    assert_eq!(call(&s, "POST", "/v1/messages", None, Some(json!({}))).await.0, StatusCode::BAD_REQUEST);

    // Pulling takes Hugging Face repos only: a URL or an Ollama library name never reaches the network.
    for name in ["https://evil.example/m.gguf", "llama3"] {
        let (status, e) = call(&s, "POST", "/api/pull", None, Some(json!({ "model": name }))).await;
        assert!(status == StatusCode::BAD_REQUEST && e["error"].as_str().unwrap().contains("owner/name"), "{e}");
    }
    let bad = json!({ "repo": "../etc", "file": "passwd.gguf" });
    assert_eq!(call(&s, "POST", "/lair/v1/hub/downloads", None, Some(bad)).await.0, StatusCode::BAD_REQUEST);

    let (status, e) = call(&s, "POST", "/v1/embeddings", None, Some(json!({ "input": [] }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{e}");
    if s.lair.models.embedder().is_none() {
        let (status, e) = call(&s, "POST", "/v1/embeddings", None, Some(json!({ "input": "hi" }))).await;
        assert!(
            status == StatusCode::BAD_REQUEST && e["error"]["message"].as_str().unwrap().contains("embedding model")
        );
    }
}

#[tokio::test]
async fn cors_opens_public_apis_and_preflights_before_auth_while_keeping_native_same_origin() {
    let check_cors = |headers: &header::HeaderMap, label: &str| {
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).and_then(|v| v.to_str().ok()),
            Some("*"),
            "{label}"
        );
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_METHODS).and_then(|v| v.to_str().ok()),
            Some("GET, POST, DELETE, OPTIONS"),
            "{label}"
        );
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_HEADERS).and_then(|v| v.to_str().ok()),
            Some("authorization, content-type, x-api-key, anthropic-version"),
            "{label}"
        );
        assert_eq!(headers.get(header::ACCESS_CONTROL_MAX_AGE).and_then(|v| v.to_str().ok()), Some("86400"), "{label}");
    };

    // Preflight OPTIONS requests must succeed without credentials even when a token is configured.
    let secured = state(Some("secret"));
    for path in ["/v1/chat/completions", "/v1/messages", "/api/chat"] {
        let (status, headers, _) = call_raw(&secured, "OPTIONS", path, None, None).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}");
        check_cors(&headers, path);
    }

    // Normal responses (including 401s) on /v1 and /api carry CORS headers.
    let (status, headers, _) = call_raw(&secured, "GET", "/v1/models", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    check_cors(&headers, "GET /v1/models unauthorized");

    let open = state(None);
    for path in ["/v1/models", "/api/tags"] {
        let (status, headers, _) = call_raw(&open, "GET", path, None, None).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        check_cors(&headers, path);
    }

    // Native management routes stay same-origin (never emit wildcard CORS headers).
    let (status, headers, _) = call_raw(&open, "GET", "/lair/v1/settings", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());

    let (status, headers, _) = call_raw(&secured, "OPTIONS", "/lair/v1/settings", None, None).await;
    assert_ne!(status, StatusCode::NO_CONTENT);
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
}

/// One request from `ip` with these headers; its status, headers and body as text.
async fn call_as(
    s: &Arc<AppState>,
    ip: [u8; 4],
    (method, path): (&str, &str),
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> (StatusCode, header::HeaderMap, String) {
    let mut req = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let body = body.map_or(Body::empty(), |b| Body::from(b.to_string()));
    let app = router(s.clone()).layer(MockConnectInfo(SocketAddr::from((ip, 9))));
    let resp = app.oneshot(req.body(body).unwrap()).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    (status, headers, String::from_utf8_lossy(&bytes).into_owned())
}

/// Gives `s` a cloud provider with a key.
fn with_key(s: &AppState) {
    let acme =
        json!({ "kind": "openai", "name": "acme", "base": "http://127.0.0.1:9", "key": "sk-x", "models": ["gpt-x"] });
    s.lair.save(json!({ "providers": [acme] })).unwrap();
}

/// A chat with its cloud model, which answers 400: cloud models take no images. That is said once the
/// model is found and before anything is sent, so no test moves the egress meter, which they all share.
fn ask_cloud() -> Value {
    let image = json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,iVBORw0KGgo=" } });
    json!({ "model": "gpt-x@acme", "max_tokens": 9, "messages": [{ "role": "user", "content": [image] }] })
}

const THIS: [u8; 4] = [127, 0, 0, 1];

#[tokio::test]
async fn a_website_cannot_call_lair_but_local_apps_and_token_holders_can() {
    let ask = || Some(ask_cloud());
    let chat = ("POST", "/v1/chat/completions");
    let json = ("content-type", "application/json");
    let s = state(None);
    with_key(&s);

    // The last one is a website whose name was pointed at this machine, so the browser calls it same-origin.
    let pages = [
        ("https://evil.example", "127.0.0.1:8080"),
        ("null", "127.0.0.1:8080"),
        ("http://localhost.evil.example", "localhost:8080"),
        ("http://192.168.1.1", "127.0.0.1:8080"),
        ("http://evil.example:8080", "evil.example:8080"),
    ];
    for (origin, host) in pages {
        let from = [("origin", origin), ("host", host)];
        let typed = |kind| [from[0], from[1], ("content-type", kind)];
        for (status, headers, _) in [
            call_as(&s, THIS, ("OPTIONS", chat.1), &from, None).await,
            call_as(&s, THIS, chat, &typed(json.1), ask()).await,
            // Sent without a preflight, and the Ollama API reads it whatever its type.
            call_as(&s, THIS, ("POST", "/api/chat"), &typed("text/plain"), ask()).await,
            call_as(&s, THIS, ("GET", "/v1/models"), &from, None).await,
            call_as(&s, THIS, ("POST", "/lair/v1/conversations"), &typed(json.1), Some(json!({}))).await,
        ] {
            assert_eq!(status, StatusCode::FORBIDDEN, "{origin}");
            assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none(), "{origin}");
        }
    }

    // Such a page's own GETs carry no origin at all: only the name it was reached at tells it.
    for path in ["/lair/v1/conversations", "/v1/models", "/api/tags"] {
        let (status, headers, _) = call_as(&s, THIS, ("GET", path), &[("host", "evil.example:8080")], None).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
        for host in ["127.0.0.1:8080", "[::1]:8080", "localhost:8080", "desk:8080", "desk.tail1234.ts.net"] {
            assert_eq!(call_as(&s, THIS, ("GET", path), &[("host", host)], None).await.0, StatusCode::OK, "{host}");
        }
    }

    let local: &[&[(&str, &str)]] = &[
        &[], // SDKs, curl, Ollama clients
        &[("origin", "http://localhost:3000"), ("host", "127.0.0.1:8080")],
        &[("origin", "http://[::1]:5173"), ("host", "127.0.0.1:8080")],
        &[("origin", "chrome-extension://abcdef"), ("host", "127.0.0.1:8080")],
        &[("origin", "app://obsidian.md"), ("host", "127.0.0.1:8080")],
        // lair's own UI, opened over the tailnet, on the LAN, and behind an HTTPS proxy.
        &[("origin", "http://desk.tail1234.ts.net:8080"), ("host", "desk.tail1234.ts.net:8080")],
        &[("origin", "http://desk:8080"), ("host", "desk:8080")],
        &[("origin", "http://192.168.1.20:8080"), ("host", "192.168.1.20:8080")],
        &[("origin", "https://lair.example"), ("host", "127.0.0.1:8080"), ("sec-fetch-site", "same-origin")],
    ];
    for headers in local {
        assert_eq!(call_as(&s, THIS, ("OPTIONS", chat.1), headers, None).await.0, StatusCode::NO_CONTENT);
        let (status, _, body) = call_as(&s, THIS, chat, &[headers, &[json][..]].concat(), ask()).await;
        assert!(status == StatusCode::BAD_REQUEST && body.contains("can't see images"), "{headers:?}: {body}");
    }

    // With a token any page may call: it has to present it, even from a machine let in without one.
    let s = state(Some("tok"));
    with_key(&s);
    let secret = "a".repeat(64);
    s.lair
        .peers
        .pairs
        .add(crate::lan::Paired { name: "desk".into(), addr: "192.168.1.30:8080".into(), secret: secret.clone() })
        .unwrap();
    let evil = ("origin", "https://evil.example");
    assert_eq!(call_as(&s, THIS, ("OPTIONS", chat.1), &[evil], None).await.0, StatusCode::NO_CONTENT);
    let (status, headers, _) = call_as(&s, THIS, chat, &[evil, json, ("authorization", "Bearer tok")], ask()).await;
    assert_eq!((status, headers[header::ACCESS_CONTROL_ALLOW_ORIGIN].as_bytes()), (StatusCode::BAD_REQUEST, &b"*"[..]));
    let paired = format!("Bearer {secret}");
    let models = ("GET", "/v1/models");
    let desk = [192, 168, 1, 30];
    assert_eq!(call_as(&s, desk, models, &[("authorization", &paired)], None).await.0, StatusCode::OK);
    assert_eq!(call_as(&s, desk, models, &[evil, ("authorization", &paired)], None).await.0, StatusCode::UNAUTHORIZED);
    // A holder of the token may come by any name.
    let public = [("host", "lair.example"), ("authorization", "Bearer tok")];
    assert_eq!(call_as(&s, THIS, models, &public, None).await.0, StatusCode::OK);
}

#[tokio::test]
async fn another_machine_cannot_spend_a_cloud_key_without_the_token() {
    let s = state(Some("tok"));
    with_key(&s);
    let secret = "b".repeat(64);
    let desk = crate::lan::Paired { name: "desk".into(), addr: "192.168.1.30:8080".into(), secret: secret.clone() };
    s.lair.peers.pairs.add(desk).unwrap();
    let (desk, paired) = ([192, 168, 1, 30], format!("Bearer {secret}"));
    let open = state(None);
    with_key(&open);
    let said = json!([{ "role": "user", "content": "hi" }]);
    // Paired (a tailnet machine is let in by the same line), and on a server open to everyone.
    for (s, auth) in [(&s, paired.as_str()), (&open, "")] {
        let headers = [("content-type", "application/json"), ("authorization", auth)];
        let conv =
            s.lair.store.create(crate::store::Settings { model: Some("gpt-x@acme".into()), ..Default::default() });
        let turn = format!("/lair/v1/conversations/{}/messages", conv.unwrap().id);
        for (path, body) in [
            ("/v1/chat/completions", ask_cloud()),
            ("/v1/completions", json!({ "model": "gpt-x@acme", "prompt": "hi" })),
            ("/v1/messages", json!({ "model": "gpt-x@acme", "max_tokens": 9, "messages": said })),
            ("/api/chat", json!({ "model": "gpt-x@acme", "messages": said })),
            ("/api/generate", json!({ "model": "gpt-x@acme", "prompt": "hi" })),
            (turn.as_str(), json!({ "content": "hi" })),
        ] {
            let (status, _, body) = call_as(s, desk, ("POST", path), &headers, Some(body)).await;
            assert!(status == StatusCode::FORBIDDEN && body.contains("cloud key"), "{path}: {status} {body}");
        }
        let (status, _, list) = call_as(s, desk, ("GET", "/v1/models"), &headers, None).await;
        assert!(status == StatusCode::OK && !list.contains("acme"), "{list}");
    }
    // A turn runs in its own task, which keeps the caller's limits (hybrid routing asks there).
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let lair = s.lair.clone();
    crate::models::without_cloud(async {
        crate::models::spawn(async move {
            let _ = tx.send(lair.models.resolve(Some("gpt-x@acme"), false).is_ok());
            let msg = crate::generation::Msg { role: "user".into(), content: "hi".into(), ..Default::default() };
            let mut events = lair.models.generate("gpt-x@acme", vec![msg], Default::default());
            let _ = tx.send(!matches!(events.recv().await, Some(crate::generation::Event::Failed { .. })));
        });
    })
    .await;
    assert_eq!((rx.recv().await, rx.recv().await), (Some(false), Some(false)));

    // The token is the user's word that this client may.
    let headers = [("content-type", "application/json"), ("authorization", "Bearer tok")];
    let (status, _, body) = call_as(&s, desk, ("POST", "/v1/chat/completions"), &headers, Some(ask_cloud())).await;
    assert!(status == StatusCode::BAD_REQUEST && body.contains("can't see images"), "{body}");
    assert!(call_as(&s, desk, ("GET", "/v1/models"), &headers, None).await.2.contains("gpt-x@acme"));
}

#[tokio::test]
async fn settings_never_give_the_hugging_face_token_back() {
    let s = state(None);
    let patch = json!({ "hfToken": "hf_secret", "memory": false });
    assert_eq!(call(&s, "PATCH", "/lair/v1/settings", None, Some(patch)).await.0, StatusCode::NO_CONTENT);
    let (_, settings) = call(&s, "GET", "/lair/v1/settings", None, None).await;
    assert_eq!(settings["saved"]["hfToken"], json!(true));
    assert!(!settings.to_string().contains("hf_secret"));
    assert_eq!(s.lair.config().hf_token.as_deref(), Some("hf_secret"));
    // The UI sends back what it was shown; that must not replace the token with `true`.
    let echo = json!({ "hfToken": true, "memory": true });
    assert_eq!(call(&s, "PATCH", "/lair/v1/settings", None, Some(echo)).await.0, StatusCode::NO_CONTENT);
    assert_eq!(s.lair.config().hf_token.as_deref(), Some("hf_secret"));
    let (_, memory) = call(&s, "GET", "/lair/v1/memory", None, None).await;
    assert_eq!((memory["enabled"].as_bool(), memory["pieces"].as_u64()), (Some(true), Some(0)));
}

#[tokio::test]
async fn the_verify_command_is_a_setting_the_ui_saves_and_clears() {
    let s = state(None);
    let set = json!({ "verify": "  cargo check  " });
    assert_eq!(call(&s, "PATCH", "/lair/v1/settings", None, Some(set)).await.0, StatusCode::NO_CONTENT);
    let (_, settings) = call(&s, "GET", "/lair/v1/settings", None, None).await;
    assert_eq!(settings["saved"]["verify"], "cargo check");
    assert_eq!(s.lair.config().verify.as_deref(), Some("cargo check"), "what the turn reads");
    assert_eq!(
        call(&s, "PATCH", "/lair/v1/settings", None, Some(json!({ "verify": "" }))).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(s.lair.config().verify.is_none());
}

#[tokio::test]
async fn the_agents_file_edits_are_listed_and_undone_newest_first() {
    let s = state(Some("secret"));
    let t = Some("secret");
    let conv = s.lair.store.create(Default::default()).unwrap().id;
    let ws = s.lair.workspace.clone();
    let file = ws.join("a.txt");
    s.lair.checkpoints.record(&conv, "c1", "write_file", &ws, &json!({ "path": "a.txt" }));
    std::fs::write(&file, "one\n").unwrap();
    s.lair.checkpoints.record(&conv, "c2", "edit_file", &ws, &json!({ "path": "a.txt" }));
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();

    let path = format!("/lair/v1/conversations/{conv}/checkpoints");
    assert_eq!(call(&s, "GET", &path, None, None).await.0, StatusCode::UNAUTHORIZED);
    let (status, edits) = call(&s, "GET", &path, t, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(edits[0]["call"], "c1");
    assert_eq!((edits[0]["path"].as_str(), edits[0]["created"].as_bool()), (Some("a.txt"), Some(true)));
    assert_eq!((edits[1]["call"].as_str(), edits[1]["lines"].as_i64()), (Some("c2"), Some(2)), "{edits}");

    let undo = format!("/lair/v1/conversations/{conv}/undo");
    let (_, r) = call(&s, "POST", &undo, t, Some(json!({}))).await;
    assert_eq!((r["undone"][0]["call"].as_str(), r["error"].is_null()), (Some("c2"), true), "{r}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\n");
    let (_, r) = call(&s, "POST", &undo, t, Some(json!({ "n": 5 }))).await;
    assert_eq!(r["undone"].as_array().map(Vec::len), Some(1), "only what there was: {r}");
    assert!(!file.exists(), "created by the agent, so undo removes it");
    assert_eq!(call(&s, "GET", &path, t, None).await.1, json!([]));
}

#[tokio::test]
async fn slash_commands_are_listed_for_the_composer() {
    let s = state(None);
    let (status, list) = call(&s, "GET", "/lair/v1/commands", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let init = list.as_array().unwrap().iter().find(|c| c["name"] == "init").expect("the built-in /init");
    assert!(
        init["description"].is_string() && init["argumentHint"].is_string() && init.get("body").is_none(),
        "{init}"
    );
}

#[tokio::test]
async fn a_conversation_works_in_the_folder_this_machine_picked() {
    let s = state(None);
    let project = s.lair.workspace.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("a.txt"), "1\n2\n").unwrap();
    let dir = project.canonicalize().unwrap().display().to_string();

    let (status, c) =
        call(&s, "POST", "/lair/v1/conversations", None, Some(json!({ "agent": true, "workspace": dir }))).await;
    assert_eq!((status, c["workspace"].as_str()), (StatusCode::OK, Some(dir.as_str())), "{c}");
    let conv = c["id"].as_str().unwrap().to_owned();
    let bad = json!({ "workspace": "relative/dir" });
    assert_eq!(
        call(&s, "PATCH", &format!("/lair/v1/conversations/{conv}"), None, Some(bad)).await.0,
        StatusCode::BAD_REQUEST
    );
    let (_, w) = call(&s, "GET", &format!("/lair/v1/workspace?conv={conv}"), None, None).await;
    assert_eq!(
        (w["path"].as_str(), w["project"]["suggestions"].as_array().map(Vec::len)),
        (Some(dir.as_str()), Some(3)),
        "{w}"
    );

    // Another machine can't point the agent anywhere.
    let req = Request::builder()
        .method("POST")
        .uri("/lair/v1/conversations")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "workspace": dir }).to_string()))
        .unwrap();
    let app = router(s.clone()).layer(MockConnectInfo(SocketAddr::from(([10, 0, 0, 2], 9))));
    assert_eq!(app.oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);

    // Edits there list relative to it, show as a diff, and hunks and files go back.
    s.lair.checkpoints.record(&conv, "c1", "edit_file", &project, &json!({ "path": "a.txt" }));
    std::fs::write(project.join("a.txt"), "one\n2\n").unwrap();
    let (_, ch) = call(&s, "GET", &format!("/lair/v1/conversations/{conv}/changes/c1"), None, None).await;
    assert_eq!(
        (ch["path"].as_str(), ch["before"].as_str(), ch["after"].as_str()),
        (Some("a.txt"), Some("1\n2\n"), Some("one\n2\n"))
    );
    let reject = json!({ "call": "c1", "before": "1\n2", "after": "one\n2", "line": 0 });
    let r = call(&s, "POST", &format!("/lair/v1/conversations/{conv}/reject"), None, Some(reject)).await;
    assert_eq!(r.0, StatusCode::NO_CONTENT, "{:?}", r.1);
    assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap(), "1\n2\n");
    let (_, files) = call(&s, "GET", &format!("/lair/v1/conversations/{conv}/changes"), None, None).await;
    assert_eq!(files[0]["path"], "a.txt");
    std::fs::write(project.join("a.txt"), "changed").unwrap();
    let revert = json!({ "path": "a.txt" });
    assert_eq!(
        call(&s, "POST", &format!("/lair/v1/conversations/{conv}/revert"), None, Some(revert.clone())).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(std::fs::read_to_string(project.join("a.txt")).unwrap(), "1\n2\n");
    assert_eq!(
        call(&s, "POST", &format!("/lair/v1/conversations/{conv}/revert"), None, Some(revert)).await.0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn the_hud_audit_and_escalate_routes_answer_behind_the_token() {
    let s = state(Some("secret"));
    let t = Some("secret");
    for path in ["/lair/v1/status", "/lair/v1/audit", "/lair/v1/escalate?model=x"] {
        assert_eq!(call(&s, "GET", path, None, None).await.0, StatusCode::UNAUTHORIZED, "{path}");
    }
    let (status, hud) = call(&s, "GET", "/lair/v1/status", t, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((hud["node"].as_str(), hud["peers"].as_u64()), (Some("test"), Some(0)), "{hud}");
    assert!(hud["loaded"].is_array() && hud["egress"]["badge"].is_string() && hud["egress"]["left"].is_boolean());
    assert_eq!(hud["egress"]["tally"].as_array().map(Vec::len), Some(6), "{hud}");
    assert!(hud["cost"]["reference"].is_string() && hud["egress"]["offline"].is_boolean(), "{hud}");
    let (status, audit) = call(&s, "GET", "/lair/v1/audit?n=5", t, None).await;
    assert!(status == StatusCode::OK && audit["entries"].is_array(), "{audit}");
    // Nothing bigger than the largest chat model, nor anything at all without models.
    let largest = crate::models::bigger(&s.lair.models.list(), "").map(|m| m.id.clone()).unwrap_or_default();
    let (status, _) = call(&s, "GET", &format!("/lair/v1/escalate?model={largest}"), t, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
#[ignore = "needs LAIR_TEST_MODEL=/path/to/model.gguf"]
async fn a_chat_completion_with_a_real_model() {
    let _alone = crate::engine::tests::REAL_MODEL.lock().await;
    let s = state(None);
    let model = chat_model(&s);
    let body = json!({
        "model": "auto",
        "messages": [{ "role": "user", "content": "Name a colour, as JSON with the key \"colour\"." }],
        "response_format": { "type": "json_object" },
        "max_tokens": 60
    });
    let (status, v) = call(&s, "POST", "/v1/chat/completions", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["model"].as_str(), Some(model.as_str()), "auto names the model that answered");
    assert!(v["lair"]["model_choice"].is_string(), "{v}");
    let content: Value = serde_json::from_str(v["choices"][0]["message"]["content"].as_str().unwrap()).unwrap();
    assert!(content.is_object(), "{content}");
    assert!(v["usage"]["completion_tokens"].as_u64().unwrap() > 0 && v["timings"]["predicted_per_second"].is_number());

    let stream = json!({
        "messages": [{ "role": "user", "content": "Say hi." }],
        "stream": true, "stream_options": { "include_usage": true }, "max_tokens": 8
    });
    let (status, text) = call(&s, "POST", "/v1/chat/completions", None, Some(stream)).await;
    let text = text.as_str().unwrap();
    assert_eq!(status, StatusCode::OK);
    let usage = text.lines().filter(|l| l.contains("\"usage\"")).count();
    assert!(usage == 1 && text.trim_end().ends_with("data: [DONE]"), "{text}");

    let plain = json!({ "prompt": "The capital of France is", "max_tokens": 6 });
    let (status, v) = call(&s, "POST", "/v1/completions", None, Some(plain)).await;
    assert!(status == StatusCode::OK && v["choices"][0]["text"].as_str().unwrap().contains("Paris"), "{v}");

    let gen_req = json!({ "model": model, "prompt": "Say hi.", "stream": false, "keep_alive": 0,
                          "options": { "num_predict": 8 } });
    let (status, v) = call(&s, "POST", "/api/generate", None, Some(gen_req)).await;
    assert!(status == StatusCode::OK && v["eval_duration"].as_u64().unwrap() > 0, "{v}");
    let (_, ps) = call(&s, "GET", "/api/ps", None, None).await;
    let in_memory = ps["models"].as_array().unwrap().iter().any(|m| m["name"] == model.as_str());
    assert!(!in_memory, "keep_alive 0 unloads after the reply: {ps}");
    let (_, tags) = call(&s, "GET", "/api/tags", None, None).await;
    assert!(!tags["models"][0]["details"]["quantization_level"].as_str().unwrap().is_empty(), "{tags}");
}

#[tokio::test]
#[ignore = "needs LAIR_TEST_EMBED_MODEL=/path/to/embedding-model.gguf"]
async fn embeddings_and_memory_with_a_real_model() {
    let _alone = crate::engine::tests::REAL_MODEL.lock().await;
    let s = state(None);
    let body = json!({ "input": ["sourdough bread", "baking bread at home"], "encoding_format": "base64" });
    let (status, v) = call(&s, "POST", "/v1/embeddings", None, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert!(
        v["data"][1]["embedding"].as_str().unwrap().len() > 100 && v["usage"]["prompt_tokens"].as_u64().unwrap() > 0
    );
    let (status, v) = call(&s, "POST", "/api/embed", None, Some(json!({ "input": "hello" }))).await;
    assert!(status == StatusCode::OK && v["embeddings"][0].as_array().unwrap().len() > 100, "{v}");

    // A chat about bread is remembered and found again by meaning, in other words.
    let store = &s.lair.store;
    let bread = store.create(Default::default()).unwrap();
    let say = |conv: &str, role: &str, text: &str| {
        let m = crate::store::Message { role: role.into(), content: text.into(), ..Default::default() };
        store.append(conv, &m).unwrap();
    };
    say(&bread.id, "user", "My sourdough starter needs feeding every twelve hours with rye flour.");
    let other = store.create(Default::default()).unwrap();
    say(&other.id, "user", "The quarterly tax filing deadline for the company is in April.");
    std::fs::write(s.lair.workspace.join("gpu-notes.md"), "The workstation has an RTX 3060 with 12 GB of VRAM.")
        .unwrap();
    crate::memory::sync(&s.lair).unwrap();
    crate::memory::sync(&s.lair).unwrap();
    let (_, m) = call(&s, "GET", "/lair/v1/memory", None, None).await;
    assert_eq!(m["pieces"].as_u64(), Some(3), "indexing twice adds nothing: {m}");

    let hits = crate::memory::recall(&s.lair, "how often do I feed my bread culture?", None, 3).await.unwrap();
    assert!(hits.is_empty() || hits[0].similarity.is_none(), "nothing is embedded yet, so only words can match");
    // The indexer embeds what is pending; here by hand, through the same search route afterwards.
    let model = s.lair.models.embedder().unwrap();
    let pending = store.pending_chunks(&model, 16).unwrap();
    let (ids, texts): (Vec<i64>, Vec<String>) = pending.into_iter().unzip();
    let (vectors, _) = s.lair.models.embed(&model, texts).await.unwrap();
    store.set_vectors(&model, &ids.into_iter().zip(vectors).collect::<Vec<_>>()).unwrap();

    let (status, hits) =
        call(&s, "GET", "/lair/v1/memory/search?q=how+often+do+I+feed+my+bread+culture", None, None).await;
    assert_eq!(status, StatusCode::OK, "{hits}");
    assert_eq!(hits[0]["ref"].as_str(), Some(bread.id.as_str()), "{hits}");
    assert!(hits[0]["similarity"].as_f64().unwrap() > 0.45, "{hits}");
    let (_, hits) = call(&s, "GET", "/lair/v1/memory/search?q=which+graphics+card+is+in+my+computer", None, None).await;
    assert_eq!((hits[0]["source"].as_str(), hits[0]["ref"].as_str()), (Some("file"), Some("gpu-notes.md")), "{hits}");

    store.delete(&bread.id).unwrap();
    let (_, m) = call(&s, "GET", "/lair/v1/memory", None, None).await;
    assert_eq!(m["pieces"].as_u64(), Some(2), "a deleted chat is forgotten");
    assert_eq!(call(&s, "DELETE", "/lair/v1/memory", None, None).await.0, StatusCode::NO_CONTENT);
    let (_, m) = call(&s, "GET", "/lair/v1/memory", None, None).await;
    assert_eq!(m["pieces"].as_u64(), Some(0));
}

/// A request to `/lair/v1/node` from `ip`, as another node asks it.
async fn ask_node(s: &Arc<AppState>, ip: [u8; 4], bearer: Option<&str>) -> StatusCode {
    let mut req = Request::builder().uri("/lair/v1/node");
    if let Some(t) = bearer {
        req = req.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let app = router(s.clone()).layer(MockConnectInfo(SocketAddr::from((ip, 9))));
    app.oneshot(req.body(Body::empty()).unwrap()).await.unwrap().status()
}

#[tokio::test]
async fn on_the_lan_only_a_paired_node_gets_in_and_a_code_pairs_once() {
    let lan = |token: Option<&str>| {
        let mut s = Arc::into_inner(state(token)).unwrap();
        s.lan = true;
        Arc::new(s)
    };
    let (here, other) = ([127, 0, 0, 1], [192, 168, 1, 30]);
    let open = lan(None);
    assert_eq!(ask_node(&open, here, None).await, StatusCode::OK, "this machine needs nothing");
    assert_eq!(ask_node(&open, other, None).await, StatusCode::UNAUTHORIZED, "another one does");

    // A listens for real, so B's server can send it the code; B has no secret, nor A's token.
    let a = lan(Some("tok"));
    let b = state(None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
    let app = router(a.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });

    assert_eq!(call(&a, "POST", "/lair/v1/pair/code", None, Some(json!({}))).await.0, StatusCode::UNAUTHORIZED);
    let no_json = call(&a, "POST", "/lair/v1/pair/code", Some("tok"), None).await.0;
    assert_eq!(no_json, StatusCode::UNSUPPORTED_MEDIA_TYPE, "a page can't issue codes with a simple POST");
    let (status, shown) = call(&a, "POST", "/lair/v1/pair/code", Some("tok"), Some(json!({}))).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let code = shown["code"].as_str().unwrap().to_owned();
    let pair = |code: &str| json!({ "code": code, "node": at });
    let wrong = if code == "000000" { "000001" } else { "000000" };
    assert_eq!(call(&b, "POST", "/lair/v1/pair", None, Some(pair(wrong))).await.0, StatusCode::BAD_GATEWAY);
    let (status, paired) = call(&b, "POST", "/lair/v1/pair", None, Some(pair(&code))).await;
    assert_eq!((status, paired["name"].as_str()), (StatusCode::OK, Some("test")), "{paired}");
    assert_eq!(call(&b, "POST", "/lair/v1/pair", None, Some(pair(&code))).await.0, StatusCode::BAD_GATEWAY, "used up");

    let (theirs, ours) = (b.lair.peers.pairs.list(), a.lair.peers.pairs.list());
    assert_eq!((theirs.len(), ours.len()), (1, 1));
    assert_eq!((theirs[0].addr.as_str(), ours[0].addr.as_str()), (at.as_str(), "127.0.0.1:8080"));
    let secret = theirs[0].secret.clone();
    assert_eq!(ours[0].secret, secret, "both keep the same secret");
    assert_eq!(shown["expires_in"], 300);

    assert_eq!(call(&a, "GET", "/lair/v1/pair", None, None).await.0, StatusCode::UNAUTHORIZED);
    let (status, listed) = call(&a, "GET", "/lair/v1/pair", Some("tok"), None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!((listed["lan"].as_bool(), listed["seen"].as_array().map(Vec::len)), (Some(true), Some(0)));
    assert_eq!(listed["paired"], json!([{ "name": "test", "addr": "127.0.0.1:8080" }]));
    assert!(!listed.to_string().contains(&secret), "the browser never gets a secret");
    assert_eq!(ask_node(&a, here, Some(&secret)).await, StatusCode::OK, "from where it was paired");
    let elsewhere = ask_node(&a, other, Some(&secret)).await;
    assert_eq!(elsewhere, StatusCode::UNAUTHORIZED, "a secret is only good from where it was paired");
    assert_eq!(ask_node(&a, other, Some("tok")).await, StatusCode::OK);
    assert_eq!(ask_node(&a, here, Some(&secret[1..])).await, StatusCode::UNAUTHORIZED);
    assert_eq!(ask_node(&a, here, None).await, StatusCode::UNAUTHORIZED, "the token still guards this machine");

    assert_eq!(call(&a, "DELETE", "/lair/v1/pair/test", Some("tok"), None).await.0, StatusCode::NO_CONTENT);
    assert_eq!(ask_node(&a, here, Some(&secret)).await, StatusCode::UNAUTHORIZED, "forgotten at once");
    assert_eq!(call(&a, "DELETE", "/lair/v1/pair/test", Some("tok"), None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(call(&a, "GET", "/lair/v1/pair", Some("tok"), None).await.1["paired"], json!([]));
}

#[tokio::test]
async fn the_workspace_route_reports_git_state_only_inside_a_checkout() {
    let s = state(Some("secret"));
    let t = Some("secret");
    assert_eq!(call(&s, "GET", "/lair/v1/workspace", None, None).await.0, StatusCode::UNAUTHORIZED);
    let ws = s.lair.workspace.clone();
    // Its own repo, so a checkout around the temp dir can't answer for it.
    let git = |args: &[&str]| {
        std::process::Command::new("git").arg("-C").arg(&ws).args(args).output().map(|o| o.status.success())
    };
    let (status, body) = call(&s, "GET", "/lair/v1/workspace", t, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["path"].as_str(), Some(ws.display().to_string().as_str()), "{body}");
    if !matches!(git(&["init", "-q", "-b", "main"]), Ok(true)) {
        return; // no git on this machine
    }
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    assert!(matches!(git(&["add", "a.txt"]), Ok(true)));
    let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "commit", "-qm", "a"];
    assert!(matches!(git(&commit), Ok(true)));
    std::fs::write(ws.join("a.txt"), "two\nthree\n").unwrap();
    let (_, body) = call(&s, "GET", "/lair/v1/workspace", t, None).await;
    assert_eq!(body["branch"].as_str(), Some("main"), "{body}");
    assert_eq!(
        (body["added"].as_u64(), body["removed"].as_u64(), body["files"].as_u64()),
        (Some(2), Some(1), Some(1)),
        "{body}"
    );
}

/// One request with a raw body and content type; the response's status, headers and bytes.
async fn call_bytes(
    s: &Arc<AppState>,
    path: &str,
    kind: &str,
    body: Vec<u8>,
) -> (StatusCode, header::HeaderMap, Vec<u8>) {
    let req = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::AUTHORIZATION, "Bearer secret")
        .header(header::CONTENT_TYPE, kind)
        .body(Body::from(body))
        .unwrap();
    let app = router(s.clone()).layer(MockConnectInfo(SocketAddr::from(([127, 0, 0, 1], 9))));
    let resp = app.oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, axum::body::to_bytes(resp.into_body(), 64 << 20).await.unwrap().to_vec())
}

fn multipart(fields: &[(&str, &[u8])]) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(format!("--b\r\nContent-Disposition: form-data; name=\"{name}\"").as_bytes());
        if *name == "file" {
            body.extend_from_slice(b"; filename=\"a.wav\"");
        }
        body.extend_from_slice(b"\r\n\r\n");
        body.extend_from_slice(value);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"--b--\r\n");
    ("multipart/form-data; boundary=b".into(), body)
}

#[tokio::test]
async fn audio_routes_refuse_what_they_cant_use_before_any_model_runs() {
    let s = state(Some("secret"));
    let t = Some("secret");
    assert_eq!(call(&s, "GET", "/lair/v1/voice", None, None).await.0, StatusCode::UNAUTHORIZED);
    let (status, v) = call(&s, "GET", "/lair/v1/voice", t, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["suggested"]["stt"]["repo"], crate::voice::STT_REPO, "{v}");
    // webm (what MediaRecorder makes) isn't decoded here; the app sends raw PCM instead.
    let (status, _, body) =
        call_bytes(&s, "/lair/v1/audio/transcriptions", "audio/webm", b"\x1aE\xdf\xa3....".to_vec()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", String::from_utf8_lossy(&body));
    let (status, _, _) = call_bytes(&s, "/lair/v1/audio/transcriptions", "audio/pcm", vec![0; 5]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (kind, form) = multipart(&[("model", b"whisper-1")]);
    let (status, _, body) = call_bytes(&s, "/v1/audio/transcriptions", &kind, form).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", String::from_utf8_lossy(&body));
    assert!(String::from_utf8_lossy(&body).contains("`file`"));
    let (status, v) =
        call(&s, "POST", "/v1/audio/speech", t, Some(json!({ "input": "hi", "response_format": "mp3" }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    let (status, _) = call(&s, "POST", "/lair/v1/audio/speech", t, Some(json!({ "text": "  " }))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    if v_has(&s, "stt") {
        return; // a speech model is installed for the real-model test; the rest is about having none
    }
    let wav = crate::voice::wav(&[0.0; 1600], 16_000);
    let (kind, form) = multipart(&[("file", &wav)]);
    let (status, _, body) = call_bytes(&s, "/v1/audio/transcriptions", &kind, form).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(&body).contains("Settings → Voice"));
}

fn v_has(s: &AppState, kind: &str) -> bool {
    let kind = if kind == "stt" { crate::engine::Speech::Stt } else { crate::engine::Speech::Tts };
    s.lair.models.speech_model(kind, None).is_some()
}

#[tokio::test]
#[ignore = "needs LAIR_TEST_ASR_MODEL and LAIR_TEST_TTS_MODEL"]
async fn speech_comes_back_as_pcm_and_is_heard_back_through_the_api() {
    let _one = crate::engine::tests::REAL_MODEL.lock().await;
    let s = state(Some("secret"));
    let (status, v) = call(&s, "GET", "/lair/v1/voice", Some("secret"), None).await;
    assert!(status.is_success() && v["stt"].is_string() && v["tts"].is_string(), "{v}");
    let say = json!({ "text": "Open the readme file.", "lang": "en" }).to_string().into_bytes();
    let (status, headers, pcm) = call_bytes(&s, "/lair/v1/audio/speech", "application/json", say).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&pcm));
    let rate: u32 = headers["x-sample-rate"].to_str().unwrap().parse().unwrap();
    let samples = crate::voice::pcm_from_bytes(&pcm).unwrap();
    assert!(samples.len() as u32 > rate, "under a second of audio");
    let (kind, form) = multipart(&[("file", &crate::voice::wav(&samples, rate)), ("response_format", b"text")]);
    let (status, _, text) = call_bytes(&s, "/v1/audio/transcriptions", &kind, form).await;
    let text = String::from_utf8_lossy(&text).to_lowercase();
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("readme"), "heard {text:?}");
}
