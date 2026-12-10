//! `lair acp`: the Agent Client Protocol (v1) over stdio, so Zed, JetBrains and other ACP editors use lair
//! as their agent. Each line on stdin and stdout is one JSON-RPC 2.0 message; nothing else goes to stdout.
//!
//! A session is a stored conversation whose workspace is the editor's folder, so it also shows in the app.
//! A prompt runs one ordinary turn (`turn::run`); its events become `session/update` notifications, and a
//! tool call that needs approval becomes `session/request_permission`, answered through lair's approvals
//! (hooks still decide first). `session/cancel` drops the turn's channel, which ends it, and the command it
//! was running, with what it produced saved; the prompt is answered once that is done.
//!
//! Hand-rolled rather than the `agent-client-protocol` crate: the subset an agent needs is a few JSON
//! shapes over newline-delimited JSON-RPC, serde_json is already here, and the crate brings its own async
//! runtime glue and a schema that is mid-migration to v2.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::agent::Decision;
use crate::generation::Finish;
use crate::lair::Lair;
use crate::store::{Settings, ToolStatus};
use crate::turn::{self, Out};

/// The ACP version lair speaks.
const PROTOCOL_VERSION: u64 = 1;
const INVALID_PARAMS: i64 = -32602;
const METHOD_NOT_FOUND: i64 = -32601;
const INTERNAL: i64 = -32603;
/// How long a cancelled turn may take to wind down (a web request or an MCP call runs to its end) before
/// the editor is told it stopped anyway.
const WIND_DOWN: Duration = Duration::from_secs(10);

/// Runs one turn; `turn::run` outside tests.
pub type RunTurn = Arc<
    dyn Fn(Arc<Lair>, String, turn::Input, mpsc::UnboundedSender<Out>) -> Pin<Box<dyn Future<Output = ()> + Send>>
        + Send
        + Sync,
>;

/// Serves ACP on stdin and stdout until the editor closes stdin.
pub async fn run(lair: Arc<Lair>, model: String) -> Result<()> {
    let turn: RunTurn = Arc::new(|lair, conv, input, out| Box::pin(turn::run(lair, conv, input, out)));
    let stdin = tokio::io::BufReader::new(tokio::io::stdin());
    serve(Agent::new(lair, model, turn), stdin, tokio::io::stdout()).await;
    crate::agent::process::stop_all();
    Ok(())
}

/// What a session's turns do with tools, offered to the editor as session modes.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Tools, asking before anything that changes files or reaches outside.
    Agent,
    /// Tools, without asking.
    Auto,
    /// No tools: a plain answer.
    Chat,
}

impl Mode {
    const ALL: [Mode; 3] = [Mode::Agent, Mode::Auto, Mode::Chat];

    fn id(self) -> &'static str {
        match self {
            Mode::Agent => "agent",
            Mode::Auto => "auto",
            Mode::Chat => "chat",
        }
    }

    fn describe(self) -> (&'static str, &'static str) {
        match self {
            Mode::Agent => ("Agent", "Uses tools; asks before changing files or running commands"),
            Mode::Auto => ("Auto", "Uses tools without asking (commands still run in the sandbox)"),
            Mode::Chat => ("Chat", "Answers without tools"),
        }
    }
}

fn modes(current: Mode) -> Value {
    let available: Vec<Value> = Mode::ALL
        .iter()
        .map(|m| {
            let (name, description) = m.describe();
            json!({ "id": m.id(), "name": name, "description": description })
        })
        .collect();
    json!({ "currentModeId": current.id(), "availableModes": available })
}

struct Session {
    cwd: PathBuf,
    mode: Mode,
    /// Set while a prompt runs: notified by `session/cancel`.
    cancel: Option<Arc<Notify>>,
}

pub struct Agent {
    lair: Arc<Lair>,
    model: String,
    turn: RunTurn,
    sessions: Mutex<HashMap<String, Session>>,
    /// Lines for stdout; set once `serve` starts.
    tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
    /// Requests lair sent the editor, by id, waiting for its answer.
    waiting: Mutex<HashMap<u64, oneshot::Sender<Result<Value, Value>>>>,
    next_id: AtomicU64,
}

