//! Hooks: the user's commands, run at fixed points of a turn, in Claude Code's format so the same
//! scripts work in both. A settings file holds `{"hooks": {"PreToolUse": [{"matcher": "Bash|Edit",
//! "hooks": [{"type": "command", "command": "./check.sh", "timeout": 30}]}]}}`; the files read are listed
//! by [`crate::import::hook_files`].
//!
//! A hook gets the event as JSON on stdin (Claude Code's field names, and its tool names for lair's
//! tools). Exit code 2 blocks: the tool call isn't run, the prompt isn't sent, or the turn doesn't end,
//! and stderr says why (to the model, or to the user for a prompt). A JSON object on stdout can decide
//! the same way (`decision`, `continue`, `hookSpecificOutput`). Any other failure, or a timeout, is
//! written to the audit log and the turn goes on: a broken hook never breaks a turn.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

use crate::store::ToolStatus;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Characters of a hook's output kept for the model or the user.
const OUTPUT_CHARS: usize = 4000;

pub const SESSION_START: &str = "SessionStart";
pub const USER_PROMPT_SUBMIT: &str = "UserPromptSubmit";
pub const PRE_TOOL_USE: &str = "PreToolUse";
pub const POST_TOOL_USE: &str = "PostToolUse";
pub const STOP: &str = "Stop";

#[derive(Deserialize, Default)]
struct Settings {
    #[serde(default)]
    hooks: std::collections::HashMap<String, Vec<Group>>,
}

#[derive(Deserialize, Clone)]
struct Group {
    #[serde(default)]
    matcher: String,
    #[serde(default)]
    hooks: Vec<Hook>,
}

#[derive(Deserialize, Clone)]
struct Hook {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    command: String,
    /// Seconds.
    timeout: Option<f64>,
}

/// The hooks in effect for one turn.
#[derive(Default)]
pub struct Hooks {
    /// (event, group), in file order.
    groups: Vec<(String, Group)>,
    workspace: PathBuf,
}

/// What the hooks of one event decided.
#[derive(Default, Debug, PartialEq)]
pub struct Outcome {
    /// Blocked, and why.
    pub block: Option<String>,
    /// Text the hooks want the model to read.
    pub context: Vec<String>,
    /// A PreToolUse hook approved the call: no need to ask the user.
    pub allow: bool,
    /// A PreToolUse hook wants the user asked even if they allowed the tool before.
    pub ask: bool,
}

fn read(path: &Path) -> Settings {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// The `hooks` section of a settings file as it is written; `null` without one.
pub fn section(path: &Path) -> Value {
    let file = std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    file.and_then(|f| f.get("hooks").cloned()).unwrap_or_default()
}

/// One line per hook in a settings file, for listings: `PreToolUse [Bash] → ./check.sh`.
pub fn describe(path: &Path) -> Vec<String> {
    let mut events: Vec<(String, Vec<Group>)> = read(path).hooks.into_iter().collect();
    events.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (event, groups) in events {
        for g in groups {
            let matcher = if g.matcher.is_empty() { String::new() } else { format!(" [{}]", g.matcher) };
            for h in g.hooks.iter().filter(|h| h.kind == "command") {
                out.push(format!("{event}{matcher} → {}", h.command));
            }
        }
    }
    out
}

/// Claude Code's names for a lair tool: what matchers and hook scripts written for it expect.
pub fn claude_names(tool: &str) -> &'static [&'static str] {
    match tool {
        "run_command" => &["Bash"],
        "edit_file" => &["Edit", "MultiEdit"],
        "write_file" => &["Write"],
        "read_file" => &["Read"],
        "list_dir" => &["LS", "Glob"],
        "search_files" => &["Grep", "Glob"],
        "fetch_url" => &["WebFetch"],
        "web_search" => &["WebSearch"],
        "update_plan" => &["TodoWrite"],
        _ => &[],
    }
}

/// Whether a matcher picks one of `names`: empty or `*` picks all; `A|B` either; `.*` stands for anything.
// shortcut: matchers are whole-name patterns where only `|` and `.*` are special, which covers what
// Claude Code users write (`Edit|Write`, `mcp__github__.*`); add a regex crate if fuller regexes show up.
fn matches(matcher: &str, names: &[&str]) -> bool {
    let m = matcher.trim();
    if m.is_empty() || m == "*" {
        return true;
    }
    m.split('|').any(|alt| names.iter().any(|n| glob(alt.trim(), n)))
}

