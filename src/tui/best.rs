//! `/best [N] <prompt>`: N agent attempts at one task, side by side on free local compute, each in a
//! throwaway git worktree, judged by the verify command. The smallest passing diff wins; nothing
//! reaches the workspace until `/best apply`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::BgEvent;
use super::state::{App, Block};
use super::theme::{ACCENT, DANGER, OK, WARN};
use crate::agent::tools;
use crate::generation::Reasoning;
use crate::lair::Lair;
use crate::store::Settings;
use crate::turn::{self, Out};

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

/// What an attempt is asked, the same for all.
struct Job {
    prompt: String,
    verify: String,
    model: String,
    effort: Reasoning,
    system: Option<String>,
    n: usize,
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
    let Ok(found) = git(&lair.workspace, &["rev-parse", "--show-toplevel", "--show-prefix"], None) else {
        app.set_toast("/best needs the workspace to be a git repository", WARN);
        return;
    };
    let found = String::from_utf8_lossy(&found).into_owned();
    let mut lines = found.lines();
    let top = PathBuf::from(lines.next().unwrap_or_default());
    let prefix = lines.next().unwrap_or_default().to_owned();

    app.push_notice(
        "⚖",
        format!(
            "best of {n}: each attempt starts from HEAD plus your uncommitted tracked changes (untracked files are \
             not copied), then `{verify}` judges it"
        ),
        ACCENT,
    );
    let id = crate::util::random_id();
    let attempts: Vec<Attempt> = (0..n)
        .map(|k| {
            app.push_notice("◌", label(k, "preparing…"), ACCENT);
            let dir = std::env::temp_dir().join(format!("lair-best-{id}-{}", k + 1));
            Attempt { dir, block: app.blocks.len() - 1, done: None }
        })
        .collect();
    let job = Arc::new(Job {
        prompt: prompt.to_owned(),
        verify,
        model: app.model.clone(),
        effort: app.effort,
        system: app.system.clone(),
        n,
    });
    let dirs = attempts.iter().map(|a| a.dir.clone()).collect();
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
    dirs: Vec<PathBuf>,
    job: Arc<Job>,
    tx: mpsc::UnboundedSender<BgEvent>,
) {
    let mut set = JoinSet::new();
    let changes = {
        let top = top.clone();
        blocking(move || git(&top, &["diff", "--binary", "HEAD"], None)).await.map(Arc::new)
    };
    for (k, dir) in dirs.into_iter().enumerate() {
        let prepared = match &changes {
            Ok(changes) => {
                let (top, dir, changes) = (top.clone(), dir.clone(), changes.clone());
                blocking(move || prepare(&top, &dir, &changes)).await
            }
            Err(e) => Err(anyhow::anyhow!("{e:#}")),
        };
        match prepared {
            Ok(base) => {
                let (lair, job, tx, ws) = (lair.clone(), job.clone(), tx.clone(), dir.join(&prefix));
                set.spawn(async move {
                    let _ = tx.send(BgEvent::Best(Event::Running(k)));
                    let done = attempt(&lair, k, dir, ws, base, &job).await.map_err(|e| format!("{e:#}"));
                    let _ = tx.send(BgEvent::Best(Event::Done(k, done)));
                });
            }
            Err(e) => drop(tx.send(BgEvent::Best(Event::Done(k, Err(format!("{e:#}")))))),
        }
    }
    while set.join_next().await.is_some() {}
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await?
}

/// A worktree at HEAD with the user's uncommitted tracked changes, committed there as the base the
/// attempt's own diff is taken from. Returns that commit.
fn prepare(top: &Path, dir: &Path, changes: &[u8]) -> Result<String> {
    git(top, &["worktree", "add", "--detach", "-q", &dir.to_string_lossy(), "HEAD"], None)?;
    if !changes.is_empty() {
        git(dir, &["apply", "-"], Some(changes)).context("copying your uncommitted changes")?;
    }
    git(dir, &["add", "-A"], None)?;
    let who = ["-c", "user.name=lair", "-c", "user.email=lair@localhost", "-c", "commit.gpgsign=false"];
    let commit = ["commit", "-q", "--no-verify", "--allow-empty", "-m", "lair /best base"];
    git(dir, &[&who[..], &commit[..]].concat(), None)?;
    Ok(String::from_utf8_lossy(&git(dir, &["rev-parse", "HEAD"], None)?).trim().to_owned())
}

