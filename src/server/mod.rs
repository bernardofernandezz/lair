use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, DefaultBodyLimit, OriginalUri, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rust_embed::RustEmbed;
use serde_json::json;

use crate::lair::Lair;
use crate::util::constant_time_eq;

#[derive(RustEmbed)]
#[folder = "web/dist"]
#[allow_missing = true]
struct AssetsUi;

mod anthropic;
mod core;
mod native;
mod ollama;
mod openai;
mod pair;
mod settings;
mod tasks;
#[cfg(test)]
pub(crate) mod tests;
mod voice;

/// Chat API requests carry images inline as base64, so they get more room than axum's 2 MB default.
const API_BODY: usize = 32 * 1024 * 1024;

/// How often other lair nodes on the tailnet are looked for.
const PEER_REFRESH: std::time::Duration = std::time::Duration::from_secs(60);
/// How often idle models past their keep-alive are unloaded and new speed measurements saved.
const HOUSEKEEPING: std::time::Duration = std::time::Duration::from_secs(5);

pub struct AppState {
    pub lair: Arc<Lair>,
    token: Option<String>,
    /// Where the server listens; the settings UI warns when other machines can't reach it.
    pub addr: String,
    /// `--lan`: announced on the local network, where only paired nodes get in without the token.
    pub lan: bool,
}

/// Every route: the APIs behind the token check, and the web UI for the rest.
fn router(state: Arc<AppState>) -> Router {
    let auth = middleware::from_fn_with_state(state.clone(), require_token);
    let cors_layer = middleware::from_fn(cors);
    let v1 = Router::new()
        .route("/models", get(openai::models))
        .route("/models/{id}", get(openai::model))
        .route("/chat/completions", post(openai::chat_completions))
        .route("/completions", post(openai::completions))
        .route("/embeddings", post(openai::embeddings))
        .route("/messages", post(anthropic::messages))
        .route("/messages/count_tokens", post(anthropic::count_tokens))
        .route("/assets/{*id}", get(asset_file))
        .route("/session", post(create_session))
        .merge(voice::openai())
        .route_layer(auth.clone())
        .fallback(no_route)
        .layer(DefaultBodyLimit::max(API_BODY))
        .layer(cors_layer.clone());
    let ollama = ollama::routes()
        .route_layer(auth.clone())
        .fallback(no_route)
        .layer(DefaultBodyLimit::max(API_BODY))
        .layer(cors_layer);
    let native = native::routes(&state).route_layer(auth).merge(pair::open()).fallback(no_route);
    let apis = Router::new().nest("/v1", v1).nest("/api", ollama).nest("/lair/v1", native);
    apis.layer(middleware::from_fn_with_state(state.clone(), no_websites)).fallback(web_ui).with_state(state)
}

fn save_bench(lair: &Lair) {
    if let Some(measured) = lair.models.unsaved_bench()
        && let Err(e) = measured.save(&lair.store)
    {
        eprintln!("saving the measured speeds failed: {e:#}");
    }
}

pub async fn run(lair: Lair, token: Option<String>, addr: String, lan: bool) -> anyhow::Result<()> {
    let state = Arc::new(AppState { lair: Arc::new(lair), token, addr: addr.clone(), lan });
    let lair = state.lair.clone();
    if lan {
        match lair.peers.start_lan(&lair.node_name()) {
            Ok(()) => eprintln!("announced on the local network; pair another node with `lair pair`"),
            Err(e) => eprintln!("warning: can't use the local network (mDNS): {e:#}"),
        }
    }
    tokio::spawn(async move {
        loop {
            lair.peers.refresh(&lair.node_name(), &lair.config().peers).await;
            tokio::time::sleep(PEER_REFRESH).await;
        }
    });
    let lair = state.lair.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(HOUSEKEEPING).await;
            lair.models.reap();
            save_bench(&lair);
        }
    });
    tokio::spawn(crate::memory::run(state.lair.clone()));
    let lair = state.lair.clone();
    let app = router(state);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!("listening on http://{addr}");
    let stop = async move {
        shutdown().await;
        lair.stopping.send_replace(true);
        save_bench(&lair);
    };
    let server =
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).with_graceful_shutdown(stop);
    tokio::select! {
        r = server => r?,
        // Other streams (a peer's generation, keep-alives) don't end on their own; don't wait on them long.
        _ = async { shutdown().await; tokio::time::sleep(std::time::Duration::from_secs(3)).await } => {}
    }
    Ok(())
}

/// Lets the desktop window stop the server the same way Ctrl+C does when it closes.
pub static STOP: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Resolves on Ctrl+C, SIGTERM (what `docker stop` sends) or [`STOP`].
async fn shutdown() {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminated() => {}
        _ = STOP.notified() => {}
    }
    println!("shutting down");
}

#[cfg(unix)]
pub(crate) async fn terminated() {
    let mut term =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler installs");
    term.recv().await;
}

