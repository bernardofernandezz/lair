//! `/best [N] <prompt>`: N agent attempts at one task, side by side on free local compute, each in a
//! throwaway git worktree, judged by the verify command. The smallest passing diff wins; nothing
//! reaches the workspace until `/best apply`.

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::BgEvent;
use super::state::{App, Block};
use super::theme::{ACCENT, DANGER, OK, WARN};
use crate::lair::Lair;
use crate::worktree::{self, Job, blocking, git};

const USAGE: &str = "Usage: /best [2-4] <prompt> · /best apply · /best discard";

/// A `/best` run the user hasn't applied or discarded yet.
pub struct Run {
    /// The real repository's top folder, where the winner is applied.
    top: PathBuf,
    attempts: Vec<Attempt>,
    /// Owns every attempt's task; aborting it stops them all.
    task: tokio::task::JoinHandle<()>,
}

struct Attempt {
    /// Its worktree.
    dir: PathBuf,
    /// Its notice in the transcript.
    block: usize,
    done: Option<Result<Outcome, String>>,
}

pub struct Outcome {
    passed: bool,
    added: usize,
    removed: usize,
    /// Binary diff from the attempt's base: what `/best apply` applies.
    patch: Vec<u8>,
    answer: String,
}

pub enum Event {
    Running(usize),
    Done(usize, Result<Outcome, String>),
}

#[derive(Debug, PartialEq)]
enum Cmd<'a> {
    Run(usize, &'a str),
    Apply,
    Discard,
}

fn parse(arg: &str) -> Result<Cmd<'_>, &'static str> {
    match arg {
        "apply" => return Ok(Cmd::Apply),
        "discard" => return Ok(Cmd::Discard),
        _ => {}
    }
    let (first, rest) = arg.split_once(char::is_whitespace).unwrap_or((arg, ""));
    let (n, prompt) = match first.parse::<usize>() {
        Ok(n) if (2..=4).contains(&n) => (n, rest.trim()),
        Ok(_) => return Err(USAGE),
        Err(_) => (3, arg),
    };
    if prompt.is_empty() { Err(USAGE) } else { Ok(Cmd::Run(n, prompt)) }
}

pub fn command(arg: &str, app: &mut App, lair: &Arc<Lair>, tx: &mpsc::UnboundedSender<BgEvent>) {
    match parse(arg) {
        Err(usage) => app.set_toast(usage, WARN),
        Ok(Cmd::Run(n, prompt)) => start(n, prompt, app, lair, tx),
        Ok(Cmd::Apply) => apply(app),
        Ok(Cmd::Discard) => match app.best.take() {
            Some(run) => {
                tokio::task::spawn_blocking(move || run.close());
                app.push_notice("✕", "dropped all /best attempts", WARN);
            }
            None => app.set_toast("No /best attempts to discard", WARN),
        },
    }
}