impl Agent {
    pub fn new(lair: Arc<Lair>, model: String, turn: RunTurn) -> Arc<Agent> {
        Arc::new(Agent {
            lair,
            model,
            turn,
            sessions: Default::default(),
            tx: Default::default(),
            waiting: Default::default(),
            next_id: AtomicU64::new(0),
        })
    }

    fn send(&self, message: Value) {
        if let Some(tx) = self.tx.lock().unwrap().as_ref() {
            let _ = tx.send(message.to_string());
        }
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    /// Sends the editor a request and waits for its result (or its error, as `Err`).
    async fn request(&self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap().insert(id, tx);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        rx.await.unwrap_or_else(|_| Err(json!({ "message": "the editor went away" })))
    }

    fn update(&self, session: &str, update: Value) {
        self.notify("session/update", json!({ "sessionId": session, "update": update }));
    }

    /// One incoming line: a request (answered when done), a notification, or the answer to our request.
    async fn handle(self: Arc<Self>, message: Value) {
        let method = message["method"].as_str().map(str::to_owned);
        let id = message.get("id").cloned().filter(|id| !id.is_null());
        let Some(method) = method else {
            // An answer to a request lair sent.
            if let Some(waiting) = id.and_then(|id| id.as_u64()).and_then(|id| self.waiting.lock().unwrap().remove(&id))
            {
                let answer = match message.get("error") {
                    Some(e) => Err(e.clone()),
                    None => Ok(message["result"].clone()),
                };
                let _ = waiting.send(answer);
            }
            return;
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let result = match method.as_str() {
            "initialize" => Ok(initialized()),
            "authenticate" => Ok(json!({})),
            "session/new" => self.new_session(&params),
            "session/set_mode" => self.set_mode(&params),
            "session/prompt" => self.prompt(&params).await,
            "session/cancel" => {
                self.cancel(&params);
                return;
            }
            _ => Err((METHOD_NOT_FOUND, format!("lair does not handle {method}"))),
        };
        // A notification gets no answer, even when it was not understood.
        let Some(id) = id else { return };
        self.send(match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err((code, message)) => {
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
            }
        });
    }

    fn new_session(&self, params: &Value) -> Result<Value, (i64, String)> {
        let cwd = params["cwd"].as_str().map(PathBuf::from).unwrap_or_default();
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err((INVALID_PARAMS, format!("cwd must be an absolute path to a folder, got {:?}", cwd)));
        }
        let settings = Settings {
            model: Some(self.model.clone()),
            agent: Some(true),
            workspace: Some(cwd.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let id = self.lair.store.create(settings).map_err(internal)?.id;
        self.sessions.lock().unwrap().insert(id.clone(), Session { cwd, mode: Mode::Agent, cancel: None });
        Ok(json!({ "sessionId": id, "modes": modes(Mode::Agent) }))
    }

    fn set_mode(&self, params: &Value) -> Result<Value, (i64, String)> {
        let wanted = params["modeId"].as_str().unwrap_or_default();
        let mode =
            Mode::ALL.into_iter().find(|m| m.id() == wanted).ok_or((INVALID_PARAMS, format!("no mode {wanted:?}")))?;
        let mut sessions = self.sessions.lock().unwrap();
        let session = sessions.get_mut(params["sessionId"].as_str().unwrap_or_default()).ok_or(no_session())?;
        session.mode = mode;
        Ok(json!({}))
    }

    fn cancel(&self, params: &Value) {
        let sessions = self.sessions.lock().unwrap();
        if let Some(cancel) =
            sessions.get(params["sessionId"].as_str().unwrap_or_default()).and_then(|s| s.cancel.as_ref())
        {
            // A permit is kept if the prompt is not waiting yet, so a cancel is never lost.
            cancel.notify_one();
        }
    }

    async fn prompt(self: &Arc<Self>, params: &Value) -> Result<Value, (i64, String)> {
        let sid = params["sessionId"].as_str().unwrap_or_default().to_owned();
        let cancel = Arc::new(Notify::new());
        let (cwd, mode) = {
            let mut sessions = self.sessions.lock().unwrap();
            let session = sessions.get_mut(&sid).ok_or(no_session())?;
            if session.cancel.is_some() {
                return Err((INVALID_PARAMS, "a prompt is already running in this session".into()));
            }
            session.cancel = Some(cancel.clone());
            (session.cwd.clone(), session.mode)
        };
        let stop = self.run_prompt(&sid, &cwd, mode, params, &cancel).await;
        if let Some(s) = self.sessions.lock().unwrap().get_mut(&sid) {
            s.cancel = None;
        }
        stop.map(|reason| json!({ "stopReason": reason }))
    }

    async fn run_prompt(
        self: &Arc<Self>,
        sid: &str,
        cwd: &Path,
        mode: Mode,
        params: &Value,
        cancel: &Notify,
    ) -> Result<&'static str, (i64, String)> {
        let content = prompt_text(params["prompt"].as_array().map(Vec::as_slice).unwrap_or_default(), cwd);
        let input = turn::Input {
            plan: false,
            content,
            refs: Vec::new(),
            model: Some(self.model.clone()),
            effort: None,
            agent: Some(mode != Mode::Chat),
            attachments: Vec::new(),
            system: None,
            workspace: None,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let turn = tokio::spawn((self.turn)(self.lair.clone(), sid.to_owned(), input, tx));
        let mut stop = "end_turn";
        loop {
            let event = tokio::select! {
                event = rx.recv() => event,
                _ = cancel.notified() => {
                    // Answered only once the turn is over: until then it may still change files, and the
                    // editor would let the user send the next prompt on top of it.
                    drop(rx);
                    let _ = tokio::time::timeout(WIND_DOWN, turn).await;
                    return Ok("cancelled");
                }
            };
            match event {
                None => break,
                Some(Out::Done { finish_reason, .. }) => {
                    stop = if finish_reason == Finish::Length { "max_tokens" } else { "end_turn" };
                }
                Some(Out::Error { message }) => return Err((INTERNAL, message)),
                Some(Out::Stopped {}) => return Ok("cancelled"),
                Some(event) => {
                    if let Out::ToolCall { id, name, label, subject, arguments, needs_approval: true } = &event {
                        let call = tool_call(id, name, label, subject, arguments, cwd);
                        if mode == Mode::Auto {
                            let lair = self.lair.clone();
                            let id = id.clone();
                            tokio::spawn(async move { lair.approvals.answer_when_asked(&id, Decision::ALLOW).await });
                        } else {
                            tokio::spawn(self.clone().ask(sid.to_owned(), id.clone(), call));
                        }
                    }
                    if let Some(update) = session_update(&event, cwd) {
                        self.update(sid, update);
                    }
                }
            }
        }
        Ok(stop)
    }

    /// Asks the editor about a tool call and hands its answer to the waiting turn.
    async fn ask(self: Arc<Self>, sid: String, id: String, call: Value) {
        let options = json!([
            { "optionId": "allow_once", "name": "Allow", "kind": "allow_once" },
            { "optionId": "allow_always", "name": "Allow for this chat", "kind": "allow_always" },
            { "optionId": "reject_once", "name": "Deny", "kind": "reject_once" },
        ]);
        let answer = self
            .request("session/request_permission", json!({ "sessionId": sid, "toolCall": call, "options": options }))
            .await;
        self.lair.approvals.answer_when_asked(&id, decision(answer.as_ref().unwrap_or(&Value::Null))).await;
    }
}

fn internal(e: anyhow::Error) -> (i64, String) {
    (INTERNAL, format!("{e:#}"))
}

fn no_session() -> (i64, String) {
    (INVALID_PARAMS, "no such session; start one with session/new".into())
}

/// Reads lines until EOF, handling each concurrently, and writes what the agent sends.
pub async fn serve<R, W>(agent: Arc<Agent>, reader: R, mut writer: W)
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    *agent.tx.lock().unwrap() = Some(tx);
    let writing = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if writer.write_all(format!("{line}\n").as_bytes()).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });
    let mut lines = reader.lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(message) => drop(tokio::spawn(agent.clone().handle(message))),
            Err(e) => agent.send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": format!("not JSON: {e}") } })),
        }
    }
    // stdin closed: stop writing once what is queued has gone out.
    agent.tx.lock().unwrap().take();
    agent.waiting.lock().unwrap().clear();
    let _ = writing.await;
}

