//! `lair chat -p "task"`: one agent turn without a screen, for scripts, CI and end-to-end tests.
//! `--output-format text` prints the answer to stdout and tool steps and the receipt to stderr, so a pipe
//! gets only the answer; `json` prints one result object at the end and `stream-json` one event per line,
//! in Claude Code's `-p` shapes plus the turn's receipt (see docs/receipts.md).
//!
//! Exit code: 1 when the turn errored or its receipt's verdict is `failing`, else 0 (also when nothing
//! could verify the work: the receipt says so); 130 or 143 when Ctrl+C or SIGTERM ended it.

use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::agent::Decision;
use crate::agent::receipt::{Receipt, Usage, Verdict};
use crate::lair::Lair;
use crate::store::{Settings, ToolStatus};
use crate::turn::{self, Out};

/// Lines of a tool's output echoed to stderr; the model still reads all of it.
const SHOWN_LINES: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Format {
    #[default]
    Text,
    Json,
    StreamJson,
}

/// Runs `prompt` to completion. Nobody is there to approve, so every tool the model calls is allowed
/// (commands still run in the OS sandbox and files stay inside the workspace).
pub async fn run(
    lair: Arc<Lair>,
    model: String,
    prompt: String,
    agent: bool,
    system: Option<String>,
    format: Format,
) -> Result<()> {
    let conv = lair.store.create(Settings { model: Some(model.clone()), agent: Some(agent), ..Default::default() })?.id;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let input = turn::Input {
        content: prompt,
        refs: Vec::new(),
        model: Some(model.clone()),
        effort: None,
        agent: Some(agent),
        attachments: Vec::new(),
        system,
        plan: false,
        workspace: None,
    };
    tokio::spawn(turn::run(lair.clone(), conv.clone(), input, tx));
    let started = Instant::now();
    let mut out =
        Printer { format, conv: conv.clone(), steps: 0, answered: false, after_tool: false, pending: String::new() };
    if format == Format::StreamJson {
        let tools: Vec<&str> = crate::agent::tools::SPECS.iter().map(|s| s.name).collect();
        let cwd = lair.workspace.display().to_string();
        out.line(json!({ "type": "system", "subtype": "init", "session_id": conv, "model": model, "cwd": cwd, "tools": tools }));
    }
    let (mut failed, mut answer, mut receipt, mut done) = (None, String::new(), None, None);
    let mut stopped = std::pin::pin!(stopped());
    loop {
        let event = tokio::select! {
            event = rx.recv() => event,
            // Commands run in process groups of their own, so the signal that ends lair doesn't reach them.
            code = &mut stopped => {
                crate::agent::process::stop_all();
                std::process::exit(code)
            }
        };
        let Some(event) = event else { break };
        match event {
            Out::Answer { text } => {
                answer.push_str(&text);
                out.text(&text)?;
            }
            Out::ToolCall { id, name, label, subject, arguments, needs_approval } => {
                if needs_approval {
                    let lair = lair.clone();
                    let id = id.clone();
                    tokio::spawn(async move { lair.approvals.answer_when_asked(&id, Decision::ALLOW).await });
                }
                // The answer is what follows the last tool step, as in the transcript.
                answer.clear();
                out.tool_call(&id, &name, &label, &subject, arguments);
            }
            Out::ToolResult { id, status, output } => out.tool_result(&id, status, &output),
            Out::Model { id, why } | Out::Routed { id, why } => out.note(&format!("model {id}: {why}")),
            Out::Compacted { covered, .. } => {
                out.note(&format!("compacted {covered} older messages into a summary to fit the context"))
            }
            Out::Receipt(r) => receipt = Some(r),
            Out::Error { message } => failed = Some(message),
            Out::Done { tokens, model, tps, usage, .. } => {
                out.note(&format!(
                    "\n{model} · {} tool steps · {tokens} tokens · {tps:.1} tok/s · chat {conv}",
                    out.steps
                ));
                done = Some((model, usage));
            }
            Out::Thinking { .. } | Out::Skill(_) | Out::Recalled { .. } | Out::Stopped {} => {}
        }
    }
    out.flush_text();
    let (answered_by, usage) = done.unwrap_or((model, Usage::default()));
    let failing = receipt.as_ref().is_some_and(|r| r.verdict == Verdict::Failing);
    match format {
        Format::Text => {
            println!();
            if let Some(r) = &receipt {
                eprintln!("\x1b[2mreceipt · {}\x1b[0m", r.summary());
                for (mark, line) in r.lines() {
                    eprintln!("\x1b[2m  {} {line}\x1b[0m", mark.glyph());
                }
            }
            if let Some(message) = &failed {
                eprintln!("Error: {message}");
            }
        }
        Format::Json | Format::StreamJson => {
            let ms = started.elapsed().as_millis() as u64;
            let ended = Ended { conv: &conv, model: &answered_by, answer: answer.trim(), failed: failed.as_deref() };
            out.line(result(&ended, out.steps, ms, usage, receipt.as_ref()));
        }
    }
    crate::agent::process::stop_all();
    if failed.is_some() || failing {
        std::io::stdout().flush()?;
        std::process::exit(1);
    }
    Ok(())
}

/// Resolves when the user or the system asks lair to end, with the exit code that says which.
async fn stopped() -> i32 {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => 130,
        _ = crate::server::terminated() => 143,
    }
}