fn start(n: usize, prompt: &str, app: &mut App, lair: &Arc<Lair>, tx: &mpsc::UnboundedSender<BgEvent>) {
    if app.best.is_some() {
        app.set_toast("A /best run is still open: /best apply or /best discard first", WARN);
        return;
    }
    let Some(verify) = lair.config().verify.filter(|v| !v.trim().is_empty()) else {
        app.set_toast("/best needs a verify command: /verify <cmd>, or start lair with --verify <cmd>", WARN);
        return;
    };
    // The workspace may be a folder inside the repository; attempts work in the same folder of theirs.
    let Ok((top, prefix)) = worktree::locate(&lair.workspace) else {
        app.set_toast("/best needs the workspace to be a git repository", WARN);
        return;
    };

    // Other machines that take tasks share the attempts, each with its own model.
    let machines = crate::remote::machines(lair);
    let spread = if machines.is_empty() {
        String::new()
    } else {
        format!("; attempts are spread over this machine and {}", machines.join(", "))
    };
    app.push_notice(
        "⚖",
        format!(
            "best of {n}: each attempt starts from HEAD plus your uncommitted tracked changes (untracked files are \
             not copied), then `{verify}` judges it{spread}"
        ),
        ACCENT,
    );
    let id = crate::util::random_id();
    let attempts: Vec<Attempt> = (0..n)
        .map(|k| {
            let on = placement(k, &machines);
            let state = on.as_ref().map_or("preparing…".to_owned(), |m| format!("sending to {m}…"));
            app.push_notice("◌", label(k, &state), ACCENT);
            let dir = std::env::temp_dir().join(format!("lair-best-{id}-{}", k + 1));
            Attempt { dir, block: app.blocks.len() - 1, done: None }
        })
        .collect();
    let job = Arc::new(Job {
        title: format!("/best: {prompt}"),
        prompt: prompt.to_owned(),
        model: Some(app.model.clone()),
        effort: Some(app.effort),
        system: app.system.clone(),
        verify: Some(verify),
    });
    let dirs = (0..n).map(|k| (attempts[k].dir.clone(), placement(k, &machines))).collect();
    let task = tokio::spawn(run_all(lair.clone(), top.clone(), prefix, dirs, job, tx.clone()));
    app.best = Some(Run { top, attempts, task });
}

/// Prepares the worktrees one by one (git locks its admin files), then runs the attempts side by side.
/// The engine takes one generation at a time per model, so their steps interleave; their tools and
/// verify commands overlap.
async fn run_all(
    lair: Arc<Lair>,
    top: PathBuf,
    prefix: String,
    dirs: Vec<(PathBuf, Option<String>)>,
    job: Arc<Job>,
    tx: mpsc::UnboundedSender<BgEvent>,
) {
    let mut set = JoinSet::new();
    let changes = {
        let top = top.clone();
        blocking(move || worktree::changes(&top)).await.map(Arc::new)
    };
    for (k, (dir, on)) in dirs.into_iter().enumerate() {
        if let Some(machine) = on {
            let (lair, job, tx, top, prefix) = (lair.clone(), job.clone(), tx.clone(), top.clone(), prefix.clone());
            set.spawn(async move {
                let _ = tx.send(BgEvent::Best(Event::Running(k)));
                let done = crate::remote::run(&lair, &machine, &top, &prefix, &job, drop).await;
                let done = done.map(Outcome::from).map_err(|e| format!("{e:#}"));
                let _ = tx.send(BgEvent::Best(Event::Done(k, done)));
            });
            continue;
        }
        let prepared = match &changes {
            Ok(changes) => {
                let (top, dir, changes) = (top.clone(), dir.clone(), changes.clone());
                blocking(move || worktree::prepare(&top, &dir, &changes)).await
            }
            Err(e) => Err(anyhow::anyhow!("{e:#}")),
        };
        match prepared {
            Ok(base) => {
                let (lair, job, tx, ws) = (lair.clone(), job.clone(), tx.clone(), dir.join(&prefix));
                set.spawn(async move {
                    let _ = tx.send(BgEvent::Best(Event::Running(k)));
                    let job = Job { title: format!("/best {}: {}", k + 1, job.prompt), ..(*job).clone() };
                    let done = worktree::run(&lair, dir, ws, base, &job, drop).await;
                    let done = done.map(Outcome::from).map_err(|e| format!("{e:#}"));
                    let _ = tx.send(BgEvent::Best(Event::Done(k, done)));
                });
            }
            Err(e) => drop(tx.send(BgEvent::Best(Event::Done(k, Err(format!("{e:#}")))))),
        }
    }
    while set.join_next().await.is_some() {}
}

impl From<worktree::Done> for Outcome {
    fn from(d: worktree::Done) -> Self {
        Outcome { passed: d.passed == Some(true), added: d.added, removed: d.removed, patch: d.patch, answer: d.answer }
    }
}