fn initialized() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "agentCapabilities": {
            "loadSession": false,
            "promptCapabilities": { "image": false, "audio": false, "embeddedContext": true },
            "mcpCapabilities": { "http": false, "sse": false },
        },
        "agentInfo": { "name": "lair", "title": "lair", "version": env!("CARGO_PKG_VERSION") },
        "authMethods": [],
    })
}

/// The prompt's content blocks as one message: text as written, files the editor attached inline.
fn prompt_text(blocks: &[Value], cwd: &Path) -> String {
    let mut parts = Vec::new();
    for b in blocks {
        match b["type"].as_str() {
            Some("text") => parts.push(b["text"].as_str().unwrap_or_default().to_owned()),
            Some("resource_link") => {
                parts.push(format!("[file: {}]", file_of(b["uri"].as_str().unwrap_or_default(), cwd)))
            }
            Some("resource") => {
                let r = &b["resource"];
                let uri = file_of(r["uri"].as_str().unwrap_or_default(), cwd);
                match r["text"].as_str() {
                    Some(text) => parts.push(format!("<file path=\"{uri}\">\n{text}\n</file>")),
                    None => parts.push(format!("[file: {uri}]")),
                }
            }
            _ => {}
        }
    }
    parts.join("\n\n")
}

/// A mentioned file as lair's tools name it: relative to the session's folder. One outside it keeps its full
/// path, and what is not a file keeps its URI.
fn file_of(uri: &str, cwd: &Path) -> String {
    let file = reqwest::Url::parse(uri).ok().filter(|u| u.scheme() == "file").and_then(|u| u.to_file_path().ok());
    let Some(file) = file else { return uri.to_owned() };
    // The editor and the session may name the folder differently when a symlink leads to it.
    let canonical = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());
    let inside = [cwd, &canonical].into_iter().find_map(|dir| file.strip_prefix(dir).ok());
    match inside {
        Some(rel) if rel.as_os_str().is_empty() => ".".to_owned(),
        Some(rel) => rel.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/"),
        None => file.to_string_lossy().into_owned(),
    }
}

