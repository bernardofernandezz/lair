//! Language-server diagnostics as evidence: right after the agent writes a file, the language server for
//! its language (rust-analyzer, typescript-language-server, pyright, gopls, clangd…) says whether it
//! compiles, and its errors go back with the write, with the source lines they point to.
//!
//! A minimal LSP client over stdio: `Content-Length` framing, initialize/initialized, didOpen/didChange/
//! didSave, pushed `publishDiagnostics`, pulled `textDocument/diagnostic` where the server offers it, and
//! shutdown/exit. One server per workspace and language, started on the first edit of such a file, kept
//! for the session and stopped with [`super::process::stop_all`], or with [`super::process::stop_in`] when
//! its workspace goes away. Waits are bounded: a server still
//! starting or indexing reports at a later step instead (see [`late`]).
//!
//! Servers run under the same OS sandbox as `run_command` (see `sandbox.rs`): they read the whole
//! workspace and may build it (rust-analyzer runs `cargo check`, which runs build scripts), so they get
//! the same limits as the commands the agent runs: writes only in the workspace, /tmp and package caches,
//! and no network in strict mode.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{oneshot, watch};

use super::sandbox::{self, SandboxMode};
use crate::config::Config;

/// How long a write waits for the server's verdict on the file.
const AFTER_EDIT: Duration = Duration::from_millis(2500);
/// How long the `diagnostics` tool waits, since the model asked for it.
const ASKED: Duration = Duration::from_secs(10);
/// After a first report, how long to wait for a newer one (servers often report twice in quick succession).
const SETTLE: Duration = Duration::from_millis(300);
/// How long a server may take to answer `initialize` before it is given up on.
const INIT: Duration = Duration::from_secs(60);
/// Problems shown per file, and source lines around each.
const MAX_SHOWN: usize = 6;
const AROUND: usize = 1;
const MAX_FILES: usize = 10;

/// Settings for language servers (`"lsp"` in the settings).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// No language server runs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    /// Report warnings too, not only errors.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub warnings: bool,
    /// A language's server command line in place of the one found on PATH (`"python": "pylsp"`), or
    /// `"off"`. Languages: rust, typescript, python, go, c.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub servers: BTreeMap<String, String>,
}

struct Lang {
    /// Its name in [`Settings::servers`].
    key: &'static str,
    exts: &'static [&'static str],
    /// Command lines tried in order: the first whose program is on PATH runs.
    servers: &'static [&'static str],
}

const LANGS: &[Lang] = &[
    Lang { key: "rust", exts: &["rs"], servers: &["rust-analyzer"] },
    Lang {
        key: "typescript",
        exts: &["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs"],
        servers: &["typescript-language-server --stdio", "vtsls --stdio"],
    },
    Lang {
        key: "python",
        exts: &["py", "pyi"],
        servers: &["basedpyright-langserver --stdio", "pyright-langserver --stdio", "pylsp"],
    },
    Lang { key: "go", exts: &["go"], servers: &["gopls"] },
    Lang { key: "c", exts: &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx"], servers: &["clangd"] },
];

fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

fn lang_of(path: &Path) -> Option<&'static Lang> {
    let ext = ext(path);
    LANGS.iter().find(|l| l.exts.contains(&ext.as_str()))
}

fn language_id(ext: &str) -> &'static str {
    match ext {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" | "pyi" => "python",
        "go" => "go",
        "c" | "h" => "c",
        _ => "cpp",
    }
}

/// The command line that serves `lang` under these settings, if any.
fn command_for(lang: &Lang, s: &Settings) -> Option<String> {
    if s.off {
        return None;
    }
    match s.servers.get(lang.key).map(|c| c.trim()) {
        Some("off") => None,
        Some(c) if !c.is_empty() => Some(c.to_owned()),
        _ => lang
            .servers
            .iter()
            .find(|c| c.split_whitespace().next().is_some_and(super::tools::on_path))
            .map(|c| (*c).to_owned()),
    }
}

/// Whether the `diagnostics` tool can work: some language server is installed and not turned off.
pub fn available(config: &Config) -> Result<(), &'static str> {
    let s = config.lsp.clone().unwrap_or_default();
    if s.off {
        return Err("language servers are turned off in the settings (lsp.off)");
    }
    match LANGS.iter().any(|l| command_for(l, &s).is_some()) {
        true => Ok(()),
        false => {
            Err("no language server is installed (rust-analyzer, typescript-language-server, pyright, gopls or clangd)")
        }
    }
}

// --- Wire format ---------------------------------------------------------------------------------