/// One agent turn in the worktree, its diff, and the verify command's verdict.
async fn attempt(lair: &Arc<Lair>, k: usize, dir: PathBuf, ws: PathBuf, base: String, job: &Job) -> Result<Outcome> {
    let title = format!("/best {}/{}: {}", k + 1, job.n, job.prompt);
    let conv = lair.store.create(Settings {
        title: Some(title),
        model: Some(job.model.clone()),
        effort: Some(job.effort),
        agent: Some(true),
        ..Default::default()
    })?;
    // A throwaway worktree with nobody watching: every tool runs unasked, like `/mode auto`.
    let mcp = lair.mcp.get().await;
    for name in tools::SPECS.iter().map(|s| s.name).chain(mcp.tools().iter().map(|t| t.name.as_str())) {
        lair.approvals.allow(&conv.id, name);
    }
    let input = turn::Input {
        content: job.prompt.clone(),
        refs: Vec::new(),
        model: Some(job.model.clone()),
        effort: Some(job.effort),
        agent: Some(true),
        attachments: Vec::new(),
        system: job.system.clone(),
        plan: false,
        workspace: Some(ws.clone()),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (mut answer, mut error) = (String::new(), None);
    let read = async {
        while let Some(out) = rx.recv().await {
            match out {
                Out::Answer { text } => answer.push_str(&text),
                // What it said before a tool call isn't the final answer.
                Out::ToolCall { .. } => answer.clear(),
                Out::Error { message } => error = Some(message),
                _ => {}
            }
        }
    };
    // Same task as the reader, so aborting the run drops the turn and stops its generation.
    tokio::join!(turn::run(lair.clone(), conv.id, input, tx), read);
    if let Some(e) = error {
        bail!(e);
    }
    // The diff is taken before verifying, so build output doesn't count.
    let (patch, added, removed) = blocking(move || diff(&dir, &base)).await?;
    let verdict = tools::run_command_with(&ws, &job.verify, lair.config().sandbox()).await?;
    Ok(Outcome { passed: verdict.starts_with("[exit code 0]"), added, removed, patch, answer })
}

/// Everything the attempt changed since `base`, new files included, and its lines added and removed.
fn diff(dir: &Path, base: &str) -> Result<(Vec<u8>, usize, usize)> {
    git(dir, &["add", "-A"], None)?;
    let patch = git(dir, &["diff", "--cached", "--binary", base], None)?;
    let (added, removed) = stat(&String::from_utf8_lossy(&git(dir, &["diff", "--cached", "--numstat", base], None)?));
    Ok((patch, added, removed))
}

/// Lines added and removed in `git diff --numstat` output; binary files count as none.
fn stat(numstat: &str) -> (usize, usize) {
    numstat.lines().fold((0, 0), |(a, r), line| {
        let mut f = line.split('\t').map(|n| n.parse::<usize>().unwrap_or(0));
        (a + f.next().unwrap_or(0), r + f.next().unwrap_or(0))
    })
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
            let _ = git(&self.top, &["worktree", "remove", "--force", &a.dir.to_string_lossy()], None);
            let _ = std::fs::remove_dir_all(&a.dir);
        }
        let _ = git(&self.top, &["worktree", "prune"], None);
    }
}

fn git(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running git")?;
    if let Some(input) = stdin {
        // git reads all of a patch before writing, so this can't deadlock on a full pipe.
        child.stdin.take().expect("piped").write_all(input)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out.stdout)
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

    #[tokio::test]
    async fn an_attempt_starts_from_uncommitted_changes_and_only_its_own_diff_is_applied() {
        let root = std::env::temp_dir().join(format!("lair-best-test-{}", std::process::id()));
        let (top, dir) = (root.join("repo"), root.join("attempt"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&top).unwrap();
        let who = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
        git(&top, &["init", "-q"], None).unwrap();
        // Windows runners set autocrlf=true, which would check the worktree out with CRLF.
        git(&top, &["config", "core.autocrlf", "false"], None).unwrap();
        std::fs::write(top.join("a.txt"), "one\n").unwrap();
        git(&top, &["add", "."], None).unwrap();
        git(&top, &[&who[..], &["commit", "-qm", "init"]].concat(), None).unwrap();
        std::fs::write(top.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(top.join("untracked.txt"), "x").unwrap();

        let changes = git(&top, &["diff", "--binary", "HEAD"], None).unwrap();
        let base = prepare(&top, &dir, &changes).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\ntwo\n", "uncommitted changes come along");
        assert!(!dir.join("untracked.txt").exists(), "untracked files don't");
        std::fs::write(dir.join("a.txt"), "one\n2\n").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        let (patch, added, removed) = diff(&dir, &base).unwrap();
        assert_eq!((added, removed), (2, 1), "only the attempt's own changes count");

        git(&top, &["apply", "-"], Some(&patch)).unwrap();
        assert_eq!(std::fs::read_to_string(top.join("a.txt")).unwrap(), "one\n2\n");
        assert_eq!(std::fs::read_to_string(top.join("new.txt")).unwrap(), "new\n");
        let run = Run {
            top: top.clone(),
            attempts: vec![Attempt { dir: dir.clone(), block: 0, done: None }],
            task: tokio::spawn(async {}),
        };
        run.close();
        let listed = String::from_utf8(git(&top, &["worktree", "list"], None).unwrap()).unwrap();
        assert!(!dir.exists() && listed.lines().count() == 1, "closing removes the worktrees: {listed}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn numstat_adds_up_and_binary_files_count_as_none() {
        assert_eq!(stat("3\t1\tsrc/a.rs\n10\t0\tb.txt\n-\t-\tlogo.png\n"), (13, 1));
        assert_eq!(stat(""), (0, 0));
    }
}