/// The ACP kind of a lair tool, which picks the editor's icon.
fn kind(name: &str) -> &'static str {
    match name {
        "read_file" | "list_dir" | "read_conversation" | "list_skills" => "read",
        "search_files" | "search_code" | "search_memory" | "search_conversations" | "diagnostics" => "search",
        "write_file" | "edit_file" | "save_skill" => "edit",
        "delete_file" => "delete",
        "run_command" | "check_process" | "stop_process" => "execute",
        "web_search" | "fetch_url" => "fetch",
        "update_plan" => "think",
        _ => "other",
    }
}

/// A tool call as ACP shows it: title, kind, the file it touches and, for an edit, the change as a diff.
fn tool_call(id: &str, name: &str, label: &str, subject: &str, arguments: &Value, cwd: &Path) -> Value {
    let title = if subject.is_empty() { label.to_owned() } else { format!("{label} {}", one_line(subject)) };
    let mut call =
        json!({ "toolCallId": id, "title": title, "kind": kind(name), "status": "pending", "rawInput": arguments });
    if let Some(path) = arguments["path"].as_str() {
        let path = cwd.join(path);
        call["locations"] = json!([{ "path": path }]);
        let diff = match name {
            "edit_file" => Some((arguments["find"].as_str().map(str::to_owned), arguments["replace"].as_str())),
            // Read before the tool runs: the call is shown first.
            "write_file" if arguments["append"] != json!(true) => {
                Some((std::fs::read_to_string(&path).ok(), arguments["content"].as_str()))
            }
            _ => None,
        };
        if let Some((old, Some(new))) = diff {
            call["content"] = json!([{ "type": "diff", "path": path, "oldText": old, "newText": new }]);
        }
    }
    call
}

fn one_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or_default();
    match line.char_indices().nth(80) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_owned(),
    }
}