struct Ended<'a> {
    conv: &'a str,
    model: &'a str,
    answer: &'a str,
    failed: Option<&'a str>,
}

/// The final `result` object, as Claude Code's `-p --output-format json` shapes it, plus `receipt`.
fn result(e: &Ended, steps: usize, ms: u64, usage: Usage, receipt: Option<&Receipt>) -> Value {
    json!({
        "type": "result",
        "subtype": if e.failed.is_some() { "error_during_execution" } else { "success" },
        "is_error": e.failed.is_some(),
        "result": e.failed.unwrap_or(e.answer),
        "session_id": e.conv,
        "model": e.model,
        "duration_ms": ms,
        "num_turns": steps + 1,
        "total_cost_usd": usage.cost_usd.unwrap_or(0.0),
        "usage": { "input_tokens": usage.input_tokens, "output_tokens": usage.output_tokens },
        "receipt": receipt,
    })
}

/// Writes events in the chosen format: text to stdout and stderr, or JSON lines to stdout.
struct Printer {
    format: Format,
    conv: String,
    steps: usize,
    answered: bool,
    after_tool: bool,
    /// stream-json: answer text since the last tool step, sent as one assistant message.
    pending: String,
}

impl Printer {
    fn line(&self, v: Value) {
        println!("{v}");
    }

    fn text(&mut self, text: &str) -> Result<()> {
        match self.format {
            Format::Text => {
                // Text after tool steps starts a new paragraph instead of running on from the last.
                let sep = if std::mem::take(&mut self.after_tool) && self.answered && !text.starts_with('\n') {
                    "\n\n"
                } else {
                    ""
                };
                self.answered = true;
                print!("{sep}{text}");
                std::io::stdout().flush()?;
            }
            Format::StreamJson => self.pending.push_str(text),
            Format::Json => {}
        }
        Ok(())
    }

    fn flush_text(&mut self) {
        let text = std::mem::take(&mut self.pending);
        if self.format == Format::StreamJson && !text.trim().is_empty() {
            self.message("assistant", json!({ "type": "text", "text": text.trim() }));
        }
    }

    fn message(&self, role: &str, content: Value) {
        let message = json!({ "role": role, "content": [content] });
        self.line(json!({ "type": role, "message": message, "session_id": self.conv }));
    }

    fn tool_call(&mut self, id: &str, name: &str, label: &str, subject: &str, input: Value) {
        self.steps += 1;
        self.after_tool = true;
        match self.format {
            Format::Text => eprintln!("\n\x1b[2m▸ {label} {}\x1b[0m", one_line(subject)),
            Format::StreamJson => {
                self.flush_text();
                self.message("assistant", json!({ "type": "tool_use", "id": id, "name": name, "input": input }));
            }
            Format::Json => {}
        }
    }

    fn tool_result(&self, id: &str, status: ToolStatus, output: &str) {
        match self.format {
            Format::Text => {
                let mark = match status {
                    ToolStatus::Ok => "✓",
                    ToolStatus::Error => "✗",
                    ToolStatus::Denied => "⊘",
                };
                let lines: Vec<&str> = output.lines().collect();
                let tail = &lines[lines.len().saturating_sub(SHOWN_LINES)..];
                eprintln!("\x1b[2m  {mark} {}\x1b[0m", tail.join("\n    "));
            }
            Format::StreamJson => {
                let is_error = status != ToolStatus::Ok;
                let content =
                    json!({ "type": "tool_result", "tool_use_id": id, "content": output, "is_error": is_error });
                self.message("user", content);
            }
            Format::Json => {}
        }
    }

    /// Progress for people: stderr in text mode, nothing in the JSON modes.
    fn note(&self, text: &str) {
        if self.format == Format::Text {
            eprintln!("\x1b[2m{text}\x1b[0m");
        }
    }
}

fn one_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or_default();
    match line.char_indices().nth(120) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_result_object_has_claude_codes_fields_and_the_receipt() {
        let usage = Usage { input_tokens: 1200, output_tokens: 80, cost_usd: Some(0.01) };
        let receipt =
            Receipt { verdict: Verdict::Failing, why: "`npm test` failed (exit 1)".into(), ..Default::default() };
        let ok = Ended { conv: "c1", model: "qwen", answer: "Fixed.", failed: None };
        let v = result(&ok, 3, 4200, usage, Some(&receipt));
        assert_eq!(
            (v["type"].as_str(), v["subtype"].as_str(), v["is_error"].as_bool()),
            (Some("result"), Some("success"), Some(false))
        );
        assert_eq!(
            (v["result"].as_str(), v["session_id"].as_str(), v["num_turns"].as_u64()),
            (Some("Fixed."), Some("c1"), Some(4))
        );
        assert_eq!((v["usage"]["input_tokens"].as_u64(), v["total_cost_usd"].as_f64()), (Some(1200), Some(0.01)));
        assert_eq!(v["receipt"]["verdict"], "failing");
        let broke = Ended { failed: Some("model not found"), ..ok };
        let v = result(&broke, 0, 1, Usage::default(), None);
        assert_eq!((v["is_error"].as_bool(), v["result"].as_str()), (Some(true), Some("model not found")));
        assert!(v["receipt"].is_null(), "a turn that didn't act has no receipt");
    }
}
