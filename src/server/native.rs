//! lair's own API, under `/lair/v1`: conversations and their turns, skills, attachments, and what
//! other nodes ask of this one.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Multipart, OriginalUri, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::{ApiError, ApiResult, AppState, bad, missing, settings};
use crate::agent::Decision;
use crate::attach;
use crate::generation::{Msg, Params};
use crate::peers::NodeInfo;
use crate::skills::{Manifest, Skill, install, slug};
use crate::store::{Conversation, Hit, Settings};
use crate::turn;
use crate::{download, hub, memory as mem};

type S = State<Arc<AppState>>;

/// One stream item as a server-sent event; see [`crate::sse`].
fn sse(item: &impl Serialize) -> axum::response::sse::Event {
    let (name, data) = crate::sse::frame(item);
    axum::response::sse::Event::default().event(name).data(data)
}

pub fn routes(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    // Hardware, suggestions, downloads and installed models of any node: see [`on_node`].
    let per_node = Router::new()
        .route("/hub/hardware", get(hub_hardware))
        .route("/hub/suggested", get(hub_suggested))
        .route("/hub/search", get(hub_search))
        .route("/hub/files", get(hub_files))
        .route("/hub/downloads", get(hub_downloads).post(hub_download).delete(hub_cancel))
        .route("/models", get(models))
        .route("/models/{id}", axum::routing::delete(remove_model))
        .route("/models/{id}/load", post(load_model))
        .route("/models/{id}/unload", post(unload_model))
        .route_layer(middleware::from_fn_with_state(state.clone(), on_node));
    Router::new()
        .route("/conversations", get(list).post(create))
        .route("/conversations/search", get(search))
        .route("/conversations/{id}", get(read).patch(update).delete(remove))
        .route("/conversations/{id}/messages", post(send))
        .route("/conversations/{id}/checkpoints", get(checkpoints))
        .route("/conversations/{id}/undo", post(undo))
        .route("/conversations/{id}/compact", post(compact))
        .route("/conversations/{id}/changes", get(changes))
        .route("/conversations/{id}/changes/{call}", get(change))
        .route("/conversations/{id}/reject", post(reject))
        .route("/conversations/{id}/revert", post(revert))
        .route("/folder/pick", post(pick_folder))
        .route("/escalate", get(escalate))
        .route("/status", get(status))
        .route("/workspace", get(workspace))
        .route("/audit", get(audit_log))
        .route("/approvals/{id}", post(approve))
        .route("/node", get(node))
        .route("/generate", post(generate))
        .route("/commands", get(commands))
        .route("/skills", get(skills).post(create_skill))
        .route("/skills/index", get(skills_index))
        .route("/skills/install", post(install_skill))
        .route("/skills/upload", post(upload_skill))
        .route("/skills/{id}", put(save_skill).patch(toggle_skill).delete(remove_skill))
        .route("/files", get(file_types).post(upload_file))
        .route("/files/{id}", get(file))
        .merge(per_node)
        .route("/memory", get(memory).delete(forget))
        .route("/memory/search", get(memory_search))
        .merge(super::voice::routes())
        .layer(DefaultBodyLimit::max(attach::MAX_UPLOAD + 64 * 1024))
        .merge(settings::routes())
        .merge(super::pair::routes())
        .merge(super::tasks::routes())
}

async fn list(State(s): S) -> ApiResult<Json<Vec<Conversation>>> {
    Ok(Json(s.lair.store.list()?))
}

async fn create(
    State(s): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Json(mut settings): Json<Settings>,
) -> ApiResult<Json<Conversation>> {
    settings.workspace = settings.workspace.map(|w| local_folder(from, &w)).transpose()?;
    Ok(Json(s.lair.store.create(settings)?))
}