fn glob(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split(".*").collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !name.starts_with(first) || !name[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}

/// The tool's arguments with Claude Code's names added (`file_path`, `old_string`, `new_string`).
fn tool_input(arguments: &Value) -> Value {
    let mut input = arguments.clone();
    if let Some(o) = input.as_object_mut() {
        for (lair, claude) in [("path", "file_path"), ("find", "old_string"), ("replace", "new_string")] {
            if let Some(v) = o.get(lair).cloned() {
                o.entry(claude).or_insert(v);
            }
        }
    }
    input
}

impl Hooks {
    /// The hooks configured for a turn in `ws`.
    pub fn load(ws: &Path) -> Self {
        let mut groups = Vec::new();
        for file in crate::import::hook_files(ws) {
            let mut events: Vec<(String, Vec<Group>)> = read(&file).hooks.into_iter().collect();
            events.sort_by(|a, b| a.0.cmp(&b.0));
            for (event, gs) in events {
                groups.extend(gs.into_iter().map(|g| (event.clone(), g)));
            }
        }
        Self { groups, workspace: ws.to_owned() }
    }

    /// Hooks from one settings file's text, for tests elsewhere.
    #[cfg(test)]
    pub fn parse(ws: &Path, json: &str) -> Self {
        let settings: Settings = serde_json::from_str(json).expect("valid hooks");
        let groups =
            settings.hooks.into_iter().flat_map(|(e, gs)| gs.into_iter().map(move |g| (e.clone(), g))).collect();
        Self { groups, workspace: ws.to_owned() }
    }

    fn any(&self, event: &str) -> bool {
        self.groups.iter().any(|(e, _)| e == event)
    }

    /// Before a tool runs.
    pub async fn pre_tool(&self, conv: &str, tool: &str, arguments: &Value) -> Outcome {
        let fields = self.tool_fields(tool, arguments);
        self.fire(PRE_TOOL_USE, conv, Some(tool), fields).await
    }

    /// After a tool ran successfully.
    pub async fn post_tool(&self, conv: &str, tool: &str, arguments: &Value, output: &str) -> Outcome {
        let mut fields = self.tool_fields(tool, arguments);
        fields["tool_response"] = json!({ "output": output, "success": true });
        self.fire(POST_TOOL_USE, conv, Some(tool), fields).await
    }

    fn tool_fields(&self, tool: &str, arguments: &Value) -> Value {
        let shown = claude_names(tool).first().copied().unwrap_or(tool);
        json!({ "tool_name": shown, "lair_tool": tool, "tool_input": tool_input(arguments) })
    }

    /// Runs the hooks of `event` (those whose matcher picks `tool`, for tool events), one after another.
    pub async fn fire(&self, event: &str, conv: &str, tool: Option<&str>, fields: Value) -> Outcome {
        let mut outcome = Outcome::default();
        if !self.any(event) {
            return outcome;
        }
        let mut input = json!({
            "session_id": conv,
            "transcript_path": "",
            "cwd": self.workspace,
            "hook_event_name": event,
        });
        if let (Some(o), Value::Object(f)) = (input.as_object_mut(), fields) {
            o.extend(f);
        }
        let names: Vec<&str> =
            tool.into_iter().chain(tool.map(claude_names).unwrap_or_default().iter().copied()).collect();
        let picked = self.groups.iter().filter(|(e, g)| e == event && (tool.is_none() || matches(&g.matcher, &names)));
        for hook in picked.flat_map(|(_, g)| &g.hooks).filter(|h| h.kind == "command" && !h.command.trim().is_empty()) {
            let ran = run(hook, &input, &self.workspace).await;
            let status =
                decide(event, ran.as_ref().map(|(code, out, err)| (*code, out.as_str(), err.as_str())), &mut outcome);
            let detail = match &ran {
                Ok((code, _, err)) => json!({ "event": event, "tool": tool, "exit": code, "stderr": cut(err, 200) }),
                Err(e) => json!({ "event": event, "tool": tool, "error": e }),
            };
            crate::audit::record(conv, &format!("hook:{event}"), &hook.command, &detail, status, None);
            if outcome.block.is_some() {
                break;
            }
        }
        outcome
    }
}

fn cut(s: &str, n: usize) -> String {
    s.trim().chars().take(n).collect()
}

/// Runs one hook: its exit code (None when killed by a signal), stdout and stderr, or why it couldn't run.
async fn run(hook: &Hook, input: &Value, ws: &Path) -> Result<(Option<i32>, String, String), String> {
    let mut cmd = if cfg!(windows) {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(&hook.command);
        c
    } else {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(&hook.command);
        c
    };
    cmd.current_dir(ws)
        .env("CLAUDE_PROJECT_DIR", ws)
        .env("LAIR_PROJECT_DIR", ws)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("couldn't start: {e}"))?;
    let (stdin, input) = (child.stdin.take(), input.to_string());
    // Written while the output is read: a hook that echoes a long input would otherwise wait for lair to read
    // it, and lair for the hook. Dropping stdin at the end is the hook's end of file.
    let write = async move {
        if let Some(mut stdin) = stdin {
            // A hook that doesn't read its input closes the pipe early; that's fine.
            let _ = stdin.write_all(input.as_bytes()).await;
        }
    };
    let limit = hook.timeout.filter(|t| *t > 0.0).map_or(DEFAULT_TIMEOUT, Duration::from_secs_f64);
    match tokio::time::timeout(limit, async { tokio::join!(write, child.wait_with_output()).1 }).await {
        Ok(Ok(out)) => Ok((
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )),
        Ok(Err(e)) => Err(format!("failed: {e}")),
        Err(_) => Err(format!("timed out after {} s", limit.as_secs_f64())),
    }
}

