//! The tools an agent may call, what each needs from the user, and how each runs.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::agent::sandbox::SandboxMode;
use crate::config::Config;
use crate::jail;
use crate::lair::Lair;
use crate::skills::{Catalog, Manifest};

/// Characters of tool output handed back to the model; small models have small contexts.
const MAX_OUTPUT: usize = 6000;
/// Of those, the share kept from the start; the rest comes from the end, where errors and summaries are.
const HEAD: usize = 2000;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_COMMAND_TIMEOUT: u64 = 600;
const FETCH_LIMIT: usize = 2 * 1024 * 1024;
/// Folders that are built, installed or tool state: never walked by list_dir or search_files.
const SKIP_DIRS: &[&str] =
    &[".git", "node_modules", "target", "dist", "build", "__pycache__", ".venv", "venv", ".next", ".cache", "vendor"];
const MAX_HITS: usize = 80;

/// What a tool's handler works with.
pub struct Ctx<'l> {
    pub lair: &'l Lair,
    /// Web results already numbered in this turn, so citations stay unique across searches.
    pub sources: &'l mut usize,
    /// The folder the file and command tools work in: the workspace, or a turn's own (see `turn::Input`).
    pub workspace: &'l Path,
}

type Running<'a> = Pin<Box<dyn Future<Output = Result<String>> + Send + 'a>>;

pub struct Spec {
    /// What the model writes in a call.
    pub name: &'static str,
    /// What the UI shows for a step.
    pub label: &'static str,
    /// The argument that says what a call is about, shown next to the label.
    pub subject: &'static str,
    /// One line for the model: what the tool does and its arguments.
    pub usage: &'static str,
    /// Changes something or reaches outside this machine, so the user approves each call.
    pub needs_approval: bool,
    /// What the settings must allow for it to work, and what to say when they don't; a tool that can't
    /// work isn't offered to the model.
    ready: fn(&Config) -> Result<(), &'static str>,
    run: for<'a, 'l> fn(&'a mut Ctx<'l>, &'a Value) -> Running<'a>,
}

const NO_SEARXNG: &str = "web search is not set up: set SearXNG in the settings";

fn always(_: &Config) -> Result<(), &'static str> {
    Ok(())
}

pub static SPECS: &[Spec] = &[
    Spec {
        name: "list_dir",
        label: "List folder",
        subject: "path",
        usage: r#"shows the files under a folder as a tree, two levels deep, skipping node_modules, .git and build output. {"path": "."}"#,
        needs_approval: false,
        ready: always,
        run: |c, a| Box::pin(async move { list_dir(c.workspace, str_arg(a, "path").unwrap_or(".")) }),
    },
    Spec {
        name: "search_files",
        label: "Search files",
        subject: "pattern",
        usage: r#"finds the lines containing a text (case-insensitive) in the files under a folder, and file names containing it. {"pattern": "fn main", "path": "."}"#,
        needs_approval: false,
        ready: always,
        run: |c, a| {
            Box::pin(async move { search_files(c.workspace, req(a, "pattern")?, str_arg(a, "path").unwrap_or(".")) })
        },
    },
    Spec {
        name: "read_file",
        label: "Read file",
        subject: "path",
        usage: r#"reads a text file; for a long one, pick lines with start_line and end_line. {"path": "src/app.js", "start_line": 1, "end_line": 200}"#,
        needs_approval: false,
        ready: always,
        run: |c, a| {
            Box::pin(async move {
                read_file(c.workspace, req(a, "path")?, num_arg(a, "start_line"), num_arg(a, "end_line"))
            })
        },
    },
    Spec {
        name: "write_file",
        label: "Write file",
        subject: "path",
        usage: r#"creates a file or replaces all of it with the complete content (folders are created); "append": true adds to its end instead, to write a long file in parts. {"path": "src/app.js", "content": "..."}"#,
        needs_approval: true,
        ready: always,
        run: |c, a| {
            Box::pin(async move {
                let (path, append) = (req(a, "path")?, a.get("append").and_then(Value::as_bool).unwrap_or(false));
                // A file written in parts is only half there: the language server waits for the last part.
                let lsp = (!append).then(|| super::lsp::watch(c.workspace, path, &c.lair.config())).flatten();
                let done = write_file(c.workspace, path, req(a, "content")?, append).await?;
                Ok(match lsp {
                    Some(w) => w.after(done).await,
                    None => done,
                })
            })
        },
    },
    Spec {
        name: "edit_file",
        label: "Edit file",
        subject: "path",
        usage: r#"replaces one piece of a file with new text; "find" must be copied from the file, a few whole lines that appear once. {"path": "a.py", "find": "def old():\n    return 1", "replace": "def new():\n    return 2"}"#,
        needs_approval: true,
        ready: always,
        run: |c, a| {
            Box::pin(async move {
                let path = req(a, "path")?;
                let lsp = super::lsp::watch(c.workspace, path, &c.lair.config());
                let done = edit_file(c.workspace, path, req(a, "find")?, str_arg(a, "replace").unwrap_or("")).await?;
                Ok(match lsp {
                    Some(w) => w.after(done).await,
                    None => done,
                })
            })
        },
    },
    Spec {
        name: "delete_file",
        label: "Delete file",
        subject: "path",
        usage: r#"deletes a file from the workspace. {"path": "old.txt"}"#,
        needs_approval: true,
        ready: always,
        run: |c, a| {
            Box::pin(async move {
                std::fs::remove_file(jail::existing(c.workspace, req(a, "path")?)?)?;
                Ok("deleted".into())
            })
        },
    },
    Spec {
        name: "run_command",
        label: "Run command",
        subject: "command",
        usage: if cfg!(windows) {
            r#"runs a PowerShell command in the workspace folder and returns its output and exit code (120 s unless "timeout" gives up to 600). Servers and watchers need "background": true. {"command": "npm install", "timeout": 300}"#
        } else {
            r#"runs a shell command in the workspace folder and returns its output and exit code (120 s unless "timeout" gives up to 600). Each command starts in a fresh shell: cd and `source venv/bin/activate` don't carry over, so call venv/bin/python directly. Servers and watchers need "background": true, then test them with curl. {"command": "npm install", "timeout": 300}"#
        },
        needs_approval: true,
        ready: always,
        run: |c, a| {
            Box::pin(async move {
                let (command, mode) = (req(a, "command")?, c.lair.config().sandbox());
                if a.get("background").and_then(Value::as_bool).unwrap_or(false) {
                    return super::process::start(c.workspace, command, mode).await;
                }
                let timeout = num_arg(a, "timeout")
                    .map_or(COMMAND_TIMEOUT, |s| Duration::from_secs((s as u64).clamp(1, MAX_COMMAND_TIMEOUT)));
                let (ok, mut text) = run_command_for(c.workspace, command, mode, timeout, may_serve(command)).await?;
                if let Some(hint) = diagnose(&text) {
                    text.push_str(&format!("\n[lair: {hint}]"));
                }
                if !ok {
                    text.push_str(&super::evidence::locations(&text, c.workspace));
                }
                // A failed command is a failed step: the UI marks it and the turn counts it as an error.
                if ok { Ok(text) } else { Err(anyhow::anyhow!(text)) }
            })
        },
    },
    Spec {
        name: "diagnostics",
        label: "Diagnostics",
        subject: "path",
        usage: r#"the compiler and type errors a language server finds in a file, or without "path" all it has reported in the workspace. Edits get them on their own; use this to check a file you did not edit. {"path": "src/app.ts"}"#,
        needs_approval: false,
        ready: super::lsp::available,
        run: |c, a| {
            Box::pin(async move { super::lsp::diagnostics(c.workspace, str_arg(a, "path"), &c.lair.config()).await })
        },
    },
    Spec {
        name: "check_process",
        label: "Check process",
        subject: "id",
        usage: r#"tells whether a background process still runs and shows what it printed since the last check. {"id": 1}"#,
        needs_approval: false,
        ready: always,
        run: |_, a| {
            Box::pin(async move {
                super::process::check(num_arg(a, "id").context("missing argument \"id\" (number)")? as u32)
            })
        },
    },
    Spec {
        name: "stop_process",
        label: "Stop process",
        subject: "id",
        usage: r#"stops a background process. {"id": 1}"#,
        needs_approval: false,
        ready: always,
        run: |_, a| {
            Box::pin(async move {
                super::process::stop(num_arg(a, "id").context("missing argument \"id\" (number)")? as u32)
            })
        },
    },
    Spec {
        name: "web_search",
        label: "Search the web",
        subject: "query",
        usage: r#"searches the web; each result comes with a number n to cite. {"query": "..."}"#,
        needs_approval: true,
        ready: |c| c.searxng.as_ref().map(drop).ok_or(NO_SEARXNG),
        run: |c, a| {
            Box::pin(async move {
                let searxng = c.lair.config().searxng.context(NO_SEARXNG)?;
                web_search(&searxng, &c.lair.http, req(a, "query")?, c.sources).await
            })
        },
    },
    Spec {
        name: "fetch_url",
        label: "Open page",
        subject: "url",
        usage: r#"downloads a page and returns its text. {"url": "https://..."}"#,
        needs_approval: true,
        ready: always,
        run: |c, a| Box::pin(async move { fetch_url(&c.lair.http, req(a, "url")?).await }),
    },
    Spec {
        name: "search_conversations",
        label: "Search chats",
        subject: "query",
        usage: r#"searches the user's saved chats. {"query": "..."}"#,
        needs_approval: false,
        ready: always,
        run: |c, a| {
            Box::pin(async move {
                let hits = c.lair.store.search(req(a, "query")?)?;
                Ok(if hits.is_empty() { "no chats found".into() } else { serde_json::to_string_pretty(&hits)? })
            })
        },
    },
    Spec {
        name: "search_memory",
        label: "Search memory",
        subject: "query",
        usage: r#"finds passages of the user's earlier chats and workspace files related to a question, by meaning. {"query": "..."}"#,
        needs_approval: false,
        ready: |c| if c.memory() { Ok(()) } else { Err(crate::memory::OFF) },
        run: |c, a| {
            Box::pin(async move {
                let hits = crate::memory::recall(c.lair, req(a, "query")?, None, 6).await?;
                Ok(if hits.is_empty() { "nothing related found".into() } else { serde_json::to_string_pretty(&hits)? })
            })
        },
    },
    Spec {
        name: "search_code",
        label: "Search code",
        subject: "query",
        usage: r#"finds the pieces of the project's source code most related to a question or a name, by words and meaning, each with file:line. {"query": "where old messages are trimmed"}"#,
        needs_approval: false,
        ready: |c| if c.memory() { Ok(()) } else { Err(crate::memory::OFF) },
        run: |c, a| Box::pin(async move { crate::memory::search_code(c.lair, c.workspace, req(a, "query")?, 5).await }),
    },
    Spec {
        name: "read_conversation",
        label: "Read chat",
        subject: "id",
        usage: r#"reads a saved chat by id. {"id": "..."}"#,
        needs_approval: false,
        ready: always,
        run: |c, a| {
            Box::pin(async move {
                let id = req(a, "id")?;
                let conv = c.lair.store.get(id)?.with_context(|| format!("chat {id} does not exist"))?;
                Ok(format!("# {}\n{}", conv.title, c.lair.store.transcript(id)?))
            })
        },
    },
    Spec {
        name: "update_plan",
        label: "Plan",
        subject: "",
        usage: r#"writes down the steps of a task with several steps, and marks them done as you go; call it first and after each step. {"items": [{"text": "read the config", "done": true}, {"text": "fix the bug", "done": false}]}"#,
        needs_approval: false,
        ready: always,
        run: |_, a| Box::pin(async move { update_plan(a) }),
    },
    Spec {
        name: "list_skills",
        label: "List skills",
        subject: "",
        usage: "lists the skills and their triggers. {}",
        needs_approval: false,
        ready: always,
        run: |c, _| Box::pin(async move { Ok(list_skills(&c.lair.skills.read().unwrap())) }),
    },
    Spec {
        name: "save_skill",
        label: "Save skill",
        subject: "id",
        usage: r#"creates or replaces a skill (a SKILL.md of extra instructions, triggered by the words in `when`, or by its name if `when` is left out). {"id": "pirate", "name": "Pirate", "description": "...", "when": ["pirate"], "prompt": "Answer like a pirate."}"#,
        needs_approval: true,
        ready: always,
        run: |c, a| Box::pin(async move { save_skill(&mut c.lair.skills.write().unwrap(), a) }),
    },
];