/// Only someone at this machine picks the folder a conversation's agent works in: a client elsewhere (a
/// peer, a paired node) could otherwise point the agent's tools at any folder here. `""` is the workspace.
fn local_folder(from: SocketAddr, raw: &str) -> ApiResult<String> {
    if !from.ip().to_canonical().is_loopback() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "only this machine can choose the folder the agent works in".into(),
        ));
    }
    if raw.is_empty() {
        return Ok(String::new());
    }
    Ok(crate::project::folder(raw).map_err(bad)?.display().to_string())
}

/// The system's folder dialog, on this machine's screen, for the desktop app's "Open folder".
async fn pick_folder(ConnectInfo(from): ConnectInfo<SocketAddr>) -> ApiResult<Json<Value>> {
    local_folder(from, "")?;
    let picked = tokio::task::spawn_blocking(crate::project::pick_folder).await.map_err(bad)?;
    let picked = picked.map_err(|e| ApiError(StatusCode::NOT_IMPLEMENTED, format!("{e:#}")))?;
    Ok(Json(json!({ "path": picked.map(|p| p.display().to_string()) })))
}

/// The folder a conversation's agent works in: its own, else the workspace.
fn folder_of(s: &AppState, conv: &str) -> std::path::PathBuf {
    let own = s.lair.store.get(conv).ok().flatten().and_then(|c| c.workspace);
    own.map_or_else(|| s.lair.workspace.clone(), std::path::PathBuf::from)
}

async fn read(State(s): S, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let store = &s.lair.store;
    let c = store.get(&id)?.ok_or_else(|| missing("conversation not found"))?;
    Ok(Json(json!({ "conversation": c, "messages": store.messages(&id)? })))
}

async fn update(
    State(s): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    Json(mut settings): Json<Settings>,
) -> ApiResult<Json<Conversation>> {
    settings.workspace = settings.workspace.map(|w| local_folder(from, &w)).transpose()?;
    Ok(Json(s.lair.store.update(&id, settings)?.ok_or_else(|| missing("conversation not found"))?))
}

async fn remove(State(s): S, Path(id): Path<String>) -> ApiResult<StatusCode> {
    match s.lair.store.delete(&id)? {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(missing("conversation not found")),
    }
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
}

async fn search(State(s): S, Query(q): Query<SearchQuery>) -> ApiResult<Json<Vec<Hit>>> {
    Ok(Json(s.lair.store.search(&q.q)?))
}

/// The user's answer to a tool call waiting for approval.
async fn approve(State(s): S, Path(id): Path<String>, Json(d): Json<Decision>) -> ApiResult<StatusCode> {
    match s.lair.approvals.answer(&id, d) {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(missing("no tool call is waiting with that id")),
    }
}

/// Streams one turn as server-sent events, one per [`turn::Out`].
async fn send(State(s): S, Path(id): Path<String>, Json(input): Json<turn::Input>) -> Response {
    // The turn falls back to a local model when the one named is gone; one this caller may not use is said.
    let named = input.model.clone().or_else(|| s.lair.store.get(&id).ok().flatten()?.model);
    if let Err(e @ crate::models::Unresolved::CloudRefused(_)) = s.lair.models.resolve(named.as_deref(), false) {
        return super::core::unresolved(e).into_response();
    }
    let (tx, rx) = mpsc::unbounded_channel();
    crate::models::spawn(turn::run(s.lair.clone(), id, input, tx));
    let events = UnboundedReceiverStream::new(rx).map(|out| Ok::<_, Infallible>(sse(&out)));
    Sse::new(events).keep_alive(KeepAlive::default()).into_response()
}

/// One undoable file edit, as `/timeline` shows it.
#[derive(Serialize)]
struct Edit {
    /// The tool call it undoes, as the turn's `tool_call` named it.
    call: String,
    tool: String,
    /// Relative to the workspace when inside it.
    path: String,
    /// The agent created the file: undoing removes it.
    created: bool,
    /// Seconds since the edit.
    ago: u64,
    /// Lines now minus lines before.
    lines: i64,
}