/// The `session/update` a turn event becomes, if the editor shows it.
fn session_update(event: &Out, cwd: &Path) -> Option<Value> {
    let text = |kind: &str, text: &str| json!({ "sessionUpdate": kind, "content": { "type": "text", "text": text } });
    Some(match event {
        Out::Answer { text: t } => text("agent_message_chunk", t),
        Out::Thinking { text: t } => text("agent_thought_chunk", t),
        Out::ToolCall { id, name, label, subject, arguments, needs_approval } => {
            let mut call = tool_call(id, name, label, subject, arguments, cwd);
            call["sessionUpdate"] = json!("tool_call");
            call["status"] = json!(if *needs_approval { "pending" } else { "in_progress" });
            call
        }
        Out::ToolResult { id, status, output } => json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": id,
            "status": if *status == ToolStatus::Ok { "completed" } else { "failed" },
            "content": [{ "type": "content", "content": { "type": "text", "text": output } }],
        }),
        // Which model answers matters, above all when the prompt leaves the machine.
        Out::Model { id, why } | Out::Routed { id, why } => text("agent_thought_chunk", &format!("\n→ {id} ({why})\n")),
        Out::Compacted { covered, .. } => {
            text("agent_thought_chunk", &format!("\ncompacted {covered} older messages into a summary\n"))
        }
        // The verdict is lair's edge: the editor shows what was checked, not only what was claimed.
        Out::Receipt(r) => text("agent_message_chunk", &format!("\n\nReceipt: {}\n", r.summary())),
        Out::Skill(_) | Out::Recalled { .. } | Out::Done { .. } | Out::Error { .. } | Out::Stopped {} => return None,
    })
}