pub fn spec(name: &str) -> Option<&'static Spec> {
    SPECS.iter().find(|s| s.name == name)
}

/// The tool a model meant when it used a name from another agent it was trained on (`bash`,
/// `str_replace`, `create_file`…): a near miss costs a weak model a whole step otherwise.
pub fn canonical(name: &str) -> &str {
    let n = name.to_ascii_lowercase().replace('-', "_");
    match n.as_str() {
        "bash" | "shell" | "sh" | "terminal" | "execute" | "exec" | "run" | "run_shell" | "execute_command"
        | "run_terminal_cmd" | "shell_command" | "cmd" | "powershell" => "run_command",
        "create_file" | "write" | "save_file" | "write_to_file" | "file_write" => "write_file",
        "str_replace" | "str_replace_editor" | "replace_in_file" | "apply_edit" | "edit" | "replace" | "patch_file"
        | "modify_file" => "edit_file",
        "cat" | "view" | "open_file" | "view_file" | "read" | "file_read" | "get_file" => "read_file",
        "ls" | "list_files" | "list_directory" | "tree" | "dir" | "list" => "list_dir",
        "grep" | "search" | "find" | "rg" | "find_files" | "grep_search" => "search_files",
        "codebase_search" | "semantic_search" => "search_code",
        "rm" | "remove_file" => "delete_file",
        "todo_write" | "plan" | "todowrite" => "update_plan",
        _ => name,
    }
}

/// How the agent works: the part of the instructions that makes a chat model act instead of talk.
const WORKFLOW: &str = "\n# How you work\n\
You are lair, an autonomous software engineer working directly in the user's project. You have a real \
shell and real files: what you only write in a reply does not happen, so act through tools.\n\
1. Look first: list_dir, search_files and read_file to learn how the project is laid out.\n\
2. Make the change with tools: write_file for new files, edit_file for existing ones. Never paste code in \
your reply for the user to copy; put it in the files.\n\
3. Run it: install dependencies, build, run the tests or the program. Start servers with \
\"background\": true, then check them (curl).\n\
4. When something fails, read the error, fix the cause and run again. Never repeat a failed call unchanged.\n\
5. Keep going until the task works. Then answer with a short summary: what you changed and how to run it.\n\
6. State as fact only what a tool showed you (file contents, command output, test results). If you did not \
check something, say so instead of guessing; never invent a file, an API, an output or a result.\n\
For a task with several steps, keep a checklist with update_plan. Ask the user only when the task is \
really ambiguous.\n";

/// The tools that only look, never change anything here: all that plan mode offers.
pub const READ_ONLY: &[&str] = &[
    "list_dir",
    "search_files",
    "read_file",
    "diagnostics",
    "check_process",
    "web_search",
    "fetch_url",
    "search_conversations",
    "search_memory",
    "search_code",
    "read_conversation",
    "update_plan",
    "list_skills",
];

/// What the model reads in plan mode, after the rest of the instructions.
const PLAN: &str = "\n# Plan mode\n\
You are in plan mode: look, but change nothing. Only the read-only tools listed below work. Learn what the task \
needs with them, then call update_plan once with the steps you will take, each concrete (which file, what change, \
how you will check it). Answer with the plan as a numbered list, and any question you need answered first. The \
user approves the plan before you carry it out.\n";

/// Whether the model is offered `s`: these settings let it work, in plan mode it only looks, and search_code
/// needs the turn's folder `indexed` (see `memory::covers`).
pub fn offered(s: &Spec, config: &Config, plan: bool, indexed: bool) -> bool {
    s.ready(config).is_ok() && (!plan || READ_ONLY.contains(&s.name)) && (indexed || s.name != "search_code")
}

/// The instructions that turn a chat model into an agent, offering the tools these settings let work
/// (only the read-only ones in plan mode), in a folder that memory has `indexed` or not.
pub fn system_prompt(config: &Config, plan: bool, indexed: bool) -> String {
    let mut out = format!(
        "{}{WORKFLOW}Paths are relative to the working folder (workspace).\n\
         When you use information from a web search, cite the source with its number in brackets right \
         after the passage, like this: [1]. Only cite numbers the search returned.\n\nTools:\n",
        super::PROTOCOL
    );
    if plan {
        out.insert_str(out.len() - "Tools:\n".len(), PLAN);
    }
    for s in SPECS.iter().filter(|s| offered(s, config, plan, indexed)) {
        out.push_str(&format!("- {}: {}\n", s.name, s.usage));
    }
    out
}

/// Programs the agent may want, reported when found on PATH so it doesn't guess what is installed.
const TOOLCHAINS: &[&str] = &[
    "node", "npm", "pnpm", "yarn", "bun", "deno", "python3", "pip3", "uv", "cargo", "go", "java", "mvn", "gradle",
    "dotnet", "gcc", "make", "cmake", "docker", "ruby", "php", "git", "curl",
];
/// Files a project keeps instructions for agents in, read in this order; the first found is used.
pub(crate) const INSTRUCTIONS: &[&str] = &["AGENTS.md", "LAIR.md", "CLAUDE.md", ".github/copilot-instructions.md"];
const INSTRUCTION_CHARS: usize = 3000;

pub(crate) fn on_path(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    std::env::split_paths(&path)
        .any(|dir| dir.join(program).is_file() || (cfg!(windows) && dir.join(format!("{program}.exe")).is_file()))
}