fn write_frame(w: &mut impl Write, msg: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(msg)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

/// The body of the next message, or None when the stream ends.
fn read_frame(r: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut len = None;
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let header = line.trim_end();
        if header.is_empty() {
            match len {
                Some(_) => break,
                None => continue, // a stray blank line before the headers
            }
        }
        if let Some((k, v)) = header.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; len.unwrap_or_default()];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

fn uri_of(path: &Path) -> String {
    Url::from_file_path(path).map(String::from).unwrap_or_else(|()| format!("file://{}", path.display()))
}

fn path_of(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

/// A URI as lair writes it, whatever escaping the server chose.
fn normal(uri: &str) -> String {
    path_of(uri).map_or_else(|| uri.to_owned(), |p| uri_of(&p))
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Diag {
    range: Range,
    #[serde(default)]
    severity: Option<u8>,
    #[serde(default)]
    code: Option<Value>,
    message: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
struct Range {
    start: Pos,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
struct Pos {
    line: usize,
    character: usize,
}

impl Diag {
    /// 1 error, 2 warning, 3 information, 4 hint; a server that leaves it out means an error.
    fn severity(&self) -> u8 {
        self.severity.unwrap_or(1)
    }

    /// Identifies a problem across edits that move it: its kind, message and the text of its line.
    fn key(&self, lines: &[&str]) -> String {
        let text = lines.get(self.range.start.line).map_or("", |l| l.trim());
        format!("{}|{}|{text}", self.severity(), self.message)
    }
}

// --- Rendering -----------------------------------------------------------------------------------

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The problems worth reporting, errors first, each once.
fn shown(diags: Vec<Diag>, warnings: bool, lines: &[&str]) -> Vec<Diag> {
    let mut keep: Vec<Diag> =
        diags.into_iter().filter(|d| d.severity() == 1 || warnings && d.severity() == 2).collect();
    keep.sort_by_key(|d| (d.severity(), d.range.start.line, d.range.start.character));
    let mut seen = Vec::new();
    keep.retain(|d| {
        let k = d.key(lines);
        let first = !seen.contains(&k);
        seen.push(k);
        first
    });
    keep
}

/// What the model reads about one file: a header lair's UIs count errors from (`[lsp] server: N errors
/// in path`), then each problem with its numbered source lines, like `evidence::locations`. With
/// `before`, problems this change introduced are told from those that were there already.
fn render(server: &str, rel: &str, text: &str, diags: &[Diag], before: Option<&[String]>, late: bool) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let keys: Vec<String> = diags.iter().map(|d| d.key(&lines)).collect();
    let errors = diags.iter().filter(|d| d.severity() == 1).count();
    let warnings = diags.len() - errors;
    let mut notes = Vec::new();
    if let Some(before) = before {
        let new = keys.iter().filter(|k| !before.contains(k)).count();
        if !diags.is_empty() {
            notes.push(if new == 0 {
                "all there before this change".to_owned()
            } else {
                format!("{new} new with this change")
            });
        }
        let fixed = before.iter().filter(|k| !keys.contains(k)).count();
        if fixed > 0 {
            notes.push(format!("{fixed} fixed by this change"));
        }
    }
    if late {
        notes.push("reported after the change".into());
    }
    let notes = if notes.is_empty() { String::new() } else { format!(" ({})", notes.join("; ")) };
    let count = match (errors, warnings) {
        (0, 0) => "no errors".to_owned(),
        (e, 0) => plural(e, "error"),
        (e, w) => format!("{}, {}", plural(e, "error"), plural(w, "warning")),
    };
    let mut out = format!("[lsp] {server}: {count} in {rel}{notes}");
    for (d, key) in diags.iter().zip(&keys).take(MAX_SHOWN) {
        let (line, col) = (d.range.start.line + 1, d.range.start.character + 1);
        let kind = if d.severity() == 1 { "error" } else { "warning" };
        let code = match &d.code {
            Some(Value::String(c)) => format!("[{c}]"),
            Some(Value::Number(c)) => format!("[{c}]"),
            _ => String::new(),
        };
        let message: String = d.message.lines().next().unwrap_or_default().chars().take(300).collect();
        let new = if before.is_some_and(|b| !b.contains(key)) { " (new)" } else { "" };
        out.push_str(&format!("\n{rel}:{line}:{col}: {kind}{code}: {message}{new}"));
        for (j, text) in lines.iter().enumerate().take(line + AROUND).skip(line.saturating_sub(AROUND + 1)) {
            out.push_str(&format!("\n{}{:>4}| {text}", if j + 1 == line { ">" } else { " " }, j + 1));
        }
    }
    if diags.len() > MAX_SHOWN {
        out.push_str(&format!("\n… and {} more", diags.len() - MAX_SHOWN));
    }
    out
}

/// Errors counted in a tool's output by the `[lsp]` headers lair added to it, for the UIs' badges.
pub fn errors_in(output: &str) -> usize {
    output
        .lines()
        .filter_map(|l| l.strip_prefix("[lsp] "))
        .filter_map(|l| {
            let (_, rest) = l.split_once(": ")?;
            rest.split(' ').next()?.parse::<usize>().ok().filter(|_| rest.contains(" error"))
        })
        .sum()
}

// --- The client ----------------------------------------------------------------------------------

/// A file the server has open: what it was last sent, and what the model was last told about it.
struct Doc {
    version: i64,
    /// The signal count when the text was sent: only a report that came after it is about this text.
    sent: u64,
    text: String,
    /// The problems the model was last told about; None until it was told anything.
    told: Option<Vec<String>>,
}

struct Pushed {
    version: Option<i64>,
    seq: u64,
    items: Vec<Diag>,
}

#[derive(Default)]
struct Docs {
    open: HashMap<String, Doc>,
    pushed: HashMap<String, Pushed>,
    /// Pulled reports, for the text last sent (cleared on each change).
    pulled: HashMap<String, Vec<Diag>>,
    /// Files changed while the server was starting, opened once it is ready.
    waiting: HashMap<String, PathBuf>,
}

impl Docs {
    /// What the server reported on the text last sent, once it has.
    fn current(&self, uri: &str) -> Option<Vec<Diag>> {
        let doc = self.open.get(uri)?;
        let push = self.pushed.get(uri).filter(|p| p.seq > doc.sent && p.version.is_none_or(|v| v >= doc.version));
        let pull = self.pulled.get(uri);
        if push.is_none() && pull.is_none() {
            return None;
        }
        Some(push.map(|p| &p.items).into_iter().chain(pull).flatten().cloned().collect())
    }
}

struct Server {
    /// The program, for messages: `rust-analyzer`.
    name: String,
    root: PathBuf,
    child: Mutex<Child>,
    /// Messages for the writer thread, so no one ever blocks on the server's stdin.
    outbox: mpsc::Sender<Value>,
    pending: Mutex<HashMap<i64, oneshot::Sender<Value>>>,
    next: AtomicI64,
    docs: Mutex<Docs>,
    /// The server's capabilities, once `initialize` answered.
    caps: OnceLock<Value>,
    dead: AtomicBool,
    /// Counts every change worth waking a waiter for: a report, readiness, death.
    signal: watch::Sender<u64>,
}

type Key = (PathBuf, &'static str);
/// The servers of this session, by workspace and language; None for one that could not start, so it
/// isn't tried on every edit.
// shortcut: a server that dies is not restarted; restart lair (or retry the start) if that proves common.
static SERVERS: LazyLock<Mutex<HashMap<Key, Option<Arc<Server>>>>> = LazyLock::new(Default::default);

impl Server {
    fn start(root: &Path, command: &str, mode: SandboxMode) -> Result<Arc<Server>> {
        let mut cmd = sandbox::std_command(root, command, mode)?;
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        // Its own process group, so stopping it also stops what it started (cargo check, tsserver).
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            bail!("no pipes to the language server");
        };
        let name = command.split_whitespace().next().unwrap_or(command);
        let name = Path::new(name).file_name().map_or(name.into(), |n| n.to_string_lossy().into_owned());
        let (outbox, inbox) = mpsc::channel::<Value>();
        let server = Arc::new(Server {
            name,
            root: root.to_owned(),
            child: Mutex::new(child),
            outbox,
            pending: Default::default(),
            next: AtomicI64::new(1),
            docs: Default::default(),
            caps: OnceLock::new(),
            dead: AtomicBool::new(false),
            signal: watch::Sender::new(0),
        });
        std::thread::spawn(move || {
            for msg in inbox {
                if write_frame(&mut stdin, &msg).is_err() {
                    break;
                }
            }
        });
        let reader = server.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            while let Ok(Some(body)) = read_frame(&mut r) {
                if let Ok(msg) = serde_json::from_slice::<Value>(&body) {
                    reader.handle(msg);
                }
            }
            reader.dead.store(true, Ordering::Relaxed);
            reader.bump();
        });
        tokio::spawn(server.clone().initialize());
        Ok(server)
    }

    fn bump(&self) {
        self.signal.send_modify(|n| *n += 1);
    }

    fn seq(&self) -> u64 {
        *self.signal.borrow()
    }

    fn ready(&self) -> bool {
        self.caps.get().is_some() && !self.dead.load(Ordering::Relaxed)
    }

    fn notify(&self, method: &str, params: Value) {
        let _ = self.outbox.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn request(&self, method: &str, params: Value) -> (i64, oneshot::Receiver<Value>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let _ = self.outbox.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        (id, rx)
    }

    /// One message from the server: a response, a request lair answers with defaults, or a report.
    fn handle(&self, msg: Value) {
        let method = msg.get("method").and_then(Value::as_str);
        match (method, msg.get("id")) {
            (None, Some(id)) => {
                if let Some(tx) = id.as_i64().and_then(|id| self.pending.lock().unwrap().remove(&id)) {
                    let _ = tx.send(msg);
                }
            }
            (Some(method), Some(id)) => {
                // Settings asked for get "use your defaults"; registrations and progress are acknowledged.
                let result = match method {
                    "workspace/configuration" => {
                        let n = msg.pointer("/params/items").and_then(Value::as_array).map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; n])
                    }
                    _ => Value::Null,
                };
                let _ = self.outbox.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
            }
            (Some("textDocument/publishDiagnostics"), None) => {
                let Some(params) = msg.get("params") else { return };
                let Some(uri) = params.get("uri").and_then(Value::as_str) else { return };
                let items: Vec<Diag> =
                    params.get("diagnostics").and_then(|d| serde_json::from_value(d.clone()).ok()).unwrap_or_default();
                let version = params.get("version").and_then(Value::as_i64);
                let mut docs = self.docs.lock().unwrap();
                self.bump();
                docs.pushed.insert(normal(uri), Pushed { version, seq: self.seq(), items });
            }
            _ => {}
        }
    }

    async fn initialize(self: Arc<Self>) {
        let uri = uri_of(&self.root);
        let name = self.root.file_name().map_or("workspace".into(), |n| n.to_string_lossy().into_owned());
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "lair", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": uri,
            "rootPath": self.root,
            "workspaceFolders": [{ "uri": uri, "name": name }],
            "capabilities": {
                "general": { "positionEncodings": ["utf-16"] },
                "textDocument": {
                    "synchronization": { "didSave": true },
                    "publishDiagnostics": { "versionSupport": true },
                    "diagnostic": { "dynamicRegistration": false },
                },
                "workspace": { "workspaceFolders": true },
            },
        });
        let (_, rx) = self.request("initialize", params);
        match tokio::time::timeout(INIT, rx).await {
            Ok(Ok(reply)) if reply.get("result").is_some() => {
                self.notify("initialized", json!({}));
                let _ = self.caps.set(reply["result"]["capabilities"].clone());
                let waiting = std::mem::take(&mut self.docs.lock().unwrap().waiting);
                for (uri, path) in waiting {
                    self.sync(&uri, &path);
                }
            }
            _ => {
                self.dead.store(true, Ordering::Relaxed);
                self.kill();
            }
        }
        self.bump();
    }

    /// Sends the file's text as it is on disk now: didOpen the first time, the whole text in a didChange
    /// after, then didSave (rust-analyzer runs `cargo check` on save). False when the server has it already.
    fn sync(&self, uri: &str, path: &Path) -> bool {
        let Ok(text) = std::fs::read_to_string(path) else { return false };
        let msg = {
            let mut docs = self.docs.lock().unwrap();
            let seq = self.seq();
            docs.pulled.remove(uri);
            match docs.open.get_mut(uri) {
                Some(doc) if doc.text == text => return false,
                Some(doc) => {
                    (doc.version, doc.sent, doc.text) = (doc.version + 1, seq, text.clone());
                    let id = json!({ "uri": uri, "version": doc.version });
                    ("textDocument/didChange", json!({ "textDocument": id, "contentChanges": [{ "text": text }] }))
                }
                None => {
                    let doc = json!({ "uri": uri, "languageId": language_id(&ext(path)), "version": 1, "text": text });
                    docs.open.insert(uri.to_owned(), Doc { version: 1, sent: seq, text, told: None });
                    ("textDocument/didOpen", json!({ "textDocument": doc }))
                }
            }
        };
        self.notify(msg.0, msg.1);
        self.notify("textDocument/didSave", json!({ "textDocument": { "uri": uri } }));
        true
    }

    /// Waits until `f` gives something, or the deadline passes.
    async fn until<T>(&self, deadline: Instant, mut f: impl FnMut() -> Option<T>) -> Option<T> {
        let mut rx = self.signal.subscribe();
        loop {
            if let Some(t) = f() {
                return Some(t);
            }
            let wake = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), rx.changed());
            if wake.await.is_err() {
                return f();
            }
        }
    }

    /// The server's report on `uri` after its latest text, waiting for it until `deadline`.
    async fn verdict(&self, uri: &str, deadline: Instant) -> Option<Vec<Diag>> {
        let pull = self.caps.get().and_then(|c| c.get("diagnosticProvider")).is_some_and(|p| !p.is_null());
        if pull {
            let (id, rx) = self.request("textDocument/diagnostic", json!({ "textDocument": { "uri": uri } }));
            match tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), rx).await {
                Ok(Ok(reply)) => {
                    if let Some(items) =
                        reply.pointer("/result/items").and_then(|i| serde_json::from_value(i.clone()).ok())
                    {
                        self.docs.lock().unwrap().pulled.insert(uri.to_owned(), items);
                    }
                }
                _ => {
                    self.pending.lock().unwrap().remove(&id);
                }
            }
        }
        self.until(deadline, || self.docs.lock().unwrap().current(uri)).await?;
        // A newer report often follows right away (syntax, then types).
        let seen = self.seq();
        let settle = deadline.min(Instant::now() + SETTLE);
        let _ = self.until(settle, || (self.seq() != seen).then_some(())).await;
        self.docs.lock().unwrap().current(uri)
    }

    fn kill(&self) {
        let mut child = self.child.lock().unwrap();
        #[cfg(unix)]
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .stderr(Stdio::null())
            .status();
        let _ = child.kill();
        let _ = child.wait();
    }

    /// shutdown, then exit, as the protocol asks; killed if it doesn't go within a moment.
    fn stop(&self) {
        if self.ready() {
            let (id, _rx) = self.request("shutdown", Value::Null);
            let asked = Instant::now();
            while self.pending.lock().unwrap().contains_key(&id) && asked.elapsed() < Duration::from_millis(500) {
                std::thread::sleep(Duration::from_millis(10));
            }
            self.notify("exit", Value::Null);
            while asked.elapsed() < Duration::from_millis(800) {
                if self.child.lock().unwrap().try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.kill();
    }
}

/// The running server for `file`'s language in `ws`, started now if it isn't yet.
fn server_for(ws: &Path, file: &Path, config: &Config) -> Option<Arc<Server>> {
    let lang = lang_of(file)?;
    let root = ws.canonicalize().ok()?;
    let mut all = SERVERS.lock().unwrap();
    let key = (root.clone(), lang.key);
    if let Some(s) = all.get(&key) {
        return s.clone().filter(|s| !s.dead.load(Ordering::Relaxed));
    }
    let command = command_for(lang, &config.lsp.clone().unwrap_or_default());
    let started = command.and_then(|c| Server::start(&root, &c, config.sandbox()).ok());
    all.insert(key, started.clone());
    started
}

/// A file about to change, watched so the server's verdict on the change can follow it.
pub struct Watch {
    server: Arc<Server>,
    file: PathBuf,
    uri: String,
    rel: String,
    /// What the server had reported on the file before the change, when it had.
    before: Option<Vec<String>>,
    warnings: bool,
}

/// Called before a write to `rel`: starts the language server for it if one is installed, and notes what
/// it reported on the file so far. None when no server serves the file.
pub fn watch(ws: &Path, rel: &str, config: &Config) -> Option<Watch> {
    lang_of(Path::new(rel))?;
    let file = crate::jail::creatable(ws, rel).ok()?;
    let server = server_for(ws, &file, config)?;
    let uri = uri_of(&file);
    let before = match std::fs::read_to_string(&file) {
        Err(_) => Some(Vec::new()), // a new file: every problem in it is new
        Ok(text) => {
            let docs = server.docs.lock().unwrap();
            let lines: Vec<&str> = text.lines().collect();
            match docs.current(&uri) {
                Some(diags) => Some(diags.iter().map(|d| d.key(&lines)).collect()),
                None => docs.open.get(&uri).and_then(|d| d.told.clone()),
            }
        }
    };
    let warnings = config.lsp.as_ref().is_some_and(|s| s.warnings);
    Some(Watch { server, file, uri, rel: rel.to_owned(), before, warnings })
}

impl Watch {
    /// What the server says about the file now, waiting for it up to `wait`; a note that the report
    /// comes later when the server is not there yet.
    async fn report(self, wait: Duration) -> String {
        let deadline = Instant::now() + wait;
        let s = &self.server;
        let settled = s.until(deadline, || (s.ready() || s.dead.load(Ordering::Relaxed)).then_some(())).await;
        if s.dead.load(Ordering::Relaxed) {
            return String::new();
        }
        if settled.is_none() {
            let mut docs = s.docs.lock().unwrap();
            if s.ready() {
                drop(docs);
                s.sync(&self.uri, &self.file);
            } else {
                docs.waiting.insert(self.uri.clone(), self.file.clone());
            }
            return format!(
                "[lsp] {} is still starting; its errors for {} will come with a later step",
                s.name, self.rel
            );
        }
        s.sync(&self.uri, &self.file);
        let found = s.verdict(&self.uri, deadline).await;
        let mut docs = s.docs.lock().unwrap();
        let Some(doc) = docs.open.get_mut(&self.uri) else { return String::new() };
        let Some(diags) = found else {
            doc.told = None;
            return format!(
                "[lsp] {} has not reported on {} yet (it may still be indexing); its errors will come with a later step",
                s.name, self.rel
            );
        };
        let lines: Vec<&str> = doc.text.lines().collect();
        let diags = shown(diags, self.warnings, &lines);
        doc.told = Some(diags.iter().map(|d| d.key(&lines)).collect());
        render(&s.name, &self.rel, &doc.text, &diags, self.before.as_deref(), false)
    }

    /// `done` (a write's result) with the server's verdict on the file added.
    pub async fn after(self, done: String) -> String {
        match self.report(AFTER_EDIT).await {
            r if r.is_empty() => done,
            r => format!("{done}\n{r}"),
        }
    }
}

fn servers_of(ws: &Path) -> Vec<Arc<Server>> {
    let Ok(root) = ws.canonicalize() else { return Vec::new() };
    let all = SERVERS.lock().unwrap();
    all.iter().filter(|((r, _), _)| *r == root).filter_map(|(_, s)| s.clone()).collect()
}

fn rel_of(root: &Path, uri: &str) -> String {
    path_of(uri)
        .map(|p| p.strip_prefix(root).map(Path::to_path_buf).unwrap_or(p).to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|| uri.to_owned())
}

/// Reports that arrived after their write's result (a server still indexing then), and changes in what a
/// server says about the files the agent changed (rust-analyzer's `cargo check` ends after the edit), for
/// lair to add to the next step's result. Empty when there is nothing new.
pub fn late(ws: &Path, config: &Config) -> String {
    let warnings = config.lsp.as_ref().is_some_and(|s| s.warnings);
    let mut out = Vec::new();
    for s in servers_of(ws) {
        let mut docs = s.docs.lock().unwrap();
        let uris: Vec<String> = docs.open.keys().cloned().collect();
        for uri in uris {
            let Some(diags) = docs.current(&uri) else { continue };
            let doc = docs.open.get_mut(&uri).expect("listed above");
            let lines: Vec<&str> = doc.text.lines().collect();
            let diags = shown(diags, warnings, &lines);
            let keys: Vec<String> = diags.iter().map(|d| d.key(&lines)).collect();
            if doc.told.as_ref() == Some(&keys) {
                continue;
            }
            out.push(render(&s.name, &rel_of(&s.root, &uri), &doc.text, &diags, None, true));
            doc.told = Some(keys);
        }
    }
    out.join("\n")
}

/// The `diagnostics` tool: the errors in one file (starting its server if needed), or, without a path,
/// every error the running servers have reported in the workspace.
pub async fn diagnostics(ws: &Path, path: Option<&str>, config: &Config) -> Result<String> {
    if let Some(rel) = path {
        crate::jail::existing(ws, rel)?;
        let Some(mut w) = watch(ws, rel, config) else {
            bail!("no language server for {rel} is installed or it could not start");
        };
        w.before = None;
        return Ok(w.report(ASKED).await);
    }
    let warnings = config.lsp.as_ref().is_some_and(|s| s.warnings);
    let servers = servers_of(ws);
    if servers.is_empty() {
        return Ok("No language server runs for this workspace yet; give a path to start the one for that \
                   file's language."
            .into());
    }
    let mut out = Vec::new();
    for s in &servers {
        let docs = s.docs.lock().unwrap();
        let mut files: Vec<(&String, &Pushed)> = docs.pushed.iter().collect();
        files.sort_by_key(|(uri, _)| *uri);
        for (uri, pushed) in files {
            let text = docs
                .open
                .get(uri)
                .map(|d| d.text.clone())
                .or_else(|| path_of(uri).and_then(|p| std::fs::read_to_string(p).ok()))
                .unwrap_or_default();
            let lines: Vec<&str> = text.lines().collect();
            let diags = shown(pushed.items.clone(), warnings, &lines);
            if !diags.is_empty() {
                out.push(render(&s.name, &rel_of(&s.root, uri), &text, &diags, None, false));
            }
        }
    }
    let names: Vec<&str> = servers.iter().map(|s| s.name.as_str()).collect();
    Ok(match out.len() {
        0 => format!("[lsp] {}: no errors reported in the workspace", names.join(", ")),
        n if n > MAX_FILES => format!("{}\n… and {} more files", out[..MAX_FILES].join("\n"), n - MAX_FILES),
        _ => out.join("\n"),
    })
}

/// Stops every language server; called when lair exits.
pub fn stop_all() {
    let all: Vec<Arc<Server>> = SERVERS.lock().unwrap().drain().filter_map(|(_, s)| s).collect();
    for s in all {
        s.stop();
    }
}

/// Stops the language servers of the workspaces in `dir` (a real path). The folder is being deleted, so
/// they are killed without the goodbyes of [`stop_all`].
pub fn stop_in(dir: &Path) {
    let gone: Vec<Arc<Server>> =
        SERVERS.lock().unwrap().extract_if(|(root, _), _| root.starts_with(dir)).filter_map(|(_, s)| s).collect();
    for s in gone {
        s.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Held by the tests that stop servers: `stop_all` would take another test's too.
    static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn diag(line: usize, severity: u8, message: &str) -> Diag {
        Diag {
            range: Range { start: Pos { line, character: 4 } },
            severity: Some(severity),
            code: None,
            message: message.into(),
        }
    }

    #[test]
    fn frames_round_trip_and_tolerate_extra_headers() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &json!({"id": 1, "result": "é"})).unwrap();
        write_frame(&mut wire, &json!({"method": "x"})).unwrap();
        let text = String::from_utf8(wire.clone()).unwrap();
        assert!(text.starts_with("Content-Length: 22\r\n\r\n{"), "{text}");
        let mut r = std::io::Cursor::new(wire);
        let first: Value = serde_json::from_slice(&read_frame(&mut r).unwrap().unwrap()).unwrap();
        assert_eq!(first["result"], "é", "the length counts bytes, not characters");
        assert!(read_frame(&mut r).unwrap().is_some());
        assert!(read_frame(&mut r).unwrap().is_none(), "end of stream");
        let other = b"content-length: 2\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}";
        assert_eq!(read_frame(&mut std::io::Cursor::new(&other[..])).unwrap().unwrap(), b"{}");
    }

    #[cfg(unix)]
    #[test]
    fn published_diagnostics_are_parsed_and_kept_per_file() {
        let (outbox, _inbox) = mpsc::channel();
        let s = Server {
            name: "fake".into(),
            root: PathBuf::from("/w"),
            child: Mutex::new(std::process::Command::new("true").spawn().unwrap()),
            outbox,
            pending: Default::default(),
            next: AtomicI64::new(1),
            docs: Default::default(),
            caps: OnceLock::new(),
            dead: AtomicBool::new(false),
            signal: watch::Sender::new(0),
        };
        let uri = uri_of(Path::new("/w/a b.rs"));
        s.docs.lock().unwrap().open.insert(uri.clone(), Doc { version: 2, sent: 0, text: "x".into(), told: None });
        let publish = |version: i64| {
            json!({"method": "textDocument/publishDiagnostics", "params": {"uri": "file:///w/a%20b.rs", "version": version,
                "diagnostics": [{"range": {"start": {"line": 0, "character": 1}, "end": {"line": 0, "character": 2}},
                "severity": 1, "code": "E0308", "source": "rustc", "message": "mismatched types"}]}})
        };
        s.handle(publish(1));
        assert_eq!(s.docs.lock().unwrap().current(&uri), None, "a report on an older version is not about this text");
        s.handle(publish(2));
        let now = s.docs.lock().unwrap().current(&uri).unwrap();
        assert_eq!(
            (now.len(), now[0].message.as_str(), now[0].code.clone()),
            (1, "mismatched types", Some(json!("E0308")))
        );
        let (id, mut rx) = s.request("initialize", json!({}));
        s.handle(json!({"id": id, "result": {"capabilities": {}}}));
        assert!(rx.try_recv().is_ok(), "responses reach their request");
        let _ = s.child.lock().unwrap().wait();
    }

    #[test]
    fn reports_number_the_lines_and_tell_new_problems_from_old() {
        let text = "fn main() {\n    let x: u32 = \"a\";\n    foo();\n}\n";
        let lines: Vec<&str> = text.lines().collect();
        let old = diag(2, 1, "cannot find function `foo`");
        let new = diag(1, 1, "mismatched types\nexpected u32");
        let before = vec![old.key(&lines), diag(3, 1, "gone").key(&lines)];
        let diags = shown(vec![old, diag(1, 2, "unused"), new], false, &lines);
        let r = render("rust-analyzer", "src/main.rs", text, &diags, Some(&before), false);
        assert!(
            r.starts_with(
                "[lsp] rust-analyzer: 2 errors in src/main.rs (1 new with this change; 1 fixed by this change)\n"
            ),
            "{r}"
        );
        assert!(
            r.contains("src/main.rs:2:5: error: mismatched types (new)\n    1| fn main() {\n>   2|     let x"),
            "{r}"
        );
        assert!(r.contains("src/main.rs:3:5: error: cannot find function `foo`\n"), "an old problem is not new: {r}");
        assert!(
            !r.contains("unused") && !r.contains("expected u32"),
            "no warnings by default, one line per message: {r}"
        );
        assert_eq!(errors_in(&format!("a.rs written (4 lines)\n{r}")), 2);
        let clean = render("clangd", "a.c", "int x;\n", &[], Some(&before), true);
        assert_eq!(clean, "[lsp] clangd: no errors in a.c (2 fixed by this change; reported after the change)");
        assert_eq!(errors_in(&clean), 0);
        let both = shown(vec![diag(0, 2, "w"), diag(0, 1, "e"), diag(0, 1, "e")], true, &["int x;"]);
        assert_eq!(both.len(), 2, "duplicates go, warnings stay when asked");
        assert!(
            render("clangd", "a.c", "int x;", &both, None, false)
                .starts_with("[lsp] clangd: 1 error, 1 warning in a.c\n")
        );
    }

    #[test]
    fn servers_are_chosen_by_extension_and_settings() {
        assert_eq!(lang_of(Path::new("src/App.TSX")).map(|l| l.key), Some("typescript"));
        assert_eq!(lang_of(Path::new("README.md")).map(|l| l.key), None);
        assert_eq!(language_id("tsx"), "typescriptreact");
        let rust = &LANGS[0];
        let mut s = Settings::default();
        s.servers.insert("rust".into(), "/opt/ra --log".into());
        assert_eq!(command_for(rust, &s).as_deref(), Some("/opt/ra --log"));
        s.servers.insert("rust".into(), "off".into());
        assert_eq!(command_for(rust, &s), None);
        assert_eq!(command_for(rust, &Settings { off: true, ..Default::default() }), None);
        // An absolute path on this OS; `/w` is not one on Windows.
        let uri = uri_of(&std::env::temp_dir().join("a b.rs"));
        assert!(uri.ends_with("/a%20b.rs"), "{uri}");
        assert_eq!(normal(&uri.replace("%20", " ")), uri);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_folder_that_goes_takes_only_its_own_servers() {
        let _alone = ALONE.lock().await;
        let top = std::env::temp_dir().join(format!("lair-lsp-gone-{}", std::process::id()));
        let (gone, stays) = (top.join("gone/sub"), top.join("stays"));
        // Never answers, like a server still starting: it has to be stopped all the same.
        let lsp = Settings { servers: [("c".to_owned(), "sleep 303".to_owned())].into(), ..Default::default() };
        let config = Config { lsp: Some(lsp), ..Default::default() };
        for ws in [&gone, &stays] {
            std::fs::create_dir_all(ws).unwrap();
            assert!(watch(ws, "a.c", &config).is_some());
        }
        let server = servers_of(&gone).remove(0);
        crate::agent::process::stop_in(&top.join("gone"));
        assert!(servers_of(&gone).is_empty());
        assert!(server.child.lock().unwrap().try_wait().unwrap().is_some(), "its process ended");
        assert_eq!(servers_of(&stays).len(), 1, "another workspace keeps its server");
        crate::agent::process::stop_in(&top);
        let _ = std::fs::remove_dir_all(&top);
    }

    /// A real server, when one is installed: clangd, rust-analyzer or typescript-language-server.
    #[tokio::test]
    async fn a_real_language_server_reports_an_error_and_its_fix() {
        let works = |p: &str| {
            std::process::Command::new(p)
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        };
        let Some((file, broken, fixed)) = [
            ("clangd", "a.c", "int main(void) { return y; }\n", "int main(void) { return 0; }\n"),
            ("rust-analyzer", "src/main.rs", "fn main() { let x: u32 = \"a\"; }\n", "fn main() { let _x: u32 = 1; }\n"),
            ("typescript-language-server", "a.ts", "const x: number = \"a\";\n", "export const x: number = 1;\n"),
        ]
        .into_iter()
        .find(|(p, ..)| works(p))
        .map(|(_, f, b, x)| (f, b, x)) else {
            return; // none installed here
        };
        let _alone = ALONE.lock().await;
        let ws = std::env::temp_dir().join(format!("lair-lsp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(ws.join("src")).unwrap();
        std::fs::write(ws.join("Cargo.toml"), "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
            .unwrap();
        // The default sandbox, as the agent runs it: bubblewrap or Seatbelt when present.
        let config = Config::default();
        let w = watch(&ws, file, &config).expect("a server for the file");
        std::fs::write(ws.join(file), broken).unwrap();
        let mut r = w.report(Duration::from_secs(60)).await;
        // rust-analyzer may answer only once it has indexed: give it time, as a later step would.
        for _ in 0..30 {
            if errors_in(&r) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            r = late(&ws, &config);
        }
        assert!(errors_in(&r) > 0 && (r.contains("(new)") || r.contains("reported after")), "{r}");
        let w = watch(&ws, file, &config).unwrap();
        std::fs::write(ws.join(file), fixed).unwrap();
        let r = w.report(Duration::from_secs(60)).await;
        assert!(r.contains("no errors") && r.contains("fixed by this change"), "{r}");
        stop_all();
        assert!(servers_of(&ws).is_empty());
        std::fs::remove_dir_all(&ws).ok();
    }
}