/// Windows has no SIGTERM: Ctrl+C is the only way to ask it to stop.
#[cfg(not(unix))]
pub(crate) async fn terminated() {
    std::future::pending().await
}

/// Whether a page of some website sent this, or may have. A browser puts the page's origin on every POST and
/// on what crosses origins, and the page can't change it; SDKs, curl and servers send none. Not a website:
/// lair's own UI, what runs on this machine (localhost, browser extensions, desktop apps), and another port
/// of the machine lair was reached at.
fn from_website(headers: &HeaderMap) -> bool {
    // The browser's own word that the page came from this server, whatever a TLS proxy between made of `Host`.
    if headers.get("sec-fetch-site").is_some_and(|v| v == "same-origin") {
        return false;
    }
    let url = |s: &str| reqwest::Url::parse(s).ok();
    let here = headers.get(header::HOST).and_then(|h| h.to_str().ok()).and_then(|h| url(&format!("http://{h}")));
    let here = here.as_ref().and_then(|h| h.host_str());
    let Some(origin) = headers.get(header::ORIGIN) else {
        // A GET from a page of the same origin carries none, and a website can point its own name at this
        // machine to be that (DNS rebinding): then the name is all that tells it.
        return here.is_some_and(|name| !own_name(name));
    };
    // "null" doesn't parse: a sandboxed frame or a local file, which any page can make.
    let Some(origin) = origin.to_str().ok().and_then(url) else { return true };
    if !matches!(origin.scheme(), "http" | "https") {
        return false; // chrome-extension://, app://, vscode-webview://… : installed, not visited
    }
    let page = origin.host_str().unwrap_or_default();
    if page == "localhost" || page.ends_with(".localhost") {
        return false;
    }
    if ip(page).is_some_and(|ip| ip.is_loopback() || ip.is_unspecified()) {
        return false;
    }
    !(here == Some(page) && own_name(page))
}

fn ip(host: &str) -> Option<std::net::IpAddr> {
    host.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok().map(|ip| ip.to_canonical())
}

/// Whether no website can be at `host`: an address can't be pointed elsewhere, and these names aren't sold.
fn own_name(host: &str) -> bool {
    const PRIVATE: &[&str] =
        &[".localhost", ".localdomain", ".ts.net", ".local", ".lan", ".home", ".internal", ".home.arpa"];
    ip(host).is_some() || !host.contains('.') || PRIVATE.iter().any(|s| host.ends_with(s))
}

/// Without a token, a website the user visits could ask their browser to call lair: to read chats, run
/// the models, or spend a cloud key. Runs outside `cors`, so the page can't even read the refusal. With a
/// token there is nothing to check here, as a page doesn't know it; see [`require_token`].
async fn no_websites(State(s): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if s.token.is_none() && from_website(req.headers()) {
        return Dialect::of(req.uri().path()).error(
            StatusCode::FORBIDDEN,
            "websites, and requests to lair at a public name, need its token: start lair with --token and send it"
                .into(),
        );
    }
    next.run(req).await
}

/// Allows browser-based local clients (Open WebUI, custom frontends) to call `/v1` and `/api` from
/// another origin. Runs outside `require_token` because browsers never send credentials on preflight.
async fn cors(req: Request, next: Next) -> Response {
    let mut resp =
        if req.method() == Method::OPTIONS { StatusCode::NO_CONTENT.into_response() } else { next.run(req).await };
    let h = resp.headers_mut();
    h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
    h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, POST, DELETE, OPTIONS"));
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("authorization, content-type, x-api-key, anthropic-version"),
    );
    h.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("86400"));
    resp
}

/// With a token set, a request needs it, unless it comes from a machine in this node's tailnet or a
/// node paired with this one. With `--lan`, every request from another machine needs one of those.
///
/// The user's cloud keys take more than that: only this machine and token holders reach cloud models.
async fn require_token(
    State(s): State<Arc<AppState>>,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let here = from.ip().to_canonical().is_loopback();
    let mut holds_token = false;
    if s.token.is_some() || (s.lan && !here) {
        let want = s.token.as_deref().unwrap_or_default().as_bytes();
        let bearer = req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            // Clients of the Anthropic API send their key in `x-api-key`.
            .or_else(|| req.headers().get("x-api-key").and_then(|v| v.to_str().ok()))
            .unwrap_or("");
        // GLTF textures are fetched by <img>, which cannot send Authorization, so the UI also holds
        // the token in an HttpOnly cookie; its Path=/v1/assets keeps browsers from sending it elsewhere.
        let cookie = cookie_value(&req, "lair_asset").unwrap_or_default();
        holds_token = !want.is_empty()
            && (constant_time_eq(bearer.as_bytes(), want) || constant_time_eq(cookie.as_bytes(), want));
        // A website open on a trusted machine is not that machine.
        let ok = holds_token
            || (!from_website(req.headers())
                && (s.lair.peers.pairs.trusts(bearer, from.ip())
                    || (s.lair.config().trust_tailnet() && s.lair.peers.trusts(from.ip()).await)));
        if !ok {
            // Nested routers see their own part of the path; the dialect is in the whole of it.
            let path = req.extensions().get::<OriginalUri>().map_or(req.uri().path(), |u| u.path());
            return Dialect::of(path).error(StatusCode::UNAUTHORIZED, "invalid or missing token".into());
        }
    }
    if here || holds_token { next.run(req).await } else { crate::models::without_cloud(next.run(req)).await }
}