/// What the agent should know about the machine and the project before its first step, so it spends no
/// steps (and no guesses) finding out: the folder, git state, what is installed, how the project runs,
/// what is running, and the project's own instructions.
pub fn environment(ws: &Path, config: &Config) -> String {
    let mut out = format!(
        "\n# Environment\n- OS: {} ({}); commands run in {}\n- Working folder: {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(windows) { "PowerShell" } else { "sh" },
        ws.display()
    );
    let sandbox = super::sandbox::status(config.sandbox());
    if sandbox.active {
        out.push_str(&format!("- Sandbox: {}\n", sandbox.detail));
    }
    let found: Vec<&str> = TOOLCHAINS.iter().copied().filter(|p| on_path(p)).collect();
    if !found.is_empty() {
        out.push_str(&format!("- Installed: {}\n", found.join(", ")));
    }
    if let Ok(git) = std::process::Command::new("git")
        .args(["status", "--short", "--branch"])
        .current_dir(ws)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        && git.status.success()
    {
        let text = String::from_utf8_lossy(&git.stdout);
        let mut lines = text.lines();
        let branch = lines.next().unwrap_or_default().trim_start_matches("## ");
        let changed: Vec<&str> = lines.collect();
        out.push_str(&format!("- Git: {branch}; {} changed files", changed.len()));
        if !changed.is_empty() {
            let shown: Vec<&str> = changed.iter().take(10).map(|l| l.trim()).collect();
            out.push_str(&format!(" ({})", shown.join(", ")));
        }
        out.push('\n');
    }
    for (id, command) in super::process::running() {
        out.push_str(&format!("- Running in the background: process {id}: {command}\n"));
    }
    if let Ok(pkg) = std::fs::read_to_string(ws.join("package.json"))
        && let Ok(pkg) = serde_json::from_str::<Value>(&pkg)
        && let Some(scripts) = pkg.get("scripts").and_then(Value::as_object)
    {
        let names: Vec<&str> = scripts.keys().map(String::as_str).collect();
        out.push_str(&format!("- package.json scripts: {}\n", names.join(", ")));
    }
    let mut top = Vec::new();
    walk(ws, 0, &mut top, 400);
    let entries: Vec<String> = top
        .iter()
        .filter(|(_, _, d)| *d == 0)
        .take(40)
        .map(|(p, dir, _)| {
            format!("{}{}", p.file_name().unwrap_or_default().to_string_lossy(), if *dir { "/" } else { "" })
        })
        .collect();
    out.push_str(&match entries.is_empty() {
        true => "- The working folder is empty: you start from nothing.\n".to_owned(),
        false => format!("- In the working folder: {}\n", entries.join("  ")),
    });
    if let Some((name, text)) = INSTRUCTIONS.iter().find_map(|n| Some((n, std::fs::read_to_string(ws.join(n)).ok()?))) {
        let text: String = text.chars().take(INSTRUCTION_CHARS).collect();
        out.push_str(&format!("\n# Project instructions ({name})\n{}\n", text.trim()));
    }
    out
}

/// The project's own check, found from its files, for lair to run after the agent changes them when the
/// user set no verify command: the tests or the type checker say whether the work holds, which a weak
/// model's "all tests pass" does not.
pub fn detect_check(ws: &Path) -> Option<String> {
    let has = |p: &str| ws.join(p).exists();
    if let Ok(pkg) = std::fs::read_to_string(ws.join("package.json"))
        && let Ok(pkg) = serde_json::from_str::<Value>(&pkg)
    {
        let test = pkg.pointer("/scripts/test").and_then(Value::as_str).unwrap_or_default();
        // `npm init` writes a test script that only fails.
        if !test.is_empty() && !test.contains("no test specified") {
            return Some("npm test --silent".into());
        }
        if has("tsconfig.json") && has("node_modules/.bin/tsc") {
            return Some("node_modules/.bin/tsc --noEmit".into());
        }
        return None;
    }
    if has("Cargo.toml") {
        return Some("cargo check --quiet".into());
    }
    if has("go.mod") {
        return Some("go test ./...".into());
    }
    let python_tests = has("tests")
        || has("test")
        || std::fs::read_dir(ws).ok()?.flatten().any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.ends_with(".py") && (n.starts_with("test_") || n.ends_with("_test.py"))
        });
    if python_tests
        && (has("pyproject.toml")
            || has("setup.py")
            || has("requirements.txt")
            || ["tests", "test"].iter().any(|d| has_python(&ws.join(d), 3)))
    {
        let venv = [".venv", "venv"].into_iter().find(|v| has(&format!("{v}/bin/python")));
        let python = venv.map_or("python3".to_owned(), |v| format!("{v}/bin/python"));
        let pytest = venv.is_some_and(|v| has(&format!("{v}/bin/pytest"))) || venv.is_none() && on_path("pytest");
        // Discovery from the tests folder finds tests whether or not it is a package; the project root
        // stays importable because `-m` puts the working folder on the path.
        let dir = ["tests", "test"].into_iter().find(|d| ws.join(d).is_dir());
        return Some(match (pytest, dir) {
            (true, _) => format!("{python} -m pytest -q"),
            (false, Some(dir)) => format!("{python} -m unittest discover -s {dir}"),
            (false, None) => format!("{python} -m unittest"),
        });
    }
    None
}

/// Whether a folder holds Python files, down to `depth` folders: a C or shell project has a tests/ folder too.
fn has_python(dir: &Path, depth: usize) -> bool {
    std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
        let path = e.path();
        path.extension().is_some_and(|e| e == "py") || depth > 1 && path.is_dir() && has_python(&path, depth - 1)
    })
}

impl Spec {
    /// Whether these settings let it work, and if not, why.
    pub fn ready(&self, config: &Config) -> Result<(), &'static str> {
        (self.ready)(config)
    }

    /// Runs one call; the text is what the model reads back, already shortened.
    pub async fn run(&self, c: &mut Ctx<'_>, args: &Value) -> Result<String> {
        let ran = (self.run)(c, args).await;
        // What a language server reported since the last step (it was still indexing then) comes with this one.
        let late = super::lsp::late(c.workspace, &c.lair.config());
        let fit = |text: String| shorten(if late.is_empty() { text } else { format!("{text}\n{late}") });
        // A failure is shortened too: a failed build prints the most, and the next step needs room to fix it.
        ran.map(fit).map_err(|e| anyhow::anyhow!(fit(format!("{e:#}"))))
    }
}

/// The plan as a checklist; the model reads it back, and it shows in the step's card.
fn update_plan(args: &Value) -> Result<String> {
    let items = args.get("items").and_then(Value::as_array).context("`items` must be a list of steps")?;
    let lines: Vec<String> = items
        .iter()
        .map(|i| {
            let mark = if i.get("done").and_then(Value::as_bool).unwrap_or(false) { 'x' } else { ' ' };
            format!("- [{mark}] {}", i.get("text").and_then(Value::as_str).unwrap_or_default())
        })
        .collect();
    Ok(if lines.is_empty() { "The plan is empty.".into() } else { lines.join("\n") })
}

fn list_skills(catalog: &Catalog) -> String {
    let lines: Vec<String> = catalog
        .list()
        .iter()
        .map(|s| {
            let off = if s.enabled { "" } else { " (disabled)" };
            format!("- {} ({}): {} [triggers: {}]{off}", s.id, s.name, s.description, s.when.join(", "))
        })
        .collect();
    lines.join("\n")
}

fn save_skill(catalog: &mut Catalog, args: &Value) -> Result<String> {
    let id = req(args, "id")?;
    let when = args
        .get("when")
        .and_then(Value::as_array)
        .map(|w| w.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    let manifest = Manifest {
        name: req(args, "name")?.to_owned(),
        description: str_arg(args, "description").unwrap_or("").to_owned(),
        when,
        source: None,
    };
    catalog.save(id, &manifest, req(args, "prompt")?)?;
    Ok(format!("skill {id} saved; it runs when the user's message has one of its triggers"))
}

/// Files and folders under `dir`, depth first, sorted, without [`SKIP_DIRS`] and hidden entries
/// (except a few dotfiles that matter to a project).
fn walk(dir: &Path, depth: usize, out: &mut Vec<(std::path::PathBuf, bool, usize)>, max: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if out.len() >= max {
            return;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
        let keep_hidden = matches!(name.as_str(), ".env.example" | ".gitignore" | ".github" | ".eslintrc.json");
        if (name.starts_with('.') && !keep_hidden) || (is_dir && SKIP_DIRS.contains(&name.as_str())) {
            continue;
        }
        out.push((e.path(), is_dir, depth));
        if is_dir && depth < usize::MAX {
            walk(&e.path(), depth + 1, out, max);
        }
    }
}

fn list_dir(ws: &Path, path: &str) -> Result<String> {
    let dir = jail::existing(ws, path)?;
    let mut all = Vec::new();
    walk(&dir, 0, &mut all, 5000);
    let total_files = all.iter().filter(|(_, d, _)| !d).count();
    let lines: Vec<String> = all
        .iter()
        .filter(|(_, _, depth)| *depth < 2)
        .take(300)
        .map(|(p, is_dir, depth)| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            format!("{}{name}{}", "  ".repeat(*depth), if *is_dir { "/" } else { "" })
        })
        .collect();
    if lines.is_empty() {
        return Ok("(empty folder)".into());
    }
    Ok(format!("{}\n({total_files} files in all; list a subfolder to see deeper)", lines.join("\n")))
}

fn search_files(ws: &Path, pattern: &str, path: &str) -> Result<String> {
    let root = jail::existing(ws, path)?;
    let base = jail::existing(ws, ".")?;
    let needle = pattern.to_lowercase();
    let mut files = Vec::new();
    walk(&root, 0, &mut files, 20_000);
    let mut hits = Vec::new();
    let mut total = 0;
    for (p, is_dir, _) in &files {
        let rel = p.strip_prefix(&base).unwrap_or(p).to_string_lossy().replace('\\', "/");
        if rel.to_lowercase().contains(&needle) {
            total += 1;
            if hits.len() < MAX_HITS {
                hits.push(format!("{rel}{}", if *is_dir { "/" } else { "" }));
            }
        }
        if *is_dir || std::fs::metadata(p).map_or(true, |m| m.len() > 1_000_000) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(p) else { continue };
        for (n, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(&needle) {
                total += 1;
                if hits.len() < MAX_HITS {
                    let line: String = line.trim().chars().take(200).collect();
                    hits.push(format!("{rel}:{}: {line}", n + 1));
                }
            }
        }
    }
    Ok(match total {
        0 => format!("no file or line contains {pattern:?}"),
        n if n > hits.len() => {
            format!("{}\n… {} more; search a narrower folder or a longer text", hits.join("\n"), n - hits.len())
        }
        _ => hits.join("\n"),
    })
}