/// `path` relative to the workspace when inside it.
fn rel(workspace: &std::path::Path, path: &std::path::Path) -> String {
    // The jail records canonical paths (`\\?\C:\...` on Windows), so the workspace is tried both ways.
    (path.strip_prefix(workspace).ok())
        .or_else(|| path.strip_prefix(workspace.canonicalize().ok()?).ok())
        .unwrap_or(path)
        .display()
        .to_string()
}

fn edit(workspace: &std::path::Path, c: &crate::checkpoint::Checkpoint) -> Edit {
    Edit {
        call: c.call.clone(),
        tool: c.tool.clone(),
        path: rel(workspace, &c.path),
        created: c.before.is_none(),
        ago: c.time.elapsed().as_secs(),
        lines: c.lines_delta(),
    }
}

/// The conversation's undoable file edits since lair started, oldest first.
async fn checkpoints(State(s): S, Path(id): Path<String>) -> Json<Vec<Edit>> {
    let ws = folder_of(&s, &id);
    Json(s.lair.checkpoints.list(&id).iter().map(|c| edit(&ws, c)).collect())
}

/// Biggest file shown as text in a diff; past it, or with NUL bytes, a file shows as binary.
const DIFF_BYTES: usize = 2 << 20;

/// A file's bytes as diff text: `None` when absent, `""` with `binary` set when it can't be shown.
fn diff_text(bytes: Option<&[u8]>) -> (Option<String>, bool) {
    match bytes {
        None => (None, false),
        Some(b) if b.len() > DIFF_BYTES || b.contains(&0) => (Some(String::new()), true),
        Some(b) => (Some(String::from_utf8_lossy(b).into_owned()), false),
    }
}

/// Every file the conversation changed: as it was before the first change, and now.
async fn changes(State(s): S, Path(id): Path<String>) -> Json<Vec<Value>> {
    let ws = folder_of(&s, &id);
    Json(
        (s.lair.checkpoints.files(&id).into_iter())
            .map(|(path, before)| {
                let now = std::fs::read(&path).ok();
                let (before, b1) = diff_text(before.as_deref());
                let (after, b2) = diff_text(now.as_deref());
                json!({ "path": rel(&ws, &path), "before": before, "after": after, "binary": b1 || b2 })
            })
            .collect(),
    )
}

/// One tool call's change: the file before it and right after it.
async fn change(State(s): S, Path((id, call)): Path<(String, String)>) -> ApiResult<Json<Value>> {
    let (c, after) =
        s.lair.checkpoints.change(&id, &call).ok_or_else(|| missing("no undoable change for that call"))?;
    let (before, b1) = diff_text(c.before.as_deref());
    let (after, b2) = diff_text(after.as_deref());
    let path = rel(&folder_of(&s, &id), &c.path);
    Ok(Json(
        json!({ "call": c.call, "tool": c.tool, "path": path, "before": before, "after": after, "binary": b1 || b2 }),
    ))
}

#[derive(Deserialize)]
struct RejectRequest {
    call: String,
    /// The hunk's lines (with context) before and after the call, joined by `\n`.
    before: String,
    after: String,
    /// The hunk's first line in the file after the call, 0-based.
    #[serde(default)]
    line: usize,
}

