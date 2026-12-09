//! `lair chat -p "task"`: one agent turn without a screen, for scripts, CI and end-to-end tests.
//! The answer goes to stdout; tool steps go to stderr so a pipe gets only the answer.

use std::io::Write;
use std::sync::Arc;

use anyhow::{Result, bail};
use tokio::sync::mpsc;

use crate::agent::Decision;
use crate::lair::Lair;
use crate::store::{Settings, ToolStatus};
use crate::turn::{self, Out};

/// Lines of a tool's output echoed to stderr; the model still reads all of it.
const SHOWN_LINES: usize = 6;

/// Runs `prompt` to completion. Nobody is there to approve, so every tool the model calls is allowed
/// (commands still run in the OS sandbox and files stay inside the workspace).
pub async fn run(lair: Arc<Lair>, model: String, prompt: String, agent: bool, system: Option<String>) -> Result<()> {
    let conv = lair.store.create(Settings { model: Some(model.clone()), agent: Some(agent), ..Default::default() })?.id;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let input = turn::Input {
        content: prompt,
        refs: Vec::new(),
        model: Some(model),
        effort: None,
        agent: Some(agent),
        attachments: Vec::new(),
        system,
        plan: false,
        workspace: None,
    };
    tokio::spawn(turn::run(lair.clone(), conv.clone(), input, tx));
    let (mut failed, mut steps, mut answered, mut after_tool) = (None, 0, false, false);
    let mut stdout = std::io::stdout();
    while let Some(event) = rx.recv().await {
        match event {
            Out::Answer { text } => {
                // Text after tool steps starts a new paragraph instead of running on from the last.
                let sep =
                    if std::mem::take(&mut after_tool) && answered && !text.starts_with('\n') { "\n\n" } else { "" };
                answered = true;
                print!("{sep}{text}");
                stdout.flush()?;
            }
            Out::ToolCall { id, label, subject, needs_approval, .. } => {
                steps += 1;
                after_tool = true;
                eprintln!("\n\x1b[2m▸ {label} {}\x1b[0m", one_line(&subject));
                if needs_approval {
                    let lair = lair.clone();
                    tokio::spawn(async move { lair.approvals.answer_when_asked(&id, Decision::ALLOW).await });
                }
            }
            Out::ToolResult { status, output, .. } => {
                let mark = match status {
                    ToolStatus::Ok => "✓",
                    ToolStatus::Error => "✗",
                    ToolStatus::Denied => "⊘",
                };
                let lines: Vec<&str> = output.lines().collect();
                let tail = &lines[lines.len().saturating_sub(SHOWN_LINES)..];
                eprintln!("\x1b[2m  {mark} {}\x1b[0m", tail.join("\n    "));
            }
            Out::Model { id, why } | Out::Routed { id, why } => eprintln!("\x1b[2mmodel {id}: {why}\x1b[0m"),
            Out::Compacted { covered, .. } => {
                eprintln!("\x1b[2mcompacted {covered} older messages into a summary to fit the context\x1b[0m")
            }
            Out::Error { message } => failed = Some(message),
            Out::Done { tokens, model, tps, .. } => {
                eprintln!(
                    "\n\x1b[2m{model} · {steps} tool steps · {tokens} tokens · {tps:.1} tok/s · chat {conv}\x1b[0m"
                )
            }
            Out::Thinking { .. } | Out::Skill(_) | Out::Recalled { .. } | Out::Stopped {} => {}
        }
    }
    println!();
    crate::agent::process::stop_all();
    match failed {
        Some(message) => bail!(message),
        None => Ok(()),
    }
}

fn one_line(s: &str) -> String {
    let line = s.lines().next().unwrap_or_default();
    match line.char_indices().nth(120) {
        Some((i, _)) => format!("{}…", &line[..i]),
        None => line.to_owned(),
    }
}
