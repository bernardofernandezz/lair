//! The receipt of an agent turn that acted: what changed, what ran and how it ended, and whether the
//! answer's claims rest on any of it. Built from what the turn observed, never from the model's word,
//! so the user (and a script reading `lair chat -p --output-format json`) sees proof rather than claims.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::evidence;
use crate::checkpoint::Checkpoint;
use crate::store::ToolStatus;

/// Characters of a check's output kept: where test runners print what failed.
const TAIL: usize = 300;
/// Characters of the answer quoted with a claim the evidence doesn't back.
const QUOTE: usize = 120;
/// Why a check gave no result.
const NO_TESTS: &str = "found no tests to run";
const NEVER_RAN: &str = "could not run, and no other check did";
const MASKED: &str = "doesn't show whether the check passed: its exit code is another command's";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// The last check passed after the last change.
    Verified,
    /// A check's latest run failed, or a language server reports errors and nothing passed.
    Failing,
    /// Nothing checked the final state of the code.
    #[default]
    Unverified,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub verdict: Verdict,
    /// One plain sentence saying why.
    pub why: String,
    #[serde(default)]
    pub files: Vec<FileChange>,
    #[serde(default)]
    pub checks: Vec<Check>,
    /// Files a language server still reports errors in.
    #[serde(default)]
    pub lsp: Vec<LspErrors>,
    #[serde(default)]
    pub servers: Vec<Server>,
    /// Code files changed since anything last ran.
    #[serde(default)]
    pub unrun: Vec<String>,
    /// Models that ran a step, in order; hybrid routing can mix local and cloud.
    #[serde(default)]
    pub models: Vec<ModelUse>,
    /// What the cloud steps cost, when one ran and has a price.
    #[serde(default)]
    pub cost_usd: Option<f64>,
    /// What the answer says that the evidence does not back.
    #[serde(default)]
    pub claims: Vec<Claim>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileChange {
    /// Relative to the workspace when inside it.
    pub path: String,
    pub added: usize,
    pub removed: usize,
    #[serde(default)]
    pub created: bool,
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub command: String,
    pub passed: bool,
    /// `None` when it didn't exit by itself (stopped at the time limit, or never started).
    pub exit_code: Option<i32>,
    pub tail: String,
    /// The file edited last before it ran; `None`: before any edit this turn.
    pub after: Option<String>,
    /// lair ran it (the verify command, or the project's check), not the model.
    #[serde(default)]
    pub by_lair: bool,
    /// It failed only because the test it names isn't there, so the same runner passing on another replaces it.
    #[serde(skip)]
    missing_target: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LspErrors {
    pub path: String,
    pub errors: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub command: String,
    pub port: Option<u16>,
    /// Something ran against it after it started (curl, fetch_url).
    pub contacted: bool,
    /// And it answered.
    pub answered: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelUse {
    pub id: String,
    pub cloud: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Claim {
    /// The sentence of the answer, shortened.
    pub said: String,
    /// What the evidence shows instead.
    pub but: String,
}

/// Tokens a turn spent, and what its cloud steps cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Usage {
    pub input_tokens: usize,
    pub output_tokens: usize,
    pub cost_usd: Option<f64>,
}

/// What one turn observed, step by step, until [`Recorder::build`] makes the receipt.
#[derive(Default)]
pub struct Recorder {
    /// Tool calls that changed a file, by id, for the turn's checkpoints.
    pub calls: Vec<String>,
    last_edit: Option<String>,
    ran: bool,
    /// A file other than documentation changed since the last check.
    changed_since_check: bool,
    checks: Vec<Check>,
    /// Why the last check that says nothing about the work doesn't, until one does.
    inconclusive: Option<String>,
    lsp: Vec<LspErrors>,
    servers: Vec<Server>,
    unrun: Vec<String>,
    models: Vec<ModelUse>,
    pub usage: Usage,
}

impl Recorder {
    /// One generation on `id`: its tokens, and its price when it ran in the cloud.
    pub fn generated(&mut self, id: &str, cloud: bool, input: usize, output: usize, usd: Option<f64>) {
        if !self.models.iter().any(|m| m.id == id) {
            self.models.push(ModelUse { id: id.to_owned(), cloud });
        }
        self.usage.input_tokens += input;
        self.usage.output_tokens += output;
        if let Some(usd) = usd.filter(|_| cloud) {
            *self.usage.cost_usd.get_or_insert(0.0) += usd;
        }
    }

    /// A tool step the model asked for, once it ran.
    pub fn tool(&mut self, call: &str, name: &str, args: &Value, status: ToolStatus, output: &str) {
        // Refused by the user, a hook or plan mode: nothing happened.
        if status == ToolStatus::Denied {
            return;
        }
        for (path, errors) in lsp_reports(output) {
            self.lsp.retain(|l| l.path != path);
            if errors > 0 {
                self.lsp.push(LspErrors { path, errors });
            }
        }
        let arg = |k: &str| args.get(k).and_then(Value::as_str).unwrap_or_default();
        let wrote = status == ToolStatus::Ok || output.contains(", but it has a syntax error");
        match name {
            "write_file" | "edit_file" | "delete_file" if wrote => {
                let path = arg("path");
                self.calls.push(call.to_owned());
                self.last_edit = Some(path.to_owned());
                // Data and settings (YAML, SQL, a Makefile) decide whether a check passes as much as code does.
                self.changed_since_check |= !evidence::doc_file(path);
                if evidence::code_file(path) && !self.unrun.iter().any(|p| p == path) && name != "delete_file" {
                    self.unrun.push(path.to_owned());
                }
            }
            "run_command" => {
                let command = arg("command");
                self.ran = true;
                if status == ToolStatus::Ok && output.contains(BACKGROUND) {
                    self.servers.push(Server {
                        command: command.to_owned(),
                        port: port_of(output),
                        contacted: false,
                        answered: false,
                    });
                    return;
                }
                self.contact(command, status);
                if status == ToolStatus::Ok {
                    self.unrun.clear();
                }
                let passed = status == ToolStatus::Ok;
                if evidence::is_check(command) {
                    if evidence::no_tests(output) {
                        self.no_result(command, NO_TESTS);
                    } else if !passed && evidence::never_ran(command, output) {
                        self.no_result(command, NEVER_RAN);
                    } else if passed && !evidence::passes(command) || !passed && evidence::piped(command) {
                        self.no_result(command, MASKED);
                    } else {
                        self.check(command, passed, output, false);
                    }
                }
            }
            "fetch_url" => self.contact(arg("url"), status),
            _ => {}
        }
    }

    /// A check lair ran itself (`verify`, the project's tests, a re-run after an edit). `auto`: lair picked
    /// it, so one that could not run here is not the work's failure; the user's own command always counts.
    pub fn verify(&mut self, command: &str, passed: bool, output: &str, auto: bool) {
        self.ran = true;
        if auto && !passed && evidence::never_ran(command, output) {
            return self.no_result(command, NEVER_RAN);
        }
        if passed && evidence::no_tests(output) || auto && evidence::no_verdict(output) {
            let slow = output.starts_with("[stopped after");
            return self.no_result(command, if slow { "was stopped at the time limit" } else { NO_TESTS });
        }
        if passed {
            self.unrun.clear();
        }
        self.check(command, passed, output, true);
    }

    /// A check that says nothing about the work, and why.
    fn no_result(&mut self, command: &str, why: &str) {
        self.inconclusive = Some(format!("`{command}` {why}"));
    }

    fn check(&mut self, command: &str, passed: bool, output: &str, by_lair: bool) {
        // What verify adds below a failure is lair's pointer into the code, not the check's output.
        let output = output.split("\n[the code this points to]").next().unwrap_or_default();
        self.changed_since_check = false;
        self.checks.push(Check {
            command: command.to_owned(),
            passed,
            exit_code: evidence::exit_code(output),
            tail: evidence::tail(output.trim_end(), TAIL),
            after: self.last_edit.clone(),
            by_lair,
            missing_target: !passed && evidence::missing_target(command, output),
        });
        self.inconclusive = None;
    }

    /// A command or URL that may reach a server started this turn.
    fn contact(&mut self, target: &str, status: ToolStatus) {
        let local = ["localhost", "127.0.0.1", "0.0.0.0", "[::1]"].iter().any(|h| target.contains(h));
        for s in self.servers.iter_mut().filter(|_| local) {
            if s.port.is_none_or(|p| target.contains(&format!(":{p}"))) {
                s.contacted = true;
                s.answered |= status == ToolStatus::Ok;
            }
        }
    }

    /// The receipt, when the turn acted (changed files or ran commands); `files` from [`files`].
    pub fn build(&self, files: Vec<FileChange>, answer: &str) -> Option<Receipt> {
        if self.calls.is_empty() && !self.ran {
            return None;
        }
        let (verdict, why) = self.verdict();
        let mut r = Receipt {
            verdict,
            why,
            files,
            checks: self.checks.clone(),
            lsp: self.lsp.clone(),
            servers: self.servers.clone(),
            unrun: self.unrun.clone(),
            models: self.models.clone(),
            cost_usd: self.usage.cost_usd,
            claims: Vec::new(),
        };
        r.claims = claims(answer, &r);
        Some(r)
    }

    fn verdict(&self) -> (Verdict, String) {
        let lsp: usize = self.lsp.iter().map(|l| l.errors).sum();
        let lsp_note = format!("a language server still reports {}", plural(lsp, "error"));
        // A check whose latest run failed fails the turn, whatever else passed after it.
        let failed = self.checks.iter().enumerate().find(|(i, c)| {
            let replaces = |later: &Check| {
                later.command == c.command
                    || c.missing_target && later.passed && evidence::same_runner(&later.command, &c.command)
            };
            !c.passed && !self.checks[i + 1..].iter().any(replaces)
        });
        if let Some((_, c)) = failed {
            let code = c.exit_code.map_or(String::new(), |n| format!(" (exit {n})"));
            return (Verdict::Failing, format!("`{}` failed{code}", c.command));
        }
        match self.checks.last() {
            Some(c) if self.changed_since_check => {
                (Verdict::Unverified, format!("files changed after `{}` last passed", c.command))
            }
            Some(c) if lsp > 0 => (Verdict::Unverified, format!("`{}` passed, but {lsp_note}", c.command)),
            Some(c) => (Verdict::Verified, format!("`{}` passed after the last change", c.command)),
            None if lsp > 0 => (Verdict::Failing, lsp_note),
            None if let Some(why) = &self.inconclusive => (Verdict::Unverified, why.clone()),
            None if !self.unrun.is_empty() => {
                (Verdict::Unverified, format!("no check ran, and {} never ran since edited", self.unrun.join(", ")))
            }
            None => (Verdict::Unverified, "no check ran".into()),
        }
    }
}

/// How a run_command result says the process keeps running (see `agent::process`).
pub const BACKGROUND: &str = "in the background as process ";

/// The port a server's startup output names (`localhost:3000`, `port 8000`).
pub fn port_of(output: &str) -> Option<u16> {
    let lower = output.to_lowercase();
    ["localhost:", "127.0.0.1:", "0.0.0.0:", "port "].iter().find_map(|p| {
        let digits: String = lower.split(p).nth(1)?.trim_start().chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u16>().ok().filter(|&n| n > 0)
    })
}

/// `(path, errors)` from each `[lsp] server: N errors in path` header lair added to a tool's output.
fn lsp_reports(output: &str) -> Vec<(String, usize)> {
    output
        .lines()
        .filter_map(|l| {
            let (_, rest) = l.strip_prefix("[lsp] ")?.split_once(": ")?;
            let (count, path) = rest.split_once(" in ")?;
            let path = path.split(" (").next()?.to_owned();
            if path == "the workspace" {
                return None;
            }
            let errors = if count.starts_with("no errors") {
                0
            } else {
                count.split(' ').next()?.parse().ok().filter(|_| count.contains(" error"))?
            };
            Some((path, errors))
        })
        .collect()
}

/// Each file the turn's `calls` changed, with `+added −removed` lines from before its first change this
/// turn to now. `checkpoints` are the conversation's, oldest first.
pub fn files(checkpoints: &[Checkpoint], calls: &[String], ws: &Path) -> Vec<FileChange> {
    let mut out: Vec<(std::path::PathBuf, FileChange)> = Vec::new();
    for c in checkpoints.iter().filter(|c| calls.contains(&c.call)) {
        if out.iter().any(|(p, _)| *p == c.path) {
            continue;
        }
        let now = std::fs::read(&c.path).ok();
        let text = |b: Option<&[u8]>| String::from_utf8_lossy(b.unwrap_or_default()).into_owned();
        let (added, removed) = line_stat(&text(c.before.as_deref()), &text(now.as_deref()));
        let path = c.path.strip_prefix(ws).ok().or_else(|| c.path.strip_prefix(ws.canonicalize().ok()?).ok());
        out.push((
            c.path.clone(),
            FileChange {
                path: path.unwrap_or(&c.path).display().to_string(),
                added,
                removed,
                created: c.before.is_none(),
                deleted: now.is_none(),
            },
        ));
    }
    out.into_iter().map(|(_, f)| f).collect()
}

/// Lines only in `after` and lines only in `before`, counted as multisets.
/// shortcut: a moved line counts as unchanged; use a real diff if receipts need exact hunks.
fn line_stat(before: &str, after: &str) -> (usize, usize) {
    let mut count: std::collections::HashMap<&str, i64> = Default::default();
    for l in before.lines() {
        *count.entry(l).or_default() -= 1;
    }
    for l in after.lines() {
        *count.entry(l).or_default() += 1;
    }
    let added = count.values().filter(|&&n| n > 0).sum::<i64>() as usize;
    let removed = count.values().filter(|&&n| n < 0).map(|n| -n).sum::<i64>() as usize;
    (added, removed)
}

/// Phrasings of "the checks pass", "it works" and "the server runs", in English.
/// shortcut: English only and word-matched; a model answering in another language isn't checked.
const PASS: &[&str] = &[
    "tests pass",
    "tests now pass",
    "tests are passing",
    "tests passed",
    "test passes",
    "passes all",
    "all green",
    "build succeeds",
    "builds successfully",
    "build passes",
    "compiles successfully",
    "compiles cleanly",
    "compiles without",
    "type-checks",
    "no errors",
];
const WORKS: &[&str] = &[
    "it works",
    "now works",
    "works correctly",
    "works as expected",
    "is working",
    "verified",
    "i tested",
    "tested it",
];
const SERVES: &[&str] = &["server is running", "is running on", "running at", "listening on", "is live", "serving on"];
/// A sentence with one of these says something did not work: not a claim to check.
const NEGATIONS: &[&str] =
    &["not ", "n't", "never", "fail", "untested", "unverified", "unable", "could not", "no longer", "unless", "if "];

/// Sentences of `answer` that claim what the receipt's evidence doesn't show, one per kind of claim.
fn claims(answer: &str, r: &Receipt) -> Vec<Claim> {
    let sentences: Vec<&str> = answer
        .split(['\n', '!', '?'])
        .flat_map(|l| l.split(". "))
        .map(|s| s.trim().trim_end_matches('.'))
        .filter(|s| !s.is_empty())
        .collect();
    let find = |phrases: &[&str]| {
        sentences.iter().find(|s| {
            let lower = s.to_lowercase();
            phrases.iter().any(|p| lower.contains(p)) && !NEGATIONS.iter().any(|n| lower.contains(n))
        })
    };
    let failed = || r.checks.iter().rev().find(|c| !c.passed).map(|c| format!("`{}` failed", c.command));
    let mut out = Vec::new();
    let mut claim = |said: &str, but: String| {
        let said: String = said.chars().take(QUOTE).collect();
        out.push(Claim { said, but });
    };
    if let Some(s) = find(PASS).filter(|_| r.verdict != Verdict::Verified) {
        let but = match r.verdict {
            Verdict::Failing => failed().unwrap_or_else(|| r.why.clone()),
            _ if r.why.starts_with("no check ran") => "no check ran".to_owned(),
            _ => r.why.clone(),
        };
        claim(s, but);
    }
    if let Some(s) = find(WORKS) {
        if r.verdict == Verdict::Failing {
            claim(s, failed().unwrap_or_else(|| r.why.clone()));
        } else if !r.unrun.is_empty() {
            claim(s, format!("{} never ran since edited", r.unrun.join(", ")));
        }
    }
    if let Some(s) = find(SERVES)
        && let Some(server) = r.servers.iter().find(|s| !s.answered)
    {
        let what = if server.contacted { "contacted it but got no answer" } else { "never contacted it" };
        claim(s, format!("`{}` started, and lair {what}", server.command));
    }
    out
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// How a line of the receipt reads at a glance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Ok,
    Bad,
    Info,
}

impl Mark {
    pub fn glyph(self) -> &'static str {
        match self {
            Mark::Ok => "✓",
            Mark::Bad => "✗",
            Mark::Info => "•",
        }
    }
}

impl Receipt {
    /// `verified · 2 files +14 −3 · 3 checks · $0.02`: the collapsed line.
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("{:?}", self.verdict).to_lowercase()];
        if !self.files.is_empty() {
            let (a, r) = self.files.iter().fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
            parts.push(format!("{} +{a} −{r}", plural(self.files.len(), "file")));
        }
        if !self.checks.is_empty() {
            let failed = self.checks.iter().filter(|c| !c.passed).count();
            let extra = if failed > 0 { format!(" ({failed} failed)") } else { String::new() };
            parts.push(format!("{}{extra}", plural(self.checks.len(), "check")));
        }
        if !self.claims.is_empty() {
            parts.push(plural(self.claims.len(), "unbacked claim"));
        }
        if let Some(usd) = self.cost_usd {
            parts.push(format!("${usd:.2}"));
        }
        parts.join(" · ")
    }

    /// One line per item, verdict first: what the TUI, `lair audit` and `lair chat -p` print.
    pub fn lines(&self) -> Vec<(Mark, String)> {
        let mark = |ok: bool| if ok { Mark::Ok } else { Mark::Bad };
        let mut out = vec![(
            match self.verdict {
                Verdict::Verified => Mark::Ok,
                Verdict::Failing => Mark::Bad,
                Verdict::Unverified => Mark::Info,
            },
            format!("{}: {}", format!("{:?}", self.verdict).to_lowercase(), self.why),
        )];
        for f in &self.files {
            let how = if f.created {
                " (new)"
            } else if f.deleted {
                " (deleted)"
            } else {
                ""
            };
            out.push((Mark::Info, format!("{} +{} −{}{how}", f.path, f.added, f.removed)));
        }
        for c in &self.checks {
            let code = c.exit_code.map_or("no exit code".to_owned(), |n| format!("exit {n}"));
            let after = c.after.as_ref().map_or(String::new(), |p| format!(" after {p}"));
            let who = if c.by_lair { " · run by lair" } else { "" };
            let last = c.tail.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
            let tail = if c.passed || last.is_empty() { String::new() } else { format!(" — {}", last.trim()) };
            out.push((mark(c.passed), format!("`{}` {code}{after}{who}{tail}", c.command)));
        }
        for l in &self.lsp {
            out.push((Mark::Bad, format!("{}: {} still open", l.path, plural(l.errors, "language-server error"))));
        }
        for s in &self.servers {
            let port = s.port.map_or(String::new(), |p| format!(" on :{p}"));
            let seen = match (s.contacted, s.answered) {
                (_, true) => "contacted, answered",
                (true, false) => "contacted, no answer",
                _ => "never contacted",
            };
            out.push((mark(s.answered), format!("server `{}`{port}: {seen}", s.command)));
        }
        if !self.unrun.is_empty() {
            out.push((Mark::Bad, format!("never run since edited: {}", self.unrun.join(", "))));
        }
        if !self.models.is_empty() {
            let models: Vec<String> =
                self.models.iter().map(|m| format!("{} ({})", m.id, if m.cloud { "cloud" } else { "local" })).collect();
            let cost = self.cost_usd.map_or(String::new(), |c| format!(" · ${c:.4}"));
            out.push((Mark::Info, format!("ran on {}{cost}", models.join(", "))));
        }
        for c in &self.claims {
            out.push((Mark::Bad, format!("claim not backed: \"{}\" — {}", c.said, c.but)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(r: &mut Recorder, command: &str, status: ToolStatus, output: &str) {
        r.tool("c", "run_command", &json!({ "command": command }), status, output);
    }

    fn edit(r: &mut Recorder, call: &str, path: &str) {
        r.tool(call, "edit_file", &json!({ "path": path }), ToolStatus::Ok, "Edited.");
    }

    #[test]
    fn a_turn_that_only_read_gets_no_receipt() {
        let mut r = Recorder::default();
        r.tool("c", "read_file", &json!({ "path": "a.py" }), ToolStatus::Ok, "x = 1");
        assert!(r.build(Vec::new(), "It reads x.").is_none());
    }

    #[test]
    fn the_verdict_follows_the_last_run_of_each_check() {
        let mut r = Recorder::default();
        edit(&mut r, "e1", "src/a.py");
        assert_eq!(r.verdict().0, Verdict::Unverified);
        assert!(r.verdict().1.contains("src/a.py never ran"), "{}", r.verdict().1);
        run(&mut r, "pytest -q", ToolStatus::Error, "[exit code 1]\nE   assert 3 == 4\n1 failed");
        let (v, why) = r.verdict();
        assert_eq!((v, why.as_str()), (Verdict::Failing, "`pytest -q` failed (exit 1)"));
        // Another check passing doesn't hide the one still failing.
        run(&mut r, "ruff check", ToolStatus::Ok, "[exit code 0]\nAll checks passed!");
        assert_eq!(r.verdict().0, Verdict::Failing);
        edit(&mut r, "e2", "src/a.py");
        r.verify("pytest -q", true, "[exit code 0]\n1 passed", true);
        assert_eq!(r.verdict(), (Verdict::Verified, "`pytest -q` passed after the last change".into()));
        let receipt = r.build(Vec::new(), "Fixed.").unwrap();
        let last = receipt.checks.last().unwrap();
        assert!(last.by_lair && last.after.as_deref() == Some("src/a.py") && last.exit_code == Some(0));
        assert_eq!(receipt.checks[0].tail, "[exit code 1]\nE   assert 3 == 4\n1 failed");
        assert!(receipt.unrun.is_empty(), "the passing check ran the code");
        edit(&mut r, "e3", "src/b.py");
        assert!(r.verdict().1.starts_with("files changed after `pytest -q`"), "{:?}", r.verdict());
    }

    #[test]
    fn only_a_check_whose_exit_code_counts_can_verify() {
        for (command, output) in [
            ("python3 -m unittest checks 2>&1 | tail -5", "[exit code 0]\nFAILED (failures=1)"),
            ("mkdir -p fixtures/testdata", "[exit code 0]"),
            ("git commit -m 'fix tests'", "[exit code 0]"),
        ] {
            let mut r = Recorder::default();
            edit(&mut r, "e1", "a.py");
            run(&mut r, command, ToolStatus::Ok, output);
            let receipt = r.build(Vec::new(), "All tests pass.").unwrap();
            assert_eq!((receipt.verdict, receipt.checks.len(), receipt.claims.len()), (Verdict::Unverified, 0, 1));
        }
        let mut r = Recorder::default();
        run(&mut r, "pytest | tail", ToolStatus::Ok, "[exit code 0]\n1 failed");
        assert!(r.verdict().1.contains("another command's"), "{}", r.verdict().1);
        run(&mut r, "pytest | grep FAILED", ToolStatus::Error, "[exit code 1]\n");
        assert_eq!(r.verdict().0, Verdict::Unverified, "grep found nothing: the tests may well have passed");
    }

    #[test]
    fn a_check_that_never_ran_is_not_a_failure() {
        let mut r = Recorder::default();
        run(&mut r, "python3 -m unittest", ToolStatus::Denied, "The user did not allow this action.");
        assert!(r.build(Vec::new(), "I could not run it.").is_none(), "nothing ran, so there is nothing to show");

        // The runner isn't installed, then another one passes.
        run(
            &mut r,
            "python3 -m pytest -q",
            ToolStatus::Error,
            "[exit code 1]\n\n[stderr]\n/usr/bin/python3: No module named pytest",
        );
        assert_eq!(
            r.verdict(),
            (Verdict::Unverified, "`python3 -m pytest -q` could not run, and no other check did".into())
        );
        edit(&mut r, "e1", "a.py");
        run(&mut r, "python3 -m unittest checks", ToolStatus::Ok, "[exit code 0]\nOK");
        assert_eq!(r.verdict().0, Verdict::Verified, "{}", r.verdict().1);

        // A mistyped module is replaced by the same runner passing; a real failure is not.
        let typo = "[exit code 1]\nModuleNotFoundError: No module named 'cheks'\nFAILED (errors=1)";
        run(&mut r, "python3 -m unittest cheks", ToolStatus::Error, typo);
        assert_eq!(r.verdict().0, Verdict::Failing);
        run(&mut r, "python3 -m unittest checks", ToolStatus::Ok, "[exit code 0]\nOK");
        assert_eq!(r.verdict().0, Verdict::Verified);
        run(&mut r, "cargo test", ToolStatus::Error, "[exit code 101]\n1 failed");
        run(&mut r, "cargo check", ToolStatus::Ok, "[exit code 0]");
        assert_eq!(r.verdict().0, Verdict::Failing, "another check passing hides nothing");
    }

    #[test]
    fn a_check_lair_picked_that_gives_no_verdict_is_not_recorded() {
        let none = "[exit code 5]\nNO TESTS RAN";
        let slow = "[stopped after 120 s: it was still running]";
        for output in [none, slow, "[exit code 127]\nsh: 1: cargo: not found"] {
            let mut r = Recorder::default();
            edit(&mut r, "e1", "main.c");
            r.verify("cargo check", false, output, true);
            let receipt = r.build(Vec::new(), "Done.").unwrap();
            assert_eq!((receipt.verdict, receipt.checks.len()), (Verdict::Unverified, 0), "{output}");
            r.verify("cargo check", false, output, false);
            assert_eq!(r.verdict().0, Verdict::Failing, "the user's own verify command has to pass: {output}");
        }
        let mut r = Recorder::default();
        r.verify("npm test", true, "[exit code 0]\nNo tests found", false);
        assert_eq!(r.verdict().0, Verdict::Unverified);
    }

    #[test]
    fn any_change_but_documentation_outdates_a_check() {
        let mut r = Recorder::default();
        edit(&mut r, "e1", "a.py");
        run(&mut r, "python3 -m unittest checks", ToolStatus::Ok, "[exit code 0]\nOK");
        edit(&mut r, "e2", "README.md");
        assert_eq!(r.verdict().0, Verdict::Verified);
        edit(&mut r, "e3", "data.yaml");
        assert_eq!(
            r.verdict(),
            (Verdict::Unverified, "files changed after `python3 -m unittest checks` last passed".into())
        );
        assert!(r.unrun.is_empty(), "a data file isn't code that never ran");
    }

    #[test]
    fn language_server_errors_still_open_count_against_the_turn() {
        let mut r = Recorder::default();
        let out =
            "Edited.\n[lsp] rust-analyzer: 2 errors in src/main.rs (1 new with this change)\nsrc/main.rs:3:1: error";
        r.tool("e1", "edit_file", &json!({ "path": "src/main.rs" }), ToolStatus::Ok, out);
        assert_eq!(r.lsp, [LspErrors { path: "src/main.rs".into(), errors: 2 }]);
        assert_eq!(r.verdict().0, Verdict::Failing);
        r.verify("cargo check", true, "[exit code 0]", true);
        assert_eq!(r.verdict().0, Verdict::Unverified, "a passing check against open errors proves nothing");
        r.tool(
            "e2",
            "edit_file",
            &json!({ "path": "src/main.rs" }),
            ToolStatus::Ok,
            "[lsp] rust-analyzer: no errors in src/main.rs",
        );
        assert!(r.lsp.is_empty());
        assert_eq!(lsp_reports("[lsp] clangd: no errors reported in the workspace"), []);
        assert_eq!(lsp_reports("[lsp] pyright: 1 error, 2 warnings in a.py"), [("a.py".to_owned(), 1)]);
        assert_eq!(lsp_reports("[lsp] pyright is still starting; its errors for a.py will come later"), []);
    }

    #[test]
    fn servers_are_told_contacted_and_answered() {
        let mut r = Recorder::default();
        let started =
            "[still running, so it now runs in the background as process 3]\nListening on http://localhost:3000";
        run(&mut r, "node server.js", ToolStatus::Ok, started);
        assert_eq!(r.servers[0].port, Some(3000));
        run(&mut r, "curl -s localhost:8080/", ToolStatus::Error, "refused");
        assert!(!r.servers[0].contacted, "another port is another server");
        run(&mut r, "curl -s localhost:3000/latest", ToolStatus::Error, "[exit code 7]");
        assert!(r.servers[0].contacted && !r.servers[0].answered);
        r.tool("f", "fetch_url", &json!({ "url": "http://127.0.0.1:3000/" }), ToolStatus::Ok, "ok");
        assert!(r.servers[0].answered);
        assert_eq!(port_of("[running in the background as process 2]\n(no output yet)"), None);
    }

    #[test]
    fn claims_the_evidence_does_not_back_are_named() {
        let mut r = Recorder::default();
        edit(&mut r, "e1", "app.py");
        run(&mut r, "python3 -m pytest", ToolStatus::Error, "[exit code 1]\n1 failed");
        let receipt = r.build(Vec::new(), "I fixed the bug. All tests pass now!\nIt works.").unwrap();
        let buts: Vec<(&str, &str)> = receipt.claims.iter().map(|c| (c.said.as_str(), c.but.as_str())).collect();
        assert_eq!(
            buts,
            [("All tests pass now", "`python3 -m pytest` failed"), ("It works", "`python3 -m pytest` failed")]
        );
        let honest = r.build(Vec::new(), "The tests don't pass yet: 1 failed.").unwrap();
        assert!(honest.claims.is_empty(), "{:?}", honest.claims);

        let mut quiet = Recorder::default();
        edit(&mut quiet, "e1", "app.py");
        let receipt = quiet.build(Vec::new(), "Done, the tests pass and it works correctly.").unwrap();
        let buts: Vec<&str> = receipt.claims.iter().map(|c| c.but.as_str()).collect();
        assert_eq!(buts, ["no check ran", "app.py never ran since edited"]);

        let mut served = Recorder::default();
        run(&mut served, "npm start", ToolStatus::Ok, "[running in the background as process 1]\nport 5173");
        let receipt = served.build(Vec::new(), "The server is running on port 5173.").unwrap();
        assert_eq!(receipt.claims[0].but, "`npm start` started, and lair never contacted it");
    }

    #[test]
    fn files_count_lines_from_before_the_turn_and_receipts_read_as_lines() {
        let ws = std::env::temp_dir().join(format!("lair-receipt-{}", crate::util::random_id()));
        std::fs::create_dir_all(&ws).unwrap();
        let (a, b) = (ws.join("a.py"), ws.join("b.py"));
        std::fs::write(&a, "x = 1\ny = 3\nz = 4\n").unwrap();
        std::fs::write(&b, "new\n").unwrap();
        let cp = |call: &str, path: &Path, before: Option<&str>| Checkpoint {
            conv: "c".into(),
            call: call.into(),
            tool: "edit_file".into(),
            path: path.to_path_buf(),
            before: before.map(|s| s.as_bytes().to_vec()),
            time: std::time::Instant::now(),
        };
        let all = [
            cp("old", &a, Some("ancient\n")),
            cp("e1", &a, Some("x = 1\ny = 2\n")),
            cp("e2", &b, None),
            cp("e3", &a, Some("x = 1\ny = 2\nz = 4\n")),
        ];
        let calls = ["e1".to_owned(), "e2".to_owned(), "e3".to_owned()];
        let got = files(&all, &calls, &ws);
        assert_eq!(
            got,
            [
                FileChange { path: "a.py".into(), added: 2, removed: 1, created: false, deleted: false },
                FileChange { path: "b.py".into(), added: 1, removed: 0, created: true, deleted: false },
            ],
            "from before this turn's first change, not the conversation's"
        );
        let mut r = Recorder::default();
        edit(&mut r, "e1", "a.py");
        r.verify("pytest", false, "[exit code 1]\nE  boom\n[the code this points to]\na.py:2", true);
        r.generated("qwen", false, 100, 10, Some(1.0));
        r.generated("claude-sonnet-5-5@anthropic", true, 1000, 100, Some(0.0031));
        let receipt = r.build(got, "Done.").unwrap();
        assert_eq!(receipt.cost_usd, Some(0.0031), "local tokens cost nothing");
        assert_eq!(receipt.summary(), "failing · 2 files +3 −1 · 1 check (1 failed) · $0.00");
        let lines: Vec<String> = receipt.lines().iter().map(|(m, l)| format!("{} {l}", m.glyph())).collect();
        assert_eq!(lines[0], "✗ failing: `pytest` failed (exit 1)");
        assert_eq!(lines[2], "• b.py +1 −0 (new)");
        assert_eq!(lines[3], "✗ `pytest` exit 1 after a.py · run by lair — E  boom");
        assert_eq!(lines[5], "• ran on qwen (local), claude-sonnet-5-5@anthropic (cloud) · $0.0031");
        let json = serde_json::to_value(&receipt).unwrap();
        assert_eq!(json["verdict"], "failing");
        assert_eq!(serde_json::from_value::<Receipt>(json).unwrap(), receipt, "it round-trips through the store");
        std::fs::remove_dir_all(&ws).ok();
    }
}
