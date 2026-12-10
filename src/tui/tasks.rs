//! `/task`: background tasks from the TUI (see [`crate::tasks`]). A new task goes to the running lair
//! server when there is one, so it outlives this TUI; otherwise it runs in this process.

use std::sync::Arc;

use tokio::sync::mpsc;

use super::BgEvent;
use super::state::{App, Block};
use super::theme::{ACCENT, DANGER, OK, WARN};
use crate::lair::Lair;
use crate::tasks::{self, Ask, Status, Task};

const USAGE: &str =
    "Usage: /task <prompt> (@machine <prompt> runs it there) · /task list · /task show|apply|discard <id>";

/// Where the TUI looks for a running server to hand tasks to.
fn server() -> String {
    std::env::var("LAIR_URL").unwrap_or_else(|_| "http://127.0.0.1:8080".into())
}

pub fn command(arg: &str, app: &mut App, lair: &Arc<Lair>, tx: &mpsc::UnboundedSender<BgEvent>) {
    let Ok(root) = tasks::root() else { return app.set_toast("lair's data folder isn't open", DANGER) };
    let (verb, rest) = arg.split_once(char::is_whitespace).map_or((arg, ""), |(v, r)| (v, r.trim()));
    let result = match verb {
        "" | "list" => {
            let all = tasks::list(&root).unwrap_or_default();
            if all.is_empty() {
                app.push_notice("◇", "no tasks yet: /task <what to do> starts one", ACCENT);
            }
            for t in &all {
                app.push_notice(icon(t.status), tasks::line(t), color(t.status));
            }
            Ok(())
        }
        "show" if !rest.is_empty() => tasks::get(&root, rest).map(|t| show(app, &root, &t)),
        "apply" if !rest.is_empty() => tasks::apply(&root, rest).map(|t| {
            app.push_notice("✓", format!("applied task {} (+{} −{})", short(&t), t.added, t.removed), OK);
        }),
        "discard" if !rest.is_empty() => {
            tasks::discard(&root, rest).map(|t| app.push_notice("✕", format!("discarded task {}", short(&t)), WARN))
        }
        "show" | "apply" | "discard" => return app.set_toast(USAGE, WARN),
        _ => return start(arg, app, lair, tx),
    };
    if let Err(e) = result {
        app.push_notice("✕", format!("{e:#}"), DANGER);
    }
}

fn start(prompt: &str, app: &mut App, lair: &Arc<Lair>, tx: &mpsc::UnboundedSender<BgEvent>) {
    let (machine, prompt) = tasks::target(prompt);
    let ask = Ask {
        prompt,
        folder: Some(lair.workspace.clone()),
        machine,
        model: Some(app.model.clone()),
        effort: Some(app.effort),
        system: app.system.clone(),
    };
    app.set_toast("starting the task…", ACCENT);
    let (lair, tx) = (lair.clone(), tx.clone());
    tokio::spawn(async move {
        let started = match tasks::submit(&server(), &ask).await {
            Ok(Some(t)) => Ok((t, false)),
            Ok(None) => tasks::root().and_then(|root| tasks::start(&lair, &root, ask)).map(|t| (t, true)),
            Err(e) => Err(e),
        };
        let _ = tx.send(BgEvent::TaskStarted(started.map_err(|e| format!("{e:#}"))));
    });
}

pub fn started(result: Result<(Task, bool), String>, app: &mut App) {
    match result {
        Ok((t, here)) => {
            let at = t.machine.as_deref().map(|m| format!(" on {m}")).unwrap_or_default();
            let whose = if here {
                "in this TUI, which must stay open until it finishes (a running `lair serve` keeps tasks going)"
            } else {
                "on the lair server"
            };
            let text = format!("task {} runs{at} {whose} · /task show {0} follows it", short(&t));
            app.push_notice("◐", text, ACCENT);
        }
        Err(e) => app.push_notice("✕", format!("the task didn't start: {e}"), DANGER),
    }
}

fn show(app: &mut App, root: &std::path::Path, t: &Task) {
    app.push_notice(icon(t.status), tasks::line(t), color(t.status));
    for line in tasks::tail(root, &t.id, tasks::TAIL) {
        app.push_notice("·", line, ACCENT);
    }
    if let Some(e) = &t.error {
        app.push_notice("✕", e.clone(), DANGER);
    }
    let patch = String::from_utf8_lossy(&tasks::patch(root, &t.id)).into_owned();
    let mut content = t.answer.trim().to_owned();
    if !patch.is_empty() {
        content.push_str(&format!(
            "\n\n```diff\n{patch}```\n\n/task apply {0} applies it · /task discard {0} drops it",
            short(t)
        ));
    }
    if !content.trim().is_empty() {
        app.push_block(Block::Assistant {
            thinking: String::new(),
            think_elapsed: None,
            content,
            streaming: false,
            stats: None,
        });
    }
}

fn short(t: &Task) -> &str {
    &t.id[..8.min(t.id.len())]
}

fn icon(s: Status) -> &'static str {
    match s {
        Status::Running => "◐",
        Status::Done => "✓",
        Status::Applied => "★",
        Status::Failed | Status::Interrupted => "✕",
    }
}

fn color(s: Status) -> ratatui::style::Color {
    match s {
        Status::Running => ACCENT,
        Status::Done | Status::Applied => OK,
        Status::Failed | Status::Interrupted => DANGER,
    }
}