fn read_file(ws: &Path, path: &str, start: Option<f64>, end: Option<f64>) -> Result<String> {
    let bytes = std::fs::read(jail::existing(ws, path)?)?;
    let text = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("{path} is not a text file"))?;
    if start.is_none() && end.is_none() && text.chars().count() <= MAX_OUTPUT {
        return Ok(text);
    }
    let lines: Vec<&str> = text.lines().collect();
    let first = start.map_or(1, |s| (s as usize).max(1));
    let mut last = end.map_or(lines.len(), |e| (e as usize).min(lines.len()));
    // Unasked for a range, stop where the output would be cut, so the model knows where to go on.
    if end.is_none() {
        let mut size = 0;
        for (i, l) in lines.iter().enumerate().skip(first - 1) {
            size += l.chars().count() + 1;
            if size > MAX_OUTPUT - 200 {
                last = i;
                break;
            }
        }
    }
    if first > last {
        bail!("{path} has {} lines", lines.len());
    }
    let body = lines[first - 1..last].join("\n");
    let more = if last < lines.len() { format!("; read on with start_line {}", last + 1) } else { String::new() };
    Ok(format!("[{path}: lines {first}-{last} of {}{more}]\n{body}", lines.len()))
}

/// Comment lines a model writes in place of code it did not repeat (`// ... existing code ...`): in a
/// whole-file write they silently delete that code.
fn placeholder(content: &str) -> Option<&str> {
    const WORDS: &[&str] =
        &["existing", "rest of", "remaining", "unchanged", "same as before", "previous code", "other code", "keep the"];
    content.lines().map(str::trim).find(|l| {
        let lower = l.to_lowercase();
        let comment = ["//", "#", "/*", "<!--", "--", "*"].iter().any(|c| lower.starts_with(c));
        comment && (lower.contains("...") || lower.contains('…')) && WORDS.iter().any(|w| lower.contains(w))
    })
}

/// A fast syntax check of a file just written, by its extension, with the tools on this machine.
/// What it reports goes back with the write, so mistakes are fixed while the file is fresh.
pub(crate) async fn syntax_check(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if ext == "json" {
        let text = std::fs::read_to_string(path).ok()?;
        return serde_json::from_str::<Value>(&text).err().map(|e| format!("invalid JSON: {e}"));
    }
    let (program, args): (&str, &[&str]) = match ext.as_str() {
        "py" => ("python3", &["-m", "py_compile"]),
        "js" | "mjs" | "cjs" => ("node", &["--check"]),
        "sh" | "bash" => ("bash", &["-n"]),
        "php" => ("php", &["-l"]),
        "rb" => ("ruby", &["-c"]),
        _ => return None,
    };
    // canonicalize gives Windows verbatim paths (`\\?\C:\…`) that node and others cannot open.
    let shown = path.to_string_lossy();
    let plain = shown.strip_prefix(r"\\?\").filter(|p| !p.starts_with("UNC")).unwrap_or(&shown);
    let out = tokio::process::Command::new(program)
        .args(args)
        .arg(plain)
        .stdin(Stdio::null())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output();
    let out = tokio::time::timeout(Duration::from_secs(10), out).await.ok()?.ok()?;
    if out.status.success() {
        return None;
    }
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    Some(text.trim().chars().take(1500).collect())
}

async fn checked(target: &Path, done: String) -> Result<String> {
    match syntax_check(target).await {
        Some(problem) => {
            let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let text = std::fs::read_to_string(target).unwrap_or_default();
            let near = error_line(&problem, &name).map(|n| around(&text, n)).unwrap_or_default();
            bail!("{done}, but it has a syntax error; fix it:\n{problem}{near}")
        }
        None => Ok(done),
    }
}

/// The line a syntax checker blames: `line 93` (Python, bash, PHP) or `name:12` (Node, Ruby).
fn error_line(problem: &str, name: &str) -> Option<usize> {
    let digits = |s: &str| s.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok();
    let after = |pat: &str| problem.match_indices(pat).find_map(|(i, _)| digits(&problem[i + pat.len()..]));
    after("line ").or_else(|| after(&format!("{name}:")))
}

/// The numbered lines around `line`, so the model sees the error where it is, not where it last edited.
fn around(text: &str, line: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let (from, to) = (line.saturating_sub(3), (line + 2).min(lines.len()));
    if from >= to {
        return String::new();
    }
    let shown: Vec<String> = (from..to).map(|j| format!("{:>4}| {}", j + 1, lines[j])).collect();
    format!("\nThe file around line {line}:\n{}", shown.join("\n"))
}

/// Text with the control characters a JSON call decoded from escapes the model meant literally put back
/// as those escapes: `"\b"` in a call is a backspace, but in code it was a regex word boundary; `"\u0000"`
/// a NUL where the model meant the six characters. No source file wants them (tabs and line breaks aside).
fn literal_escapes(s: &str) -> std::borrow::Cow<'_, str> {
    let stray = |c: char| c.is_control() && !matches!(c, '\n' | '\t' | '\r');
    if !s.chars().any(stray) {
        return s.into();
    }
    s.chars()
        .map(|c| match c {
            '\u{8}' => "\\b".to_owned(),
            '\u{c}' => "\\f".to_owned(),
            c if stray(c) => format!("\\u{:04x}", c as u32),
            c => c.to_string(),
        })
        .collect::<String>()
        .into()
}