/// Takes back one hunk of a call's change.
async fn reject(State(s): S, Path(id): Path<String>, Json(r): Json<RejectRequest>) -> ApiResult<StatusCode> {
    s.lair.checkpoints.reject(&id, &r.call, &r.before, &r.after, r.line).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct RevertRequest {
    /// As `changes` listed it.
    path: String,
}

/// Puts one file back as it was before the conversation changed it.
async fn revert(State(s): S, Path(id): Path<String>, Json(r): Json<RevertRequest>) -> ApiResult<StatusCode> {
    let ws = folder_of(&s, &id);
    let file = s.lair.checkpoints.files(&id).into_iter().map(|(p, _)| p).find(|p| rel(&ws, p) == r.path);
    let file = file.ok_or_else(|| missing("this conversation didn't change that file"))?;
    s.lair.checkpoints.revert_file(&id, &file).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct UndoRequest {
    #[serde(default = "one")]
    n: usize,
}

fn one() -> usize {
    1
}

/// Reverts the conversation's last `n` file edits, newest first, as `/undo [N]` does. A revert that
/// fails stops there: what was undone before it is answered with the error.
async fn undo(State(s): S, Path(id): Path<String>, Json(r): Json<UndoRequest>) -> Json<Value> {
    let (mut undone, mut error) = (Vec::new(), None);
    let ws = folder_of(&s, &id);
    while undone.len() < r.n {
        match s.lair.checkpoints.undo(&id) {
            Ok(Some(c)) => undone.push(edit(&ws, &c)),
            Ok(None) => break,
            Err(e) => {
                error = Some(format!("{e:#}"));
                break;
            }
        }
    }
    Json(json!({ "undone": undone, "error": error }))
}

#[derive(Deserialize, Default)]
struct CompactRequest {
    #[serde(default)]
    focus: Option<String>,
}

/// Summarizes the conversation's older turns into one stored summary, as `/compact [focus]` does.
/// `compacted` is null when there is nothing older than the latest turn.
async fn compact(State(s): S, Path(id): Path<String>, body: Option<Json<CompactRequest>>) -> ApiResult<Json<Value>> {
    let c = s.lair.store.get(&id)?.ok_or_else(|| missing("conversation not found"))?;
    let focus = body.unwrap_or_default().0.focus;
    let model = crate::compact::model_for(&s.lair, c.model.as_deref())?;
    let done = crate::compact::compact(&s.lair, &id, &model, focus.as_deref(), 0).await?;
    Ok(Json(json!({ "compacted": done })))
}

#[derive(Deserialize)]
struct EscalateQuery {
    #[serde(default)]
    model: String,
}

/// The model `/escalate` would retry on, here or on a peer.
async fn escalate(State(s): S, Query(q): Query<EscalateQuery>) -> ApiResult<Json<Value>> {
    let models = s.lair.models.list();
    let target = crate::models::bigger(&models, &q.model).ok_or_else(|| missing("no chat model is bigger"))?;
    Ok(Json(json!({ "model": target.id })))
}

/// The HUD and the egress meter: this node, its memory, the models in it, peers online, the verify
/// command, and what left this machine. Polled, so only cheap reads.
async fn status(State(s): S) -> Json<Value> {
    let hw = crate::hw::hardware();
    let tally = crate::egress::tally();
    let (badge, left) = crate::egress::badge(&tally);
    let tally: Vec<Value> =
        tally.iter().map(|&(name, n, bytes)| json!({ "name": name, "requests": n, "bytes": bytes })).collect();
    let hosts: Vec<Value> = crate::egress::hosts()
        .into_iter()
        .map(|(host, n, sent, got)| json!({ "host": host, "requests": n, "sent": sent, "received": got }))
        .collect();
    Json(json!({
        "node": s.lair.node_name(),
        "memory": crate::tui::theme::mem_label(&hw),
        "loaded": s.lair.models.ps(),
        "peers": s.lair.peers.found().len(),
        "verify": s.lair.config().verify,
        "sandbox": s.lair.config().sandbox(),
        "egress": { "badge": badge, "left": left, "tally": tally, "offline": crate::egress::offline(), "hosts": hosts },
        "cost": crate::cost::summary(),
    }))
}

#[derive(Deserialize)]
struct WorkspaceQuery {
    /// The conversation whose folder to describe.
    conv: Option<String>,
    /// A folder picked for a conversation not created yet; only this machine may ask.
    path: Option<String>,
}

/// The folder the agent works in, for the code view: the conversation's (or `path`, or the workspace),
/// and, when it is in a git checkout, the branch and how far the files under it are from `HEAD`, plus
/// what the empty screen suggests doing there. Read-only; without git or a repo those are null.
async fn workspace(
    State(s): S,
    ConnectInfo(from): ConnectInfo<SocketAddr>,
    Query(q): Query<WorkspaceQuery>,
) -> ApiResult<Json<Value>> {
    let dir = match (&q.path, &q.conv) {
        (Some(p), _) => std::path::PathBuf::from(local_folder(from, p)?),
        (None, Some(c)) => folder_of(&s, c),
        (None, None) => s.lair.workspace.clone(),
    };
    let path = dir.display().to_string();
    let (git, project) =
        tokio::task::spawn_blocking(move || (git_summary(&dir), crate::project::detect(&dir))).await.map_err(bad)?;
    let (branch, added, removed, files) = git.map_or((None, 0, 0, 0), |(b, a, r, f)| (Some(b), a, r, f));
    Ok(Json(json!({
        "path": path, "branch": branch, "added": added, "removed": removed, "files": files, "project": project,
    })))
}

/// Branch (or short commit when detached) and `+added -removed` over `files` changed files.
// shortcut: untracked files are not counted; add `git ls-files --others` if the card should show them.
fn git_summary(dir: &std::path::Path) -> Option<(String, u64, u64, u64)> {
    let run = |args: &[&str]| crate::project::git(dir, args);
    run(&["rev-parse", "--is-inside-work-tree"]).filter(|s| s == "true")?;
    let branch = run(&["branch", "--show-current"])
        .filter(|b| !b.is_empty())
        .or_else(|| run(&["rev-parse", "--short", "HEAD"]))
        .unwrap_or_default();
    let (mut added, mut removed, mut files) = (0, 0, 0);
    // A repo without commits has no HEAD to compare with: nothing changed yet as far as git can say.
    for line in run(&["diff", "--numstat", "HEAD", "--", "."]).unwrap_or_default().lines() {
        let mut col = line.split('\t').map(|n| n.parse::<u64>().unwrap_or(0)); // binary files count as `-`
        added += col.next().unwrap_or(0);
        removed += col.next().unwrap_or(0);
        files += 1;
    }
    Some((branch, added, removed, files))
}

#[derive(Deserialize)]
struct AuditQuery {
    n: Option<usize>,
}

/// The newest entries of the agent's audit log, newest first, as `lair audit` lists them.
async fn audit_log(Query(q): Query<AuditQuery>) -> ApiResult<Json<Value>> {
    let Some(path) = crate::audit::path() else {
        return Ok(Json(json!({ "path": null, "entries": [] })));
    };
    let mut entries = crate::audit::recent(path, q.n.unwrap_or(50).clamp(1, 500))?;
    entries.reverse();
    Ok(Json(json!({ "path": path.display().to_string(), "entries": entries })))
}

/// Slash commands for the composer: `/init` and the user's own (see `crate::commands`).
async fn commands(State(s): S) -> Json<Vec<crate::commands::Command>> {
    Json(crate::commands::list(&s.lair.workspace))
}

async fn skills(State(s): S) -> Json<Vec<Skill>> {
    Json(s.lair.skills.read().unwrap().list().to_vec())
}

#[derive(Deserialize)]
struct SkillDraft {
    #[serde(flatten)]
    manifest: Manifest,
    prompt: String,
}

impl SkillDraft {
    /// Skills written here have no source to update from.
    fn save(self, s: &AppState, id: &str) -> ApiResult<Json<Skill>> {
        let manifest = Manifest { source: None, ..self.manifest };
        Ok(Json(s.lair.skills.write().unwrap().save(id, &manifest, &self.prompt).map_err(bad)?))
    }
}

/// A new skill, named after its name.
async fn create_skill(State(s): S, Json(d): Json<SkillDraft>) -> ApiResult<Json<Skill>> {
    let id = slug(&d.manifest.name);
    d.save(&s, &id)
}

async fn save_skill(State(s): S, Path(id): Path<String>, Json(d): Json<SkillDraft>) -> ApiResult<Json<Skill>> {
    d.save(&s, &id)
}

#[derive(Deserialize)]
struct Toggle {
    enabled: bool,
}

async fn toggle_skill(State(s): S, Path(id): Path<String>, Json(t): Json<Toggle>) -> ApiResult<StatusCode> {
    s.lair.skills.write().unwrap().set_enabled(&id, t.enabled).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_skill(State(s): S, Path(id): Path<String>) -> ApiResult<StatusCode> {
    s.lair.skills.write().unwrap().remove(&id).map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct InstallRequest {
    url: String,
}

/// Downloads a skill from a URL (zip, GitHub folder or folder) into lair's skills folder.
async fn install_skill(State(s): S, Json(r): Json<InstallRequest>) -> ApiResult<Json<Skill>> {
    let f = install::fetch(&s.lair.http, &r.url).await.map_err(bad)?;
    Ok(Json(s.lair.skills.write().unwrap().save(&f.id, &f.manifest, &f.prompt).map_err(bad)?))
}

/// Installs a skill from an uploaded .zip, read the same way as one from a URL.
async fn upload_skill(State(s): S, form: Multipart) -> ApiResult<Json<Skill>> {
    let (name, data) = read_file(form).await?;
    let f = install::from_zip_bytes(&data, &name).map_err(bad)?;
    Ok(Json(s.lair.skills.write().unwrap().save(&f.id, &f.manifest, &f.prompt).map_err(bad)?))
}

async fn file_types() -> Json<&'static attach::Types> {
    Json(&attach::TYPES)
}

#[derive(Serialize)]
struct Uploaded {
    /// What a turn sends back to attach this file.
    id: String,
    name: String,
}

async fn upload_file(State(s): S, form: Multipart) -> ApiResult<Json<Uploaded>> {
    let (name, data) = read_file(form).await?;
    let id = attach::save(&s.lair.workspace, &name, &data).map_err(bad)?;
    s.lair.memory.wake();
    Ok(Json(Uploaded { id, name }))
}

/// An uploaded attachment, for the chat's thumbnails.
async fn file(State(s): S, Path(id): Path<String>) -> ApiResult<Response> {
    let path = attach::path(&s.lair.workspace, &id).map_err(missing)?;
    let data = tokio::fs::read(&path).await.map_err(missing)?;
    let mime = mime_guess::from_path(&path).first_or_octet_stream();
    // Uploads are user content: never let one run as a page on this origin.
    let headers = [
        (header::CONTENT_TYPE, mime.essence_str().to_owned()),
        (header::CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox".to_owned()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_owned()),
    ];
    Ok((headers, data).into_response())
}

/// The form's `file` field, whole, with the name the browser gave it.
async fn read_file(mut form: Multipart) -> ApiResult<(String, Vec<u8>)> {
    while let Some(field) = form.next_field().await.map_err(bad)? {
        if field.name() == Some("file") {
            let name = field.file_name().unwrap_or("file").to_owned();
            return Ok((name, field.bytes().await.map_err(bad)?.to_vec()));
        }
    }
    Err(bad(anyhow::anyhow!("the form has no \"file\" field")))
}

/// The configured skills index, marking which entries are already installed.
async fn skills_index(State(s): S) -> ApiResult<Json<Value>> {
    let Some(url) = s.lair.config().skills_index else {
        return Ok(Json(json!({ "configured": false, "skills": [] })));
    };
    let entries = install::index(&s.lair.http, &url).await.map_err(bad_gateway)?;
    let catalog = s.lair.skills.read().unwrap();
    let installed = |url: &str| catalog.list().iter().any(|k| k.source.as_deref() == Some(url));
    let skills: Vec<_> = entries.iter().map(|e| json!({ "entry": e, "installed": installed(&e.url) })).collect();
    Ok(Json(json!({ "configured": true, "skills": skills })))
}

/// Who this node is and which models it runs, for other nodes on the tailnet.
async fn node(State(s): S) -> Json<NodeInfo> {
    Json(NodeInfo {
        name: s.lair.node_name(),
        version: env!("CARGO_PKG_VERSION").into(),
        models: s.lair.models.local(),
        active: s.lair.models.active(),
        tasks: crate::remote::refusal(&s.lair).is_none(),
    })
}

#[derive(Deserialize)]
struct GenerateRequest {
    model: String,
    messages: Vec<Msg>,
    params: Params,
}

/// Plain generation on one of this machine's models, for a peer. The asking node keeps the
/// conversation, skills and tools; this node only generates.
async fn generate(State(s): S, Json(r): Json<GenerateRequest>) -> Response {
    let rx = s.lair.models.generate_local(&r.model, r.messages, r.params);
    let events = UnboundedReceiverStream::new(rx).map(|e| Ok::<_, Infallible>(sse(&e)));
    Sse::new(events).keep_alive(KeepAlive::default()).into_response()
}

/// `?node=<name>` sends the request to that node instead, which judges models for its own hardware and
/// downloads to its own disk. Only nodes that discovery found can be named, so no client can point this
/// server at any other address.
async fn on_node(State(s): S, Query(q): Query<Vec<(String, String)>>, req: Request, next: Next) -> Response {
    let Some(node) = q.iter().find(|(k, _)| k == "node").map(|(_, v)| v.clone()) else {
        return next.run(req).await;
    };
    if node == s.lair.node_name() {
        return next.run(req).await;
    }
    let Some(base) = s.lair.peers.base_of(&node) else {
        return missing(format!("no node named {node} on the network")).into_response();
    };
    let rest: Vec<(String, String)> = q.into_iter().filter(|(k, _)| k != "node").collect();
    let path =
        req.extensions().get::<OriginalUri>().map_or_else(|| req.uri().path().to_owned(), |u| u.path().to_owned());
    let (method, kind) = (req.method().clone(), req.headers().get(header::CONTENT_TYPE).cloned());
    let Ok(body) = axum::body::to_bytes(req.into_body(), 64 * 1024).await else {
        return bad(anyhow::anyhow!("the request is too large to pass on")).into_response();
    };
    let out = s.lair.peers.authed(s.lair.http.request(method, format!("{base}{path}")), &base);
    let mut out = out.query(&rest).body(body).timeout(FORWARD_TIMEOUT);
    if let Some(kind) = kind {
        out = out.header(header::CONTENT_TYPE, kind);
    }
    let _ = crate::egress::request(crate::egress::Kind::Peers); // never refused
    let answer = match out.send().await {
        Ok(a) => a,
        Err(e) => return bad_gateway(anyhow::anyhow!("{node} didn't answer: {e}")).into_response(),
    };
    let (status, kind) = (answer.status(), answer.headers().get(header::CONTENT_TYPE).cloned());
    let mut resp = (status, answer.bytes().await.unwrap_or_default()).into_response();
    if let Some(kind) = kind {
        resp.headers_mut().insert(header::CONTENT_TYPE, kind);
    }
    resp
}

/// Suggestions ask Hugging Face about dozens of repos on a cold cache.
const FORWARD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

async fn hub_hardware() -> Json<crate::hw::Hardware> {
    Json(crate::hw::hardware())
}

/// The models to offer on this machine, best first: what is trending on Hugging Face and what lair
/// vouches for, each with the file to take and why; `best` marks the one to get (see [`hub::rank`]).
async fn hub_suggested(State(s): S) -> ApiResult<Json<Vec<hub::Pick>>> {
    let picks = hub::suggested(&s.lair).await;
    if picks.is_empty() {
        return Err(bad_gateway(anyhow::anyhow!("Hugging Face can't be reached right now")));
    }
    Ok(Json(picks))
}

#[derive(Deserialize)]
struct HubQuery {
    q: Option<String>,
    repo: Option<String>,
}

async fn hub_search(State(s): S, Query(q): Query<HubQuery>) -> ApiResult<Json<Vec<hub::Repo>>> {
    let q = q.q.unwrap_or_default();
    if q.trim().is_empty() || q.len() > 200 {
        return Err(bad(anyhow::anyhow!("the search is empty or too long")));
    }
    Ok(Json(hub::search(&s.lair.http, q.trim()).await.map_err(bad_gateway)?))
}

async fn hub_files(State(s): S, Query(q): Query<HubQuery>) -> ApiResult<Json<Value>> {
    let repo = q.repo.unwrap_or_default();
    hub::check_repo(&repo).map_err(bad)?;
    let files = hub::judged(&s.lair, &repo).await.map_err(bad_gateway)?;
    let pick = hub::recommend(&files, &crate::hw::hardware()).map(|f| f.name.clone());
    Ok(Json(json!({ "files": files, "pick": pick })))
}

async fn hub_downloads(State(s): S) -> Json<Vec<download::Progress>> {
    Json(s.lair.downloads.list())
}

#[derive(Deserialize)]
struct DownloadRequest {
    repo: String,
    file: String,
}

#[derive(Deserialize)]
struct StartRequest {
    repo: String,
    /// Absent: the file `quant` names, else the best for this machine.
    file: Option<String>,
    quant: Option<String>,
}

/// Starts a download, or continues one that stopped: what was already fetched is kept. Answers the file.
async fn hub_download(State(s): S, Json(r): Json<StartRequest>) -> ApiResult<Json<Value>> {
    hub::check_repo(&r.repo).map_err(bad)?;
    let file = match r.file {
        Some(f) => f,
        None => hub::choose(&s.lair, &r.repo, r.quant.as_deref()).await.map_err(bad)?,
    };
    download::start(s.lair.clone(), r.repo, file.clone()).await.map_err(bad)?;
    // Started, not done: progress is polled from GET /hub/downloads.
    Ok(Json(json!({ "file": file })))
}

async fn hub_cancel(State(s): S, Query(r): Query<DownloadRequest>) -> ApiResult<StatusCode> {
    match s.lair.downloads.cancel(&r.repo, &r.file) {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(missing("no download with that name")),
    }
}

/// This machine's models and the ones in memory right now.
async fn models(State(s): S) -> Json<Value> {
    Json(json!({ "models": s.lair.models.local(), "loaded": s.lair.models.ps() }))
}

/// Deletes an installed model's files. Only models in lair's own
/// folder: the path comes from the catalog, never from the request.
async fn remove_model(State(s): S, Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let freed =
        s.lair.models.delete(&id).await.map_err(bad)?.ok_or_else(|| missing(format!("model {id} not found")))?;
    Ok(Json(json!({ "freed": freed })))
}

async fn load_model(State(s): S, Path(id): Path<String>) -> ApiResult<StatusCode> {
    s.lair.models.load(&id).await.map_err(bad)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn unload_model(State(s): S, Path(id): Path<String>) -> ApiResult<StatusCode> {
    match s.lair.models.unload(&id) {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(missing(format!("model {id} is not in memory"))),
    }
}

/// What memory holds, and what it needs to search by meaning.
async fn memory(State(s): S) -> ApiResult<Json<Value>> {
    let model = s.lair.models.embedder();
    let (pieces, embedded) = s.lair.store.chunk_counts(model.as_deref())?;
    Ok(Json(json!({
        "enabled": s.lair.config().memory(),
        "pieces": pieces,
        "embedded": embedded,
        "model": model,
        "suggested": { "repo": mem::EMBED_REPO, "file": mem::EMBED_FILE },
    })))
}

/// Forgets everything; chats and files are indexed again from scratch (unless memory is off).
async fn forget(State(s): S) -> ApiResult<StatusCode> {
    mem::forget(&s.lair)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn memory_search(State(s): S, Query(q): Query<SearchQuery>) -> ApiResult<Json<Vec<mem::Hit>>> {
    Ok(Json(mem::recall(&s.lair, &q.q, None, 10).await.map_err(bad)?))
}

/// Hugging Face failed or answered something unexpected: not the client's fault.
fn bad_gateway(e: anyhow::Error) -> super::ApiError {
    super::ApiError(StatusCode::BAD_GATEWAY, format!("{e:#}"))
}