/// lair's approval from the editor's answer; anything but an allow (cancelled, an error) denies.
fn decision(answer: &Value) -> Decision {
    let outcome = &answer["outcome"];
    match (outcome["outcome"].as_str(), outcome["optionId"].as_str()) {
        (Some("selected"), Some("allow_once")) => Decision { allow: true, always: false },
        (Some("selected"), Some("allow_always")) => Decision { allow: true, always: true },
        _ => Decision { allow: false, always: false },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn turn_events_become_session_updates() {
        let cwd = Path::new("/proj");
        let u = session_update(&Out::Answer { text: "hi".into() }, cwd).unwrap();
        assert_eq!(u, json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hi" } }));
        let u = session_update(&Out::Thinking { text: "hmm".into() }, cwd).unwrap();
        assert_eq!(u["sessionUpdate"], "agent_thought_chunk");

        let call = Out::ToolCall {
            id: "t1".into(),
            name: "edit_file".into(),
            label: "Edit".into(),
            subject: "src/a.rs".into(),
            arguments: json!({ "path": "src/a.rs", "find": "old", "replace": "new" }),
            needs_approval: true,
        };
        let u = session_update(&call, cwd).unwrap();
        assert_eq!(u["sessionUpdate"], "tool_call");
        assert_eq!(u["toolCallId"], "t1");
        assert_eq!(u["title"], "Edit src/a.rs");
        assert_eq!(u["kind"], "edit");
        assert_eq!(u["status"], "pending");
        let path = cwd.join("src/a.rs");
        assert_eq!(u["locations"][0]["path"], json!(path));
        assert_eq!(u["content"][0], json!({ "type": "diff", "path": path, "oldText": "old", "newText": "new" }));

        let done = Out::ToolResult { id: "t1".into(), status: ToolStatus::Denied, output: "no".into() };
        let u = session_update(&done, cwd).unwrap();
        assert_eq!(u["sessionUpdate"], "tool_call_update");
        assert_eq!(u["status"], "failed");
        assert_eq!(u["content"][0]["content"]["text"], "no");
        assert!(session_update(&Out::Stopped {}, cwd).is_none());
    }

    #[test]
    fn a_new_file_diffs_from_nothing() {
        let args = json!({ "path": "does-not-exist.txt", "content": "x" });
        let call = tool_call("t", "write_file", "Write", "does-not-exist.txt", &args, Path::new("/nowhere"));
        assert_eq!(call["content"][0]["oldText"], Value::Null);
        assert_eq!(call["content"][0]["newText"], "x");
        let run =
            tool_call("t", "run_command", "Run", "cargo test", &json!({ "command": "cargo test" }), Path::new("/"));
        assert_eq!(run["kind"], "execute");
        assert!(run.get("locations").is_none());
    }

    #[test]
    fn permission_answers_map_to_decisions() {
        let pick = |id: &str| json!({ "outcome": { "outcome": "selected", "optionId": id } });
        assert!(decision(&pick("allow_once")).allow && !decision(&pick("allow_once")).always);
        assert!(decision(&pick("allow_always")).always);
        assert!(!decision(&pick("reject_once")).allow);
        assert!(!decision(&json!({ "outcome": { "outcome": "cancelled" } })).allow);
        assert!(!decision(&Value::Null).allow, "an error from the editor denies");
    }

    #[test]
    fn prompt_blocks_become_one_message() {
        let cwd = std::env::temp_dir().join("p");
        let uri = |file: &str| reqwest::Url::from_file_path(cwd.join(file)).unwrap().to_string();
        let blocks = [
            json!({ "type": "text", "text": "fix this" }),
            json!({ "type": "resource_link", "uri": uri("a.rs"), "name": "a.rs" }),
            json!({ "type": "resource", "resource": { "uri": uri("src/b.rs"), "text": "fn b() {}" } }),
            json!({ "type": "image", "data": "", "mimeType": "image/png" }),
        ];
        assert_eq!(
            prompt_text(&blocks, &cwd),
            "fix this\n\n[file: a.rs]\n\n<file path=\"src/b.rs\">\nfn b() {}\n</file>"
        );
    }

    #[test]
    fn mentioned_files_are_named_as_the_tools_read_them() {
        let cwd = std::env::temp_dir().join("w");
        let base = reqwest::Url::from_file_path(&cwd).unwrap();
        assert_eq!(file_of(&format!("{base}/my%20file%20%C3%A9.txt"), &cwd), "my file é.txt");
        assert_eq!(file_of(&format!("{base}/src/a.rs#L3"), &cwd), "src/a.rs");
        assert_eq!(file_of(base.as_str(), &cwd), ".");
        let other = std::env::temp_dir().join("w-other").join("x y.txt");
        let uri = reqwest::Url::from_file_path(&other).unwrap();
        assert_eq!(file_of(uri.as_str(), &cwd), other.to_string_lossy(), "outside the folder");
        assert_eq!(file_of("https://example.com/a%20b", &cwd), "https://example.com/a%20b");
        assert_eq!(file_of("zed:///agent/thread/1", &cwd), "zed:///agent/thread/1");
    }

    /// Stop is answered once the turn is over, so nothing it was doing lands under the next prompt.
    #[tokio::test]
    async fn cancelling_waits_for_the_turn_to_end() {
        let lair = crate::server::tests::state(None).lair.clone();
        let over = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let set = over.clone();
        let turn: RunTurn = Arc::new(move |_lair, _conv, _input, out: mpsc::UnboundedSender<Out>| {
            let set = set.clone();
            Box::pin(async move {
                out.closed().await;
                tokio::time::sleep(Duration::from_millis(300)).await;
                set.store(true, Ordering::Relaxed);
            })
        });
        let agent = Agent::new(lair, "m".into(), turn);
        let session = agent.new_session(&json!({ "cwd": std::env::temp_dir() })).unwrap();
        let params = json!({ "sessionId": session["sessionId"], "prompt": [{ "type": "text", "text": "go" }] });
        let prompt = {
            let (agent, params) = (agent.clone(), params.clone());
            tokio::spawn(async move { agent.prompt(&params).await })
        };
        while agent.sessions.lock().unwrap().values().all(|s| s.cancel.is_none()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        agent.cancel(&params);
        assert_eq!(prompt.await.unwrap().unwrap()["stopReason"], "cancelled");
        assert!(over.load(Ordering::Relaxed), "the turn was still running");
    }

    /// Drives the whole protocol over a pipe with a scripted turn: initialize, a session, a prompt whose
    /// tool call the editor allows, and a cancelled prompt.
    #[tokio::test]
    async fn a_scripted_editor_drives_a_session() {
        let lair = crate::server::tests::state(None).lair.clone();
        let turn: RunTurn = Arc::new(|lair: Arc<Lair>, _conv, input: turn::Input, out: mpsc::UnboundedSender<Out>| {
            Box::pin(async move {
                if input.content == "wait" {
                    // Runs until the editor cancels and the channel closes.
                    let _ = out.send(Out::Thinking { text: "waiting".into() });
                    out.closed().await;
                    return;
                }
                let _ = out.send(Out::Thinking { text: "plan".into() });
                let _ = out.send(Out::ToolCall {
                    id: "call1".into(),
                    name: "run_command".into(),
                    label: "Run".into(),
                    subject: "ls".into(),
                    arguments: json!({ "command": "ls" }),
                    needs_approval: true,
                });
                let allowed = lair.approvals.ask("conv", "run_command", "call1").await.is_some_and(|d| d.allow);
                let status = if allowed { ToolStatus::Ok } else { ToolStatus::Denied };
                let _ = out.send(Out::ToolResult { id: "call1".into(), status, output: "a.txt".into() });
                let _ = out.send(Out::Answer { text: format!("allowed={allowed}") });
                let _ = out.send(Out::Done {
                    message: 1,
                    finish_reason: Finish::Stop,
                    tokens: 0,
                    model: "m".into(),
                    tps: 0.0,
                    usage: Default::default(),
                });
            })
        });
        let (editor, agent_side) = tokio::io::duplex(1 << 16);
        let (agent_read, agent_write) = tokio::io::split(agent_side);
        tokio::spawn(serve(Agent::new(lair, "m".into(), turn), BufReader::new(agent_read), agent_write));
        let (editor_read, mut editor_write) = tokio::io::split(editor);
        let mut lines = BufReader::new(editor_read).lines();
        let mut send = async |v: Value| editor_write.write_all(format!("{v}\n").as_bytes()).await.unwrap();
        macro_rules! next {
            () => {
                serde_json::from_str::<Value>(&lines.next_line().await.unwrap().unwrap()).unwrap()
            };
        }

        send(json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": 1 } })).await;
        let init = next!();
        assert_eq!(init["result"]["protocolVersion"], 1);

        let cwd = std::env::temp_dir();
        send(json!({ "jsonrpc": "2.0", "id": 1, "method": "session/new", "params": { "cwd": cwd, "mcpServers": [] } }))
            .await;
        let new = next!();
        let sid = new["result"]["sessionId"].as_str().unwrap().to_owned();
        assert_eq!(new["result"]["modes"]["currentModeId"], "agent");

        send(json!({ "jsonrpc": "2.0", "id": 2, "method": "session/prompt",
            "params": { "sessionId": sid, "prompt": [{ "type": "text", "text": "list files" }] } }))
        .await;
        let thought = next!();
        assert_eq!(thought["params"]["update"]["sessionUpdate"], "agent_thought_chunk");
        // The permission request and the tool call's update may come in either order.
        let (a, b) = (next!(), next!());
        let (ask, shown) = if a["method"] == "session/request_permission" { (a, b) } else { (b, a) };
        assert_eq!(shown["params"]["update"]["sessionUpdate"], "tool_call");
        assert_eq!(ask["params"]["toolCall"]["toolCallId"], "call1");
        assert_eq!(ask["params"]["options"][0]["kind"], "allow_once");
        send(json!({ "jsonrpc": "2.0", "id": ask["id"], "result": { "outcome": { "outcome": "selected", "optionId": "allow_once" } } }))
            .await;
        let result = next!();
        assert_eq!(result["params"]["update"]["status"], "completed");
        let answer = next!();
        assert_eq!(answer["params"]["update"]["content"]["text"], "allowed=true");
        let done = next!();
        assert_eq!(done["id"], 2);
        assert_eq!(done["result"]["stopReason"], "end_turn");

        send(json!({ "jsonrpc": "2.0", "id": 3, "method": "session/prompt",
            "params": { "sessionId": sid, "prompt": [{ "type": "text", "text": "wait" }] } }))
        .await;
        assert_eq!(next!()["params"]["update"]["content"]["text"], "waiting");
        send(json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": sid } })).await;
        let cancelled = next!();
        assert_eq!(cancelled["id"], 3);
        assert_eq!(cancelled["result"]["stopReason"], "cancelled");

        send(json!({ "jsonrpc": "2.0", "id": 4, "method": "session/load", "params": {} })).await;
        assert_eq!(next!()["error"]["code"], METHOD_NOT_FOUND);
    }
}