/// Folds one hook's result into `outcome`, Claude Code's way; the status is for the audit log.
fn decide(event: &str, ran: Result<(Option<i32>, &str, &str), &String>, outcome: &mut Outcome) -> ToolStatus {
    let Ok((code, stdout, stderr)) = ran else { return ToolStatus::Error };
    let blocks = matches!(event, PRE_TOOL_USE | POST_TOOL_USE | USER_PROMPT_SUBMIT | STOP);
    match code {
        Some(2) if blocks => {
            let why = cut(stderr, OUTPUT_CHARS);
            outcome.block = Some(if why.is_empty() { format!("a {event} hook said no") } else { why });
            ToolStatus::Denied
        }
        Some(0) => {
            let json = stdout
                .trim_start()
                .starts_with('{')
                .then(|| serde_json::from_str::<Value>(stdout.trim()).ok())
                .flatten();
            let Some(v) = json else {
                // Plain stdout is context only where Claude Code adds it to the conversation.
                if matches!(event, USER_PROMPT_SUBMIT | SESSION_START) && !stdout.trim().is_empty() {
                    outcome.context.push(cut(stdout, OUTPUT_CHARS));
                }
                return ToolStatus::Ok;
            };
            let specific = &v["hookSpecificOutput"];
            let reason = |key: &str| {
                v[key].as_str().or(specific["permissionDecisionReason"].as_str()).map(|s| cut(s, OUTPUT_CHARS))
            };
            if let Some(ctx) = specific["additionalContext"].as_str().filter(|s| !s.trim().is_empty()) {
                outcome.context.push(cut(ctx, OUTPUT_CHARS));
            }
            let decision = specific["permissionDecision"].as_str().or(v["decision"].as_str()).unwrap_or_default();
            if v["continue"] == false {
                outcome.block = Some(reason("stopReason").unwrap_or_else(|| format!("a {event} hook stopped it")));
            } else if matches!(decision, "block" | "deny") && blocks {
                outcome.block = Some(reason("reason").unwrap_or_else(|| format!("a {event} hook said no")));
            } else if matches!(decision, "allow" | "approve") {
                outcome.allow = true;
            } else if decision == "ask" {
                outcome.ask = true;
            }
            if outcome.block.is_some() { ToolStatus::Denied } else { ToolStatus::Ok }
        }
        _ => ToolStatus::Error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matchers_pick_lair_tools_by_claude_code_names() {
        fn names(t: &str) -> Vec<&str> {
            std::iter::once(t).chain(claude_names(t).iter().copied()).collect()
        }
        assert!(matches("Bash", &names("run_command")));
        assert!(matches("Edit|Write", &names("edit_file")));
        assert!(matches("MultiEdit", &names("edit_file")));
        assert!(!matches("Edit|Write", &names("read_file")));
        assert!(matches("", &names("read_file")) && matches("*", &names("read_file")));
        assert!(matches("run_command", &names("run_command")));
        assert!(matches("mcp__github__.*", &names("mcp__github__create_issue")));
        assert!(!matches("mcp__github__.*", &names("mcp__gitlab__x")));
        assert!(matches("mcp__.*__create.*", &names("mcp__github__create_issue")));
        assert!(!matches("Edit", &names("MultiEdit_x")));
    }

    #[test]
    fn tool_input_gets_claude_code_field_names() {
        let input = tool_input(&json!({"path": "a.rs", "find": "x", "replace": "y"}));
        assert_eq!(input["file_path"], "a.rs");
        assert_eq!(input["old_string"], "x");
        assert_eq!(input["new_string"], "y");
        assert_eq!(input["path"], "a.rs");
    }

    fn decided(event: &str, code: i32, stdout: &str, stderr: &str) -> (Outcome, ToolStatus) {
        let mut o = Outcome::default();
        let s = decide(event, Ok((Some(code), stdout, stderr)), &mut o);
        (o, s)
    }

    #[test]
    fn exit_codes_and_json_decide_like_claude_code() {
        let (o, s) = decided(PRE_TOOL_USE, 2, "", "no rm\n");
        assert_eq!((o.block.as_deref(), s), (Some("no rm"), ToolStatus::Denied));
        // SessionStart can't be blocked.
        assert_eq!(decided(SESSION_START, 2, "", "x").0.block, None);
        assert_eq!(decided(PRE_TOOL_USE, 1, "", "oops").1, ToolStatus::Error);
        assert_eq!(decided(PRE_TOOL_USE, 1, "", "oops").0, Outcome::default());
        let deny = r#"{"hookSpecificOutput": {"hookEventName": "PreToolUse", "permissionDecision": "deny", "permissionDecisionReason": "protected file"}}"#;
        assert_eq!(decided(PRE_TOOL_USE, 0, deny, "").0.block.as_deref(), Some("protected file"));
        assert!(decided(PRE_TOOL_USE, 0, r#"{"hookSpecificOutput": {"permissionDecision": "allow"}}"#, "").0.allow);
        assert!(decided(PRE_TOOL_USE, 0, r#"{"decision": "approve"}"#, "").0.allow);
        assert!(decided(PRE_TOOL_USE, 0, r#"{"hookSpecificOutput": {"permissionDecision": "ask"}}"#, "").0.ask);
        let stop = decided(STOP, 0, r#"{"decision": "block", "reason": "run the tests"}"#, "").0;
        assert_eq!(stop.block.as_deref(), Some("run the tests"));
        assert_eq!(decided(USER_PROMPT_SUBMIT, 0, "today is Friday\n", "").0.context, ["today is Friday"]);
        assert!(decided(PRE_TOOL_USE, 0, "plain text", "").0.context.is_empty());
        let ctx = r#"{"hookSpecificOutput": {"additionalContext": "on branch main"}}"#;
        assert_eq!(decided(SESSION_START, 0, ctx, "").0.context, ["on branch main"]);
        assert!(decided(STOP, 0, r#"{"continue": false, "stopReason": "halt"}"#, "").0.block.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn hooks_get_the_event_on_stdin_and_a_failing_one_does_not_block() {
        let dir = std::env::temp_dir().join(format!("lair-hooks-{}", crate::util::random_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let group = |matcher: &str, command: &str| Group {
            matcher: matcher.into(),
            hooks: vec![Hook { kind: "command".into(), command: command.into(), timeout: Some(5.0) }],
        };
        let hooks = Hooks {
            groups: vec![
                (PRE_TOOL_USE.into(), group("Write", "exit 1")),
                (PRE_TOOL_USE.into(), group("Read", "sleep 5")),
                (
                    PRE_TOOL_USE.into(),
                    group("Bash", r#"grep -q '"command":"rm -rf /"' && echo "never rm -rf /" >&2 && exit 2; exit 0"#),
                ),
            ],
            workspace: dir.clone(),
        };
        let blocked = hooks.pre_tool("c", "run_command", &json!({"command": "rm -rf /"})).await;
        assert_eq!(blocked.block.as_deref(), Some("never rm -rf /"));
        assert_eq!(hooks.pre_tool("c", "run_command", &json!({"command": "ls"})).await, Outcome::default());
        assert_eq!(hooks.pre_tool("c", "write_file", &json!({"path": "a"})).await, Outcome::default());
        let mut slow = hooks.groups[1].1.clone();
        slow.hooks[0].timeout = Some(0.2);
        let slow = Hooks { groups: vec![(PRE_TOOL_USE.into(), slow)], workspace: dir.clone() };
        assert_eq!(slow.pre_tool("c", "read_file", &json!({})).await, Outcome::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_timeout_covers_a_long_input_and_echoing_it_works() {
        let input = json!({ "prompt": "x".repeat(300_000) });
        let hook =
            |command: &str, timeout| Hook { kind: "command".into(), command: command.into(), timeout: Some(timeout) };
        let started = std::time::Instant::now();
        let ws = std::env::temp_dir();
        let test = async {
            let (code, out, _) = run(&hook("cat", 10.0), &input, &ws).await.unwrap();
            assert_eq!((code, out), (Some(0), input.to_string()));
            assert!(run(&hook("sleep 30", 0.2), &input, &ws).await.unwrap_err().contains("timed out"));
        };
        tokio::time::timeout(Duration::from_secs(20), test).await.expect("the hook hung");
        assert!(started.elapsed() < Duration::from_secs(15));
    }
}