/// The passing attempt with the smallest diff, the earliest on a tie. One that changed nothing
/// doesn't count: the verify command passing on the base proves nothing about the task.
fn winner(outcomes: &[Option<&Outcome>]) -> Option<usize> {
    outcomes
        .iter()
        .enumerate()
        .filter_map(|(i, o)| o.filter(|o| o.passed && !o.patch.is_empty()).map(|o| (i, o.added + o.removed)))
        .min_by_key(|&(_, size)| size)
        .map(|(i, _)| i)
}

fn outcomes(run: &Run) -> Vec<Option<&Outcome>> {
    run.attempts.iter().map(|a| a.done.as_ref().and_then(|d| d.as_ref().ok())).collect()
}

/// Where attempt `k` runs: in turn this machine and each of `machines`; `None` is this one.
fn placement(k: usize, machines: &[String]) -> Option<String> {
    (k % (machines.len() + 1)).checked_sub(1).map(|i| machines[i].clone())
}

fn label(k: usize, state: &str) -> String {
    format!("attempt {} · {state}", k + 1)
}

/// Rewrites attempt `k`'s notice, or adds a new one if the transcript was cleared since.
fn show(app: &mut App, k: usize, icon: &'static str, state: &str, accent: ratatui::style::Color) {
    let Some(run) = app.best.as_mut() else { return };
    let text = label(k, state);
    let prefix = label(k, "");
    let at = run.attempts[k].block;
    match app.blocks.get_mut(at) {
        Some(b) if matches!(&b.block, Block::Notice { text: t, .. } if t.starts_with(&prefix)) => {
            b.block = Block::Notice { icon, text, accent };
            b.invalidate();
            app.dirty = true;
        }
        _ => {
            run.attempts[k].block = app.blocks.len();
            app.push_notice(icon, text, accent);
        }
    }
}

pub fn handle(ev: Event, app: &mut App) {
    if app.best.is_none() {
        return; // discarded while it ran
    }
    let (k, done) = match ev {
        Event::Running(k) => return show(app, k, "◐", "running…", ACCENT),
        Event::Done(k, done) => (k, done),
    };
    match &done {
        Ok(o) if o.passed => show(app, k, "✓", &format!("passed · +{} −{}", o.added, o.removed), OK),
        Ok(o) => show(app, k, "✕", &format!("failed verify · +{} −{}", o.added, o.removed), DANGER),
        Err(e) => show(app, k, "✕", &format!("error: {e}"), DANGER),
    }
    let Some(run) = app.best.as_mut() else { return };
    run.attempts[k].done = Some(done);
    if run.attempts.iter().any(|a| a.done.is_none()) {
        return;
    }
    let all = outcomes(run);
    let Some(w) = winner(&all) else {
        app.push_notice("✕", "no attempt passed verify with changes — /best discard to drop all", DANGER);
        return;
    };
    let o = all[w].expect("the winner has an outcome");
    let (text, answer) = (
        format!(
            "attempt {} passed, +{} −{} — /best apply to keep it, /best discard to drop all",
            w + 1,
            o.added,
            o.removed
        ),
        o.answer.trim().to_owned(),
    );
    app.push_notice("★", text, OK);
    if !answer.is_empty() {
        app.push_block(Block::Assistant {
            thinking: String::new(),
            think_elapsed: None,
            content: answer,
            streaming: false,
            stats: None,
        });
    }
}