fn cookie_value(req: &Request, name: &str) -> Option<String> {
    let raw = req.headers().get(header::COOKIE)?.to_str().ok()?;
    for part in raw.split(';') {
        if let Some((key, value)) = part.trim().split_once('=')
            && key == name
        {
            return percent_decode(value);
        }
    }
    None
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Serves the embedded single-page app; unknown paths get index.html so client routes work.
async fn web_ui(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    match AssetsUi::get(path).or_else(|| AssetsUi::get("index.html")) {
        Some(f) => ([(header::CONTENT_TYPE, f.metadata.mimetype().to_owned())], f.data).into_response(),
        None => error(StatusCode::NOT_FOUND, "web UI not built: run `bun install && bun run build` in web/"),
    }
}

async fn asset_file(State(s): State<Arc<AppState>>, Path(id): Path<String>) -> Response {
    let Some(path) = s.lair.assets.resolve(&id) else {
        return error(StatusCode::NOT_FOUND, "asset not found");
    };
    match tokio::fs::read(&path).await {
        Ok(data) => {
            let mime = mime_guess::from_path(&path).first_or_octet_stream();
            (
                [
                    (header::CONTENT_TYPE, mime.essence_str().to_owned()),
                    (header::CACHE_CONTROL, "private, max-age=3600".to_owned()),
                ],
                data,
            )
                .into_response()
        }
        Err(e) => error(StatusCode::NOT_FOUND, format!("cannot read asset: {e}")),
    }
}

/// Exchanges the Bearer token for the HttpOnly cookie used by GLTF texture loads.
async fn create_session(State(s): State<Arc<AppState>>) -> Response {
    match &s.token {
        None => StatusCode::NO_CONTENT.into_response(),
        Some(t) => {
            let cookie =
                format!("lair_asset={}; HttpOnly; SameSite=Strict; Path=/v1/assets; Max-Age=604800", percent_encode(t));
            ([(header::SET_COOKIE, cookie)], StatusCode::NO_CONTENT).into_response()
        }
    }
}

async fn no_route(OriginalUri(uri): OriginalUri) -> Response {
    Dialect::of(uri.path()).error(StatusCode::NOT_FOUND, "no such API route".into())
}

/// The API a route belongs to, which decides how its errors are worded: clients of each read only their own.
#[derive(Clone, Copy)]
enum Dialect {
    /// `/v1` and lair's own API.
    OpenAi,
    Ollama,
    Anthropic,
}

impl Dialect {
    fn of(path: &str) -> Self {
        if path.starts_with("/api/") {
            Self::Ollama
        } else if path == "/v1/messages" || path.starts_with("/v1/messages/") {
            Self::Anthropic
        } else {
            Self::OpenAi
        }
    }

    fn error(self, status: StatusCode, message: String) -> Response {
        let body = match self {
            Self::OpenAi => json!({ "error": { "message": message } }),
            Self::Ollama => json!({ "error": message }),
            Self::Anthropic => {
                let kind = match status {
                    StatusCode::NOT_FOUND => "not_found_error",
                    StatusCode::BAD_REQUEST => "invalid_request_error",
                    StatusCode::UNAUTHORIZED => "authentication_error",
                    StatusCode::FORBIDDEN => "permission_error",
                    _ => "api_error",
                };
                json!({ "type": "error", "error": { "type": kind, "message": message } })
            }
        };
        (status, Json(body)).into_response()
    }
}

fn error(status: StatusCode, msg: impl ToString) -> Response {
    Dialect::OpenAi.error(status, msg.to_string())
}

/// A failed API call. Any error becomes a 500; [`bad`] and [`missing`] say whose fault it was.
pub struct ApiError(StatusCode, String);

type ApiResult<T> = Result<T, ApiError>;

impl<E: Into<anyhow::Error>> From<E> for ApiError {
    fn from(e: E) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{:#}", e.into()))
    }
}

impl ApiError {
    /// The error worded the way `d`'s clients read errors.
    fn to(self, d: Dialect) -> Response {
        d.error(self.0, self.1)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        self.to(Dialect::OpenAi)
    }
}

/// The request itself was wrong: 400 with the reason.
fn bad(e: impl Into<anyhow::Error>) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, format!("{:#}", e.into()))
}

fn missing(what: impl ToString) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, what.to_string())
}

pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