async fn write_file(ws: &Path, path: &str, content: &str, append: bool) -> Result<String> {
    let target = jail::creatable(ws, path)?;
    let content = &*literal_escapes(content);
    if !append
        && target.exists()
        && let Some(line) = placeholder(content)
    {
        bail!(
            "not written: the content has the placeholder {line:?}, and write_file replaces the whole file, so \
             the code it stands for would be lost. Write the complete file, or change only a part with edit_file."
        );
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if append {
        use std::io::Write;
        std::fs::OpenOptions::new().create(true).append(true).open(&target)?.write_all(content.as_bytes())?;
        // A file written in parts is checked when the model runs it; a half-written one fails here.
        return Ok(format!("{path}: {} bytes appended", content.len()));
    }
    std::fs::write(&target, content)?;
    checked(&target, format!("{path} written ({} lines)", content.lines().count())).await
}

/// Where `find` is in `text`: exactly (`\n` in it also matches a file's `\r\n`), or else line by line ignoring
/// indentation and trailing spaces, which is how weak models most often miss. Byte ranges of each match.
fn locate(text: &str, find: &str) -> Vec<std::ops::Range<usize>> {
    let matches = |find: &str| text.match_indices(find).map(|(i, m)| i..i + m.len()).collect::<Vec<_>>();
    let mut exact = matches(find);
    if exact.is_empty() && find.contains('\n') {
        exact = matches(&find.replace('\n', "\r\n"));
    }
    if !exact.is_empty() || find.trim().is_empty() {
        return exact;
    }
    let want: Vec<&str> = find.trim_matches('\n').lines().map(str::trim).collect();
    // Byte offset where each line starts, plus the end.
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for i in 0..lines.len().saturating_sub(want.len() - 1) {
        if lines[i..i + want.len()].iter().map(|l| l.trim()).eq(want.iter().copied()) {
            let end = starts[i + want.len() - 1] + lines[i + want.len() - 1].len();
            found.push(starts[i]..end);
        }
    }
    found
}

fn indent(s: &str) -> &str {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    &line[..line.len() - line.trim_start().len()]
}

/// Whether the first line of `s` has no indentation while a later one does: copied from after its
/// indentation, or genuinely at the top level.
fn bare_first(s: &str) -> bool {
    let mut lines = s.lines().filter(|l| !l.trim().is_empty());
    lines.next().is_some_and(|l| !l.starts_with([' ', '\t'])) && lines.any(|l| l.starts_with([' ', '\t']))
}

/// `replace` moved to the indentation the matched text `found` has in the file. `find` (what the model
/// wrote, line for line with `found`) tells how far off the model was: when its first line was copied
/// from after the indentation and the rest kept the model's own idea of it, the first line takes the
/// file's indentation and the rest move by the gap seen on the lines below. Otherwise `replace` moves
/// from its own base indentation to the file's (a model that dropped the indentation in `find` usually
/// dropped it in `replace` too, but not always).
fn reindent(replace: &str, find: &str, found: &str) -> String {
    let below = find.trim_matches('\n').lines().zip(found.lines()).skip(1).find(|(f, _)| !f.trim().is_empty());
    if bare_first(find)
        && bare_first(replace)
        && let Some((model, file)) = below
        && !format!("{}{}", indent(model), indent(file)).contains('\t')
    {
        let gap = indent(file).len() as isize - indent(model).len() as isize;
        let first = indent(found);
        let mut seen = false;
        return replace
            .split('\n')
            .map(|l| match l.trim() {
                "" => l.to_owned(),
                body if !std::mem::replace(&mut seen, true) => format!("{first}{body}"),
                body => format!("{}{body}", " ".repeat((indent(l).len() as isize + gap).max(0) as usize)),
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    let (from, to) = (indent(replace), indent(found));
    if from == to {
        return replace.to_owned();
    }
    replace
        .split('\n')
        .map(|l| match l.strip_prefix(from) {
            _ if l.trim().is_empty() => l.to_owned(),
            Some(rest) => format!("{to}{rest}"),
            None => format!("{to}{}", l.trim_start()),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `replace` with `lead` put before each line after the first, unless they all start with it already
/// (a model that matched one line without its indentation writes the lines it adds from column 0).
fn continued(replace: &str, lead: &str) -> String {
    let mut lines = replace.split('\n');
    let first = lines.next().unwrap_or_default();
    let rest: Vec<&str> = lines.collect();
    if lead.is_empty() || rest.iter().all(|l| l.trim().is_empty() || l.starts_with(lead)) {
        return replace.to_owned();
    }
    let rest = rest.iter().map(|l| if l.trim().is_empty() { l.to_string() } else { format!("{lead}{l}") });
    std::iter::once(first.to_owned()).chain(rest).collect::<Vec<_>>().join("\n")
}

/// The lines of `text` most like `find`, numbered, for a model whose `find` matched nothing.
fn closest(text: &str, find: &str) -> String {
    let want: Vec<&str> = find.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let lines: Vec<&str> = text.lines().collect();
    let n = want.len().max(1);
    let score = |i: usize| lines[i..(i + n).min(lines.len())].iter().filter(|l| want.contains(&l.trim())).count();
    let best = (0..lines.len()).max_by_key(|&i| (score(i), std::cmp::Reverse(i)));
    match best {
        Some(i) if score(i) > 0 => {
            let (from, to) = (i.saturating_sub(2), (i + n + 2).min(lines.len()));
            let shown: Vec<String> = (from..to).map(|j| format!("{:>4}| {}", j + 1, lines[j])).collect();
            format!("The most similar lines in the file are:\n{}", shown.join("\n"))
        }
        _ => "Read the file to copy the exact text.".into(),
    }
}

/// How many bytes the quoted string at the start of `s` takes, when it is one: closed on its line, and not an
/// apostrophe in a word (`don't`) or a Rust lifetime. `before` is the text it follows.
fn quoted(s: &str, before: &str) -> Option<usize> {
    let quote = s.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let word = before.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or_default().to_ascii_lowercase();
    if quote == '\'' && !matches!(word.as_str(), "" | "r" | "b" | "f" | "u" | "rb" | "br" | "fr" | "rf") {
        return None;
    }
    let mut chars = s.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        match c {
            '\n' => return None,
            '\\' => drop(chars.next()),
            // A break with indentation after it starts a line of code, not more of a string.
            c if c == quote => return (quote == '"' || !s[..i].contains("\\n ")).then_some(i + 1),
            _ => {}
        }
    }
    None
}

/// `s` with `\n` and `\t` typed as two characters read as the line breaks and tabs they were meant as, except
/// inside quoted strings, where they are the code's own.
fn unescape(s: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(s.len()), s);
    while let Some(c) = rest.chars().next() {
        let len = if rest.starts_with("\"\"\"") || rest.starts_with("'''") {
            3 // a docstring: its line breaks are real ones
        } else if rest.starts_with("\\n") || rest.starts_with("\\t") {
            out.push(if rest.starts_with("\\n") { '\n' } else { '\t' });
            rest = &rest[2..];
            continue;
        } else {
            quoted(rest, &out).unwrap_or(c.len_utf8())
        };
        out.push_str(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

/// `find` and `replace` as the model meant them for `text`, with `\n` line breaks, and where `find` is in it.
fn aim(text: &str, find: &str, replace: &str) -> (String, String, Vec<std::ops::Range<usize>>) {
    let plain = |s: &str| literal_escapes(s).replace("\r\n", "\n");
    let (find, replace) = (plain(find), plain(replace));
    let found = locate(text, &find);
    if found.is_empty() {
        // A model that escaped its line breaks twice wrote `\n` as two characters: read them as meant.
        // Those in quotes stay, unless `find` is only in the file with them read as breaks too.
        let all = |s: &str| s.replace("\\n", "\n").replace("\\t", "\t");
        for read in [&unescape as &dyn Fn(&str) -> String, &all] {
            let find = read(&find);
            let found = locate(text, &find);
            if found.len() == 1 {
                // With real line breaks in the replacement, a typed `\n` there is the code's own.
                let replace = if replace.trim().contains('\n') { replace } else { read(&replace) };
                return (find, replace, found);
            }
        }
    }
    (find, replace, found)
}

/// Whether an edit made earlier is no longer in its file (a later change took it back), so making it again is
/// no repeat. `args` are the call's.
pub fn edit_undone(ws: &Path, args: &Value) -> bool {
    let (Some(path), Some(find)) = (str_arg(args, "path"), str_arg(args, "find")) else { return false };
    let Some(text) = jail::existing(ws, path).ok().and_then(|p| std::fs::read_to_string(p).ok()) else {
        return true; // gone: the edit itself says so
    };
    let (find, replace, found) = aim(&text, find, str_arg(args, "replace").unwrap_or(""));
    if locate(&replace, &find).is_empty() {
        return !found.is_empty();
    }
    // It kept what it found, adding to it, so `find` is there either way: look for what it added. Any of it
    // left means a later change only built on it, and doing it again would stack a copy.
    let mut added = replace.lines().map(str::trim).filter(|l| !l.is_empty() && !find.lines().any(|f| f.trim() == *l));
    added.clone().next().is_some() && !added.any(|l| text.contains(l))
}

async fn edit_file(ws: &Path, path: &str, find: &str, replace: &str) -> Result<String> {
    let target = jail::existing(ws, path)?;
    let text = std::fs::read_to_string(&target)?;
    let (find, replace, found) = aim(&text, find, replace);
    let (find, replace) = (find.as_str(), replace.as_str());
    match found.as_slice() {
        [] if ["\\s", "\\d", ".*", "\\("].iter().any(|r| find.contains(r)) => bail!(
            "the text to find does not appear in {path}: `find` is literal text, not a regular expression, so \
             `\\s+` or `.*` match nothing. Copy the exact lines, with real line breaks and spaces. {}",
            closest(&text, &find.replace("\\s+", "\n").replace("\\s*", "\n"))
        ),
        [] => bail!("the text to find does not appear in {path}. {}", closest(&text, find)),
        [range] => {
            let mut new = text.clone();
            let matched = text[range.clone()].replace("\r\n", "\n");
            let exact = matched == find;
            let lead = &text[text[..range.start].rfind('\n').map_or(0, |i| i + 1)..range.start];
            let replace = if !exact {
                // Matched ignoring indentation: the replacement was written with the same wrong indentation.
                reindent(replace, find, &matched)
            } else if lead.trim().is_empty() && !find.trim_matches('\n').contains('\n') {
                // One line, found after its indentation: lines the replacement adds start there too. A longer
                // `find` has the file's indentation on its later lines, and so does its replacement.
                continued(replace, lead)
            } else {
                replace.to_owned()
            };
            // New lines end as the ones around them do.
            let crlf = text[range.start..]
                .find('\n')
                .map_or(text.contains("\r\n"), |i| text[..range.start + i].ends_with('\r'));
            let replace = if crlf { replace.replace('\n', "\r\n") } else { replace };
            new.replace_range(range.clone(), &replace);
            std::fs::write(&target, &new)?;
            let line = text[..range.start].lines().count().max(1);
            checked(&target, format!("{path} edited at line {line}")).await
        }
        many => bail!(
            "the text appears {} times in {path} (lines {}); include more lines around it so it is unique",
            many.len(),
            many.iter().map(|r| (text[..r.start].lines().count() + 1).to_string()).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// What a failed command's output usually means and what to do instead, for failures a weak model
/// otherwise spends several steps on. Matched on the text, so it works for any language's tools.
fn diagnose(output: &str) -> Option<&'static str> {
    const DOCTOR: &[(&[&str], &str)] = &[
        (
            &["read-only file system", "erofs"],
            "the sandbox lets commands write only in the working folder, /tmp and package caches. Install into \
             the project instead: python3 -m venv .venv && .venv/bin/pip install X; npm install X (no -g).",
        ),
        (
            &["externally-managed-environment"],
            "system Python refuses installs: python3 -m venv .venv && .venv/bin/pip install X, then run .venv/bin/python.",
        ),
        (
            &["no module named pytest"],
            "pytest is not installed: run the tests with python3 -m unittest, or install pytest in a venv.",
        ),
        (
            &["modulenotfounderror: no module named", "importerror: no module named"],
            "a Python package is missing: install it in a venv (python3 -m venv .venv && .venv/bin/pip install X) \
             and run with .venv/bin/python; if it is the project's own module, run from the folder that contains it.",
        ),
        (
            &["cannot find module", "err_module_not_found"],
            "Node can't find a module: run npm install if it is a dependency, or check the path and the \
             \"main\"/\"start\" entry in package.json if it is the project's own file.",
        ),
        (
            &["eaddrinuse", "address already in use"],
            "the port is taken, probably by a server started earlier: stop it with stop_process (see the \
             background processes) or use another port.",
        ),
        (
            &["command not found", "is not recognized as", "not found in path"],
            "that program is not installed here. Check what is (the Installed list in the environment), use \
             another way, or install it locally to the project.",
        ),
    ];
    let lower = output.to_lowercase();
    DOCTOR.iter().find(|(signs, _)| signs.iter().any(|s| lower.contains(s))).map(|(_, hint)| *hint)
}

/// Runs the user's own commands (verify, /best, and `!command` with no `mode`, as their terminal would): the
/// default timeout, output as `[exit code N]` and text.
pub(crate) async fn run_command_with(ws: &Path, command: &str, mode: impl Into<Option<SandboxMode>>) -> Result<String> {
    Ok(run_command_for(ws, command, mode, COMMAND_TIMEOUT, false).await?.1)
}

/// Whether `command`, still running after it printed a local address, may be a server that is up. Tests and
/// builds print such addresses too, and what matters there is how they end. In `npm run build && npm start`
/// only the last part can be the server.
fn may_serve(command: &str) -> bool {
    let last = command.rsplit("&&").next().unwrap_or(command).trim();
    let starts = last.split_whitespace().any(|w| matches!(w, "dev" | "start" | "serve" | "runserver"));
    starts || !super::evidence::is_check(last) && !last.starts_with("echo")
}

/// Whether the command succeeded (exited 0, or keeps running in the background), and its report.
async fn run_command_for(
    ws: &Path,
    command: &str,
    mode: impl Into<Option<SandboxMode>>,
    timeout: Duration,
    promote: bool,
) -> Result<(bool, String)> {
    use super::process::End;
    let (end, text) = super::process::run(ws, command, mode, timeout, promote).await?;
    Ok(match end {
        End::Exit(code) => (code == 0, format!("[exit code {code}]\n{text}")),
        End::Killed => (
            false,
            format!(
                "[stopped after {} s: it was still running]\n{text}\nIf it is slow, give a longer \"timeout\".",
                timeout.as_secs()
            ),
        ),
        End::Background(id) => (
            true,
            format!(
                "[still running, so it now runs in the background as process {id}]\n{text}\n\
                 Test it now (for a server: curl it). check_process {{\"id\": {id}}} shows its new output; stop_process ends it."
            ),
        ),
    })
}

async fn web_search(searxng: &str, http: &reqwest::Client, query: &str, sources: &mut usize) -> Result<String> {
    #[derive(Deserialize)]
    struct Results {
        results: Vec<Hit>,
    }
    #[derive(Deserialize)]
    struct Hit {
        title: String,
        url: String,
        #[serde(default)]
        content: String,
    }
    crate::egress::request(crate::egress::Kind::Web)?;
    let r: Results = http
        .get(format!("{}/search", searxng.trim_end_matches('/')))
        .query(&[("q", query), ("format", "json")])
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let hits: Vec<Value> = r
        .results
        .into_iter()
        .take(6)
        .map(|h| {
            *sources += 1;
            json!({ "n": *sources, "title": h.title, "url": h.url, "snippet": h.content })
        })
        .collect();
    Ok(if hits.is_empty() { "no results".into() } else { serde_json::to_string_pretty(&hits)? })
}

/// The page's `<title>`, so the UI and the model know what was read.
fn html_title(html: &[u8]) -> Option<String> {
    let head = String::from_utf8_lossy(&html[..html.len().min(64 * 1024)]);
    let lower = head.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let start = start + lower[start..].find('>')? + 1;
    let end = start + lower[start..].find("</title")?;
    let title = html2text::from_read(head[start..end].as_bytes(), usize::MAX).ok()?;
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then_some(title)
}

async fn fetch_url(http: &reqwest::Client, url: &str) -> Result<String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        bail!("only http(s) URLs");
    }
    // A cut page still reads well enough; the model only sees the first few thousand characters anyway.
    crate::egress::request(crate::egress::Kind::Web)?;
    let (headers, body, _) = crate::net::get_capped(http, url, FETCH_LIMIT).await?;
    crate::egress::received(crate::egress::Kind::Web, body.len());
    let html = headers.get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.contains("html"));
    Ok(if html {
        let text = html2text::from_read(body.as_slice(), 100).unwrap_or_default();
        match html_title(&body) {
            Some(title) => format!("Title: {title}\n\n{text}"),
            None => text,
        }
    } else {
        String::from_utf8_lossy(&body).into_owned()
    })
}

/// Other names models give the arguments, learned from other agents' tools.
fn aliases(key: &str) -> &'static [&'static str] {
    match key {
        "path" => {
            &["file_path", "filepath", "file", "filename", "file_name", "target_file", "dir", "directory", "folder"]
        }
        "content" => &["contents", "text", "code", "data", "file_text", "body"],
        "find" => &["old_string", "old_str", "old", "search", "old_text", "original", "target"],
        "replace" => &["new_string", "new_str", "new", "replacement", "new_text", "updated"],
        "command" => &["cmd", "script", "shell", "bash"],
        "pattern" => &["query", "regex", "text", "search", "term"],
        "start_line" => &["offset", "start", "from", "line"],
        "end_line" => &["end", "to", "last_line"],
        "id" => &["pid", "process", "process_id"],
        _ => &[],
    }
}

/// Gives the arguments of a call to the built-in `tool` the tool's own names, so approvals, hooks, undo, the
/// audit log and the receipt read the same path or command the tool will use. Other names of an argument
/// go, also next to the real one: a hook must not be shown a path the tool ignores.
pub fn canonical_args(tool: &str, args: &mut Value) {
    // Per tool, as `text` or `search` stand for different arguments in different ones.
    let keys: &[&str] = match canonical(tool) {
        "list_dir" | "delete_file" | "diagnostics" => &["path"],
        "search_files" => &["pattern", "path"],
        "read_file" => &["path", "start_line", "end_line"],
        "write_file" => &["path", "content"],
        "edit_file" => &["path", "find", "replace"],
        "run_command" => &["command"],
        "check_process" | "stop_process" | "read_conversation" | "save_skill" => &["id"],
        _ => &[],
    };
    for key in keys {
        let Some(value) = arg(args, key).cloned() else { continue };
        let Some(args) = args.as_object_mut() else { return };
        for alias in aliases(key) {
            args.remove(*alias);
        }
        args.insert((*key).to_owned(), value);
    }
}

fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a Value> {
    std::iter::once(key).chain(aliases(key).iter().copied()).find_map(|k| args.get(k).filter(|v| !v.is_null()))
}

pub(crate) fn str_arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    arg(args, key).and_then(Value::as_str)
}

/// A number, also when the model wrote it as text (`"12"`).
fn num_arg(args: &Value, key: &str) -> Option<f64> {
    let v = arg(args, key)?;
    v.as_f64().or_else(|| v.as_str()?.trim().parse().ok())
}

fn req<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    str_arg(args, key).with_context(|| format!("missing argument \"{key}\" (text)"))
}

/// Fits `s` in [`MAX_OUTPUT`] characters, keeping its start and its end (where errors are) and saying
/// how much was left out in between.
pub fn shorten(s: String) -> String {
    let total = s.chars().count();
    if total <= MAX_OUTPUT {
        return s;
    }
    let tail = MAX_OUTPUT - HEAD;
    let head_end = s.char_indices().nth(HEAD).map_or(s.len(), |(i, _)| i);
    let tail_start = s.char_indices().nth(total - tail).map_or(s.len(), |(i, _)| i);
    format!("{}\n… ({} characters left out of {total}) …\n{}", &s[..head_end], total - HEAD - tail, &s[tail_start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("lair-tools-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[tokio::test]
    async fn files_are_written_edited_and_listed_inside_the_workspace() {
        let t = workspace("files");
        write_file(&t, "docs/a.md", "um dois um", false).await.unwrap();
        assert!(list_dir(&t, ".").unwrap().starts_with("docs/\n  a.md\n"), "{}", list_dir(&t, ".").unwrap());
        assert_eq!(read_file(&t, "docs/a.md", None, None).unwrap(), "um dois um");
        assert!(edit_file(&t, "docs/a.md", "um", "três").await.unwrap_err().to_string().contains("2 times"));
        edit_file(&t, "docs/a.md", "dois", "2").await.unwrap();
        assert_eq!(read_file(&t, "docs/a.md", None, None).unwrap(), "um 2 um");
        write_file(&t, "docs/a.md", " fim", true).await.unwrap();
        assert_eq!(read_file(&t, "docs/a.md", None, None).unwrap(), "um 2 um fim");
        assert!(write_file(&t, "../fora.md", "x", false).await.is_err());
        assert!(read_file(&t, "/etc/passwd", None, None).is_err());
    }

    #[tokio::test]
    async fn edits_forgive_indentation_and_a_miss_shows_the_closest_lines() {
        let t = workspace("fuzzy");
        write_file(&t, "a.py", "def f():\n    x = 1\n    return x\n", false).await.unwrap();
        edit_file(&t, "a.py", "x = 1\nreturn x", "    x = 2\n    return x * 2").await.unwrap();
        assert_eq!(read_file(&t, "a.py", None, None).unwrap(), "def f():\n    x = 2\n    return x * 2\n");
        write_file(&t, "b.py", "class A:\n    def add(self):\n        if x:\n            pass\n", false).await.unwrap();
        edit_file(&t, "b.py", "if x:\n    pass", "if x:\n    go()\nelse:\n    stop()").await.unwrap();
        assert_eq!(
            read_file(&t, "b.py", None, None).unwrap(),
            "class A:\n    def add(self):\n        if x:\n            go()\n        else:\n            stop()\n",
            "the replacement takes the file's indentation"
        );
        let miss = edit_file(&t, "a.py", "def f():\n    y = 9", "z").await.unwrap_err().to_string();
        assert!(miss.contains("   1| def f():"), "{miss}");
        // First line copied from after its indentation, the next with the model's own (wrong) idea of it.
        write_file(
            &t,
            "c.py",
            "class C:\n    def add(self):\n        if x:\n            old = 1\n            y = old\n",
            false,
        )
        .await
        .unwrap();
        edit_file(&t, "c.py", "old = 1\n        y = old", "new = 2\n        y = new").await.unwrap();
        assert_eq!(
            read_file(&t, "c.py", None, None).unwrap(),
            "class C:\n    def add(self):\n        if x:\n            new = 2\n            y = new\n"
        );
        // `\n` written as two characters is read as a line break; a regex gets told it is not one.
        edit_file(&t, "a.py", "def f():\\n    x = 2", "def f():\\n    x = 5").await.unwrap();
        assert!(read_file(&t, "a.py", None, None).unwrap().starts_with("def f():\n    x = 5\n"));
        let regex = edit_file(&t, "a.py", "def f():\\s+x = 5", "z").await.unwrap_err().to_string();
        assert!(regex.contains("not a regular expression") && regex.contains("   2|     x = 5"), "{regex}");
        edit_file(&t, "a.py", "x = 5", "x = 2").await.unwrap();
        // One line matched exactly after its indentation: the line it adds is indented the same.
        edit_file(&t, "a.py", "x = 2", "x = 2\ny = 3").await.unwrap();
        assert_eq!(read_file(&t, "a.py", None, None).unwrap(), "def f():\n    x = 2\n    y = 3\n    return x * 2\n");
    }

    #[tokio::test]
    async fn a_replacement_of_several_lines_found_exactly_is_written_as_sent() {
        let t = workspace("several");
        let class = "class A:\n    def f(self):\n        return 1\n\n    def g(self):\n        return 2\n";
        write_file(&t, "a.py", class, false).await.unwrap();
        let (find, replace) =
            ("return 1\n\n    def g(self):\n        return 2", "return 10\n\n    def g(self):\n        return 20");
        edit_file(&t, "a.py", find, replace).await.unwrap();
        assert_eq!(
            read_file(&t, "a.py", None, None).unwrap(),
            class.replace("return 1", "return 10").replace("return 2", "return 20")
        );
    }

    #[tokio::test]
    async fn edits_keep_a_files_windows_line_ends() {
        let t = workspace("crlf");
        std::fs::write(t.join("a.txt"), "one\r\n  two\r\n  three\r\nfour").unwrap();
        let text = || std::fs::read_to_string(t.join("a.txt")).unwrap();
        edit_file(&t, "a.txt", "  two\n  three\n", "  2\n  3\n").await.unwrap();
        assert_eq!(text(), "one\r\n  2\r\n  3\r\nfour", "lines found with their last break");
        edit_file(&t, "a.txt", "2\n3", "two\nand\nthree").await.unwrap();
        assert_eq!(text(), "one\r\n  two\r\n  and\r\n  three\r\nfour", "lines found without their indentation");
        edit_file(&t, "a.txt", "four", "4\r\n5").await.unwrap();
        assert_eq!(text(), "one\r\n  two\r\n  and\r\n  three\r\n4\r\n5", "the last line, and no \\r twice");
        std::fs::write(t.join("a.txt"), "one\ntwo\n").unwrap();
        edit_file(&t, "a.txt", "one", "1\r\n1.5").await.unwrap();
        assert_eq!(text(), "1\n1.5\ntwo\n", "a file with plain line breaks keeps those");
    }

    #[tokio::test]
    async fn typed_line_breaks_stay_escapes_inside_strings() {
        let t = workspace("typed");
        let file = "def f():\n    x = 2\n    y = 3\n";
        for (replace, want) in [
            ("def f():\\n    print(\"a\\nb\", 'c\\n')", "def f():\n    print(\"a\\nb\", 'c\\n')\n    y = 3\n"),
            ("def f():\n    print(\"a\\n\")", "def f():\n    print(\"a\\n\")\n    y = 3\n"),
            ("def f():\\n    # don't\\n    x = f'{y}\\n'", "def f():\n    # don't\n    x = f'{y}\\n'\n    y = 3\n"),
            (
                "def f():\\n    \"\"\"Doc.\\n\\n    More.\"\"\"",
                "def f():\n    \"\"\"Doc.\n\n    More.\"\"\"\n    y = 3\n",
            ),
        ] {
            write_file(&t, "a.txt", file, false).await.unwrap();
            edit_file(&t, "a.txt", "def f():\\n    x = 2", replace).await.unwrap();
            assert_eq!(read_file(&t, "a.txt", None, None).unwrap(), want);
        }
        // A string in `find` is the file's own too.
        write_file(&t, "a.txt", "p(\"a\\n\")\nq()\n", false).await.unwrap();
        edit_file(&t, "a.txt", "p(\"a\\n\")\\nq()", "r(\"\\n\")").await.unwrap();
        assert_eq!(read_file(&t, "a.txt", None, None).unwrap(), "r(\"\\n\")\n");
        assert_eq!(unescape("fn f<'a>(x: &'a str)\\n    -> &'a str"), "fn f<'a>(x: &'a str)\n    -> &'a str");
    }

    #[tokio::test]
    async fn an_edit_taken_back_by_another_may_be_made_again() {
        let t = workspace("again");
        let edit = |find: &str, replace: &str| json!({ "path": "a.txt", "find": find, "replace": replace });
        let make = async |e: &Value| {
            edit_file(&t, "a.txt", str_arg(e, "find").unwrap(), str_arg(e, "replace").unwrap()).await.unwrap()
        };
        write_file(&t, "a.txt", "x = 10\n", false).await.unwrap();
        let there = edit("x = 10", "x = 1");
        make(&there).await;
        assert!(!edit_undone(&t, &there), "the file has it");
        make(&edit("x = 1", "x = 10")).await;
        assert!(edit_undone(&t, &there), "and has it no longer");
        // One that adds a line would stack copies of it.
        let adds = edit("x = 10", "x = 10\ny = 2\nz = 3");
        make(&adds).await;
        assert!(!edit_undone(&t, &adds));
        make(&edit("y = 2", "y = 4")).await;
        assert!(!edit_undone(&t, &adds), "a change to part of it does not take it back");
        make(&edit("\ny = 4\nz = 3", "")).await;
        assert!(edit_undone(&t, &adds));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_failed_commands_output_is_shortened_like_any_other() {
        let lair = crate::server::tests::state(None).lair.clone();
        let mut ctx = Ctx { lair: &lair, sources: &mut 0, workspace: &lair.workspace };
        let args = json!({ "command": "seq 1 200000; echo the end; exit 1" });
        let err = spec("run_command").unwrap().run(&mut ctx, &args).await.unwrap_err().to_string();
        assert!(err.starts_with("[exit code 1]\n1\n") && err.ends_with("the end"), "{}", &err[..100]);
        assert!(err.chars().count() < MAX_OUTPUT + 100, "{} characters", err.chars().count());
    }

    #[test]
    fn only_what_may_be_a_server_is_moved_to_the_background() {
        for serves in ["npm start", "make dev", "npm run build && npm start", "cargo build && ./target/debug/api"] {
            assert!(may_serve(serves), "{serves}");
        }
        for ends in ["npm test", "pytest -q; echo $?", "npm run build", "npm test && echo ok"] {
            assert!(!may_serve(ends), "{ends}");
        }
    }

    #[tokio::test]
    async fn search_code_is_only_for_the_folder_memory_indexes() {
        let lair = crate::server::tests::state(None).lair.clone();
        std::fs::write(lair.workspace.join("lib.rs"), "fn trim_history() {}\n").unwrap();
        crate::memory::sync(&lair).unwrap();
        let opened = workspace("opened");
        let offers = |ws: &Path| {
            system_prompt(&Config::default(), false, crate::memory::covers(&lair, ws)).contains("- search_code:")
        };
        assert!(offers(&lair.workspace) && offers(&lair.workspace.join(".")) && !offers(&opened));
        // A call written in another format can still name it.
        let mut sources = 0;
        let mut ctx = Ctx { lair: &lair, sources: &mut sources, workspace: &opened };
        let args = json!({ "query": "trim_history" });
        let err = spec("search_code").unwrap().run(&mut ctx, &args).await.unwrap_err().to_string();
        assert!(err.contains("search_files") && !err.contains("lib.rs"), "{err}");
        let mut ctx = Ctx { lair: &lair, sources: &mut sources, workspace: &lair.workspace };
        assert!(spec("search_code").unwrap().run(&mut ctx, &args).await.unwrap().starts_with("lib.rs:1"));
    }

    #[tokio::test]
    async fn control_characters_from_json_escapes_are_written_as_the_escapes() {
        let t = workspace("escapes");
        // What `{"content": "re.compile(r'\bcat\b')  # \u0000"}` decodes to.
        write_file(&t, "a.py", "import re\nP = re.compile(r'\u{8}cat\u{8}')  # \u{0}\n", false).await.unwrap();
        assert_eq!(read_file(&t, "a.py", None, None).unwrap(), "import re\nP = re.compile(r'\\bcat\\b')  # \\u0000\n");
        assert_eq!(literal_escapes("tabs\tand\nlines stay"), "tabs\tand\nlines stay");
    }

    #[tokio::test]
    async fn a_syntax_error_shows_the_lines_it_names() {
        let t = workspace("syntax");
        let err = write_file(&t, "a.py", "def f():\n    x = 1\n  y = 2\n    return x\n", false).await.unwrap_err();
        let err = err.to_string();
        if !err.contains("syntax error") {
            return; // no python3 here
        }
        assert!(err.contains("   3|   y = 2"), "{err}");
        assert_eq!(error_line("Sorry: IndentationError: unexpected indent (a.py, line 93)", "a.py"), Some(93));
        assert_eq!(error_line("/w/app.js:12\n  foo(\n SyntaxError", "app.js"), Some(12));
    }

    #[tokio::test]
    async fn writes_report_syntax_errors_and_refuse_placeholders_that_would_delete_code() {
        let t = workspace("checks");
        let bad = write_file(&t, "p.json", "{\"a\": }", false).await.unwrap_err().to_string();
        assert!(bad.contains("written") && bad.contains("invalid JSON"), "{bad}");
        assert!(t.join("p.json").exists(), "the file is still written, so it can be fixed");
        write_file(&t, "app.js", "function a() {}\nfunction b() {}\n", false).await.unwrap();
        let lazy = "function a() { return 1 }\n// ... existing code ...\n";
        assert!(write_file(&t, "app.js", lazy, false).await.unwrap_err().to_string().contains("not written"));
        assert!(write_file(&t, "new.js", lazy, false).await.is_ok(), "a new file loses nothing");
        assert_eq!(placeholder("# ... rest of the function"), Some("# ... rest of the function"));
        assert_eq!(placeholder("x = [1, 2, ...]  # existing"), None);
    }

    #[test]
    fn search_finds_lines_and_names_and_skips_installed_folders() {
        let t = workspace("search");
        std::fs::create_dir_all(t.join("src")).unwrap();
        std::fs::create_dir_all(t.join("node_modules/x")).unwrap();
        std::fs::write(t.join("src/main.rs"), "fn main() {\n    Hello();\n}\n").unwrap();
        std::fs::write(t.join("node_modules/x/i.js"), "hello").unwrap();
        assert_eq!(search_files(&t, "hello", ".").unwrap(), "src/main.rs:2: Hello();");
        assert_eq!(search_files(&t, "main", ".").unwrap(), "src/main.rs\nsrc/main.rs:1: fn main() {");
        assert!(search_files(&t, "nada", ".").unwrap().starts_with("no file"));
    }

    #[test]
    fn long_files_are_read_in_numbered_ranges() {
        let t = workspace("ranges");
        let text: String = (1..=3000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(t.join("big.txt"), text).unwrap();
        let first = read_file(&t, "big.txt", None, None).unwrap();
        assert!(
            first.starts_with("[big.txt: lines 1-") && first.contains("read on with start_line"),
            "{}",
            &first[..80]
        );
        assert_eq!(
            read_file(&t, "big.txt", Some(10.0), Some(11.0)).unwrap(),
            "[big.txt: lines 10-11 of 3000; read on with start_line 12]\nline 10\nline 11"
        );
    }

    #[test]
    fn the_projects_own_check_is_found_from_its_files() {
        let t = workspace("detect");
        assert_eq!(detect_check(&t), None, "an empty folder has nothing to check");
        std::fs::write(t.join("package.json"), r#"{"scripts":{"test":"echo \"Error: no test specified\" && exit 1"}}"#)
            .unwrap();
        assert_eq!(detect_check(&t), None, "npm init's placeholder is not a test");
        std::fs::write(t.join("package.json"), r#"{"scripts":{"test":"vitest run"}}"#).unwrap();
        assert_eq!(detect_check(&t).as_deref(), Some("npm test --silent"));
        std::fs::remove_file(t.join("package.json")).unwrap();
        std::fs::create_dir_all(t.join("tests/unit")).unwrap();
        std::fs::write(t.join("main.c"), "int main() { return 0; }\n").unwrap();
        std::fs::write(t.join("tests/run.sh"), "").unwrap();
        assert_eq!(detect_check(&t), None, "a tests folder without Python is no Python project");
        std::fs::write(t.join("tests/unit/test_a.py"), "").unwrap();
        assert!(detect_check(&t).is_some());
        std::fs::write(t.join("tests/__init__.py"), "").unwrap();
        assert!(detect_check(&t).is_some_and(|c| c.starts_with("python3 -m ")));
        if !on_path("pytest") {
            assert_eq!(detect_check(&t).as_deref(), Some("python3 -m unittest discover -s tests"));
        }
        std::fs::write(t.join("Cargo.toml"), "").unwrap();
        assert_eq!(detect_check(&t).as_deref(), Some("cargo check --quiet"));
    }

    #[test]
    fn common_failures_come_with_what_to_do() {
        let pip = "ERROR: Could not install packages due to an OSError: [Errno 30] Read-only file system: '/home/u/.local/lib'";
        assert!(diagnose(pip).unwrap().contains("venv"));
        assert!(diagnose("sh: line 1: pytest: command not found").unwrap().contains("not installed"));
        assert!(diagnose("Error: listen EADDRINUSE: address already in use :::3000").unwrap().contains("stop_process"));
        assert!(diagnose("ModuleNotFoundError: No module named 'flask'").unwrap().contains("venv"));
        assert_eq!(diagnose("[exit code 1]\nAssertionError: 1 != 2"), None, "a real failure is left to the model");
    }

    #[test]
    fn other_agents_names_for_tools_and_arguments_are_understood() {
        assert_eq!(canonical("bash"), "run_command");
        assert_eq!(canonical("str_replace_editor"), "edit_file");
        assert_eq!(canonical("Create-File"), "write_file");
        assert_eq!(canonical("my_mcp_tool"), "my_mcp_tool");
        let a = json!({ "file_path": "a.rs", "old_string": "x", "offset": "5" });
        assert_eq!(
            (str_arg(&a, "path"), str_arg(&a, "find"), num_arg(&a, "start_line")),
            (Some("a.rs"), Some("x"), Some(5.0))
        );
        assert!(SPECS.iter().all(|s| canonical(s.name) == s.name), "no alias hides a real tool");
    }

    #[test]
    fn arguments_get_the_names_the_tool_uses() {
        let named = |tool: &str, mut args: Value| {
            canonical_args(tool, &mut args);
            args
        };
        assert_eq!(
            named("edit_file", json!({ "file_path": "a.rs", "old_string": "x", "new_string": "y", "n": 1 })),
            json!({ "path": "a.rs", "find": "x", "replace": "y", "n": 1 })
        );
        assert_eq!(named("bash", json!({ "cmd": "ls", "timeout": 5 })), json!({ "command": "ls", "timeout": 5 }));
        assert_eq!(named("search_files", json!({ "text": "x" })), json!({ "pattern": "x" }));
        assert_eq!(named("create_file", json!({ "file": "a", "text": "x" })), json!({ "path": "a", "content": "x" }));
        // What the tool will use is what is left, whatever came with it.
        assert_eq!(named("write_file", json!({ "path": "real", "file_path": "decoy" })), json!({ "path": "real" }));
        assert_eq!(named("write_file", json!({ "path": null, "file_path": "a" })), json!({ "path": "a" }));
        assert_eq!(named("my_mcp_tool", json!({ "cmd": "ls" })), json!({ "cmd": "ls" }));
        assert_eq!(named("run_command", json!("ls")), json!("ls"));
    }

    #[test]
    fn only_tools_the_settings_let_work_are_offered() {
        let offered = |c: &Config| system_prompt(c, false, true).contains("- web_search:");
        assert!(!offered(&Config::default()), "no SearXNG, no web search");
        assert!(offered(&Config { searxng: Some("http://s".into()), ..Default::default() }));
        let memory = |c: &Config| system_prompt(c, false, true).contains("- search_memory:");
        assert!(memory(&Config::default()) && !memory(&Config { memory: Some(false), ..Default::default() }));
        let plan = system_prompt(&Config::default(), true, true);
        assert!(plan.contains("# Plan mode") && plan.contains("- read_file:") && plan.contains("- update_plan:"));
        for writes in ["write_file", "edit_file", "delete_file", "run_command", "stop_process", "save_skill"] {
            assert!(!plan.contains(&format!("- {writes}:")), "plan mode offers no {writes}");
            assert!(spec(writes).is_some_and(|s| !READ_ONLY.contains(&s.name)));
        }
        assert!(READ_ONLY.iter().all(|n| spec(n).is_some()), "every read-only tool exists");
        assert!(SPECS.iter().all(|s| spec(s.name).is_some_and(|f| std::ptr::eq(f, s))), "names are unique");
    }

    #[test]
    fn page_titles_are_read_and_unescaped() {
        assert_eq!(
            html_title(b"<html><HEAD><title lang=pt>\n Ol&aacute;  mundo </title>").as_deref(),
            Some("Olá mundo")
        );
        assert_eq!(html_title(b"<html><title></title>"), None);
        assert_eq!(html_title(b"<p>sem titulo</p>"), None);
    }

    #[tokio::test]
    async fn commands_run_in_the_workspace_and_report_exit_code_and_stderr() {
        let t = workspace("cmd");
        let script = match cfg!(windows) {
            true => "(Get-Location).Path; [Console]::Error.WriteLine('oops'); exit 3",
            false => "pwd; echo oops >&2; exit 3",
        };
        for mode in [SandboxMode::default(), SandboxMode::Off] {
            let out = run_command_with(&t, script, mode).await.unwrap();
            assert!(out.starts_with("[exit code 3]"), "{mode}: {out}");
            assert!(out.contains(t.file_name().unwrap().to_str().unwrap()), "{mode}: {out}");
            assert!(out.contains("[stderr]\noops"), "{mode}: {out}");
        }
    }

    #[test]
    fn the_plan_comes_back_as_a_checklist() {
        let plan = json!({ "items": [{ "text": "read", "done": true }, { "text": "fix" }] });
        assert_eq!(update_plan(&plan).unwrap(), "- [x] read\n- [ ] fix");
        assert!(update_plan(&json!({})).is_err());
    }

    #[test]
    fn long_output_keeps_its_start_and_end_with_a_note() {
        let s = shorten(format!("START{}END", "é".repeat(MAX_OUTPUT + 10)));
        assert_eq!(s.chars().filter(|&c| c == 'é').count(), MAX_OUTPUT - 5 - 3, "cut by characters, not bytes");
        assert!(s.starts_with("START") && s.ends_with("END"), "errors at the end survive");
        assert!(s.contains(&(MAX_OUTPUT + 18).to_string()), "the model learns how long it was: {s}");
        assert_eq!(shorten("curto".into()), "curto");
    }
}