fn apply(app: &mut App) {
    let Some(run) = &app.best else {
        return app.set_toast("No /best attempts to apply", WARN);
    };
    if run.attempts.iter().any(|a| a.done.is_none()) {
        return app.set_toast("Attempts are still running: wait, or /best discard", WARN);
    }
    let all = outcomes(run);
    let Some(w) = winner(&all) else {
        return app.set_toast("No attempt passed: /best discard to drop them", WARN);
    };
    let patch = &all[w].expect("the winner has an outcome").patch;
    // Plainly first; a 3-way merge when the workspace moved on since the attempts started.
    let (icon, text, accent) = match git(&run.top, &["apply", "-"], Some(patch)) {
        Ok(_) => ("✓", format!("applied attempt {}", w + 1), OK),
        Err(_) => match git(&run.top, &["apply", "--3way", "-"], Some(patch)) {
            Ok(_) => ("✓", format!("applied attempt {} with a 3-way merge", w + 1), OK),
            Err(e) if e.to_string().contains("with conflicts") => {
                ("!", format!("applied attempt {} with conflicts; resolve the markers: {e:#}", w + 1), WARN)
            }
            Err(e) => {
                let text = format!(
                    "could not apply attempt {}: {e:#} — fix it and /best apply again, or /best discard",
                    w + 1
                );
                return app.push_notice("✕", text, DANGER);
            }
        },
    };
    if let Some(run) = app.best.take() {
        tokio::task::spawn_blocking(move || run.close());
    }
    app.push_notice(icon, text, accent);
}

impl Run {
    /// Stops the attempts and removes their worktrees; blocks on git.
    pub fn close(self) {
        self.task.abort();
        for a in &self.attempts {
            worktree::remove(&self.top, &a.dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(passed: bool, added: usize, removed: usize) -> Outcome {
        Outcome { passed, added, removed, patch: b"diff".to_vec(), answer: String::new() }
    }

    #[test]
    fn arguments_pick_the_count_or_default_to_three() {
        assert_eq!(parse("fix the bug"), Ok(Cmd::Run(3, "fix the bug")));
        assert_eq!(parse("2 fix  it"), Ok(Cmd::Run(2, "fix  it")));
        assert_eq!(parse("apply"), Ok(Cmd::Apply));
        assert_eq!(parse("discard"), Ok(Cmd::Discard));
        assert_eq!(parse("apply the fix"), Ok(Cmd::Run(3, "apply the fix")));
        for bad in ["", "4", "5 fix it", "1 fix it"] {
            assert_eq!(parse(bad), Err(USAGE), "{bad:?}");
        }
    }

    #[test]
    fn the_smallest_passing_change_wins() {
        let (a, b, c, d) = (outcome(true, 10, 5), outcome(false, 1, 0), outcome(true, 3, 2), outcome(true, 4, 1));
        assert_eq!(winner(&[Some(&a), Some(&b), None, Some(&c), Some(&d)]), Some(3), "failed and errored don't count");
        assert_eq!(winner(&[Some(&b), None]), None);
        let nothing = Outcome { patch: Vec::new(), ..outcome(true, 0, 0) };
        assert_eq!(winner(&[Some(&nothing), Some(&a)]), Some(1), "changing nothing proves nothing");
    }

    #[test]
    fn attempts_take_turns_between_this_machine_and_the_others() {
        let machines = ["desk".to_owned(), "doom".to_owned()];
        let at: Vec<_> = (0..4).map(|k| placement(k, &machines)).collect();
        assert_eq!(at, [None, Some("desk".into()), Some("doom".into()), None]);
        assert!((0..3).all(|k| placement(k, &[]).is_none()), "alone, all run here");
    }

    #[tokio::test]
    async fn closing_a_run_removes_its_worktrees() {
        let top = worktree::tests::repo("best");
        let dir = top.with_extension("attempt");
        worktree::prepare(&top, &dir, b"").unwrap();
        let run = Run {
            top: top.clone(),
            attempts: vec![Attempt { dir: dir.clone(), block: 0, done: None }],
            task: tokio::spawn(async {}),
        };
        run.close();
        let listed = String::from_utf8(git(&top, &["worktree", "list"], None).unwrap()).unwrap();
        assert!(!dir.exists() && listed.lines().count() == 1, "closing removes the worktrees: {listed}");
        let _ = std::fs::remove_dir_all(&top);
    }
}
