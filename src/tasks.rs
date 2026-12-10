//! Background tasks: one agent task run unattended in its own git worktree (or on another machine, see
//! [`crate::remote`]) while the user keeps working, then reviewed as a diff and applied or discarded.
//!
//! A task runs in the process that started it: the running server when there is one (the TUI and
//! `lair task` hand it new tasks over HTTP), else the TUI or `lair task` itself. Every process reads the
//! same record of them at `<data>/tasks/<id>/`: `task.json`, a `log` of its steps, and the `patch` it
//! left. A running task holds a lock on its `lock` file, so a task whose process died shows as
//! interrupted instead of running for ever.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::lair::Lair;
use crate::worktree::{self, Job};

/// Lines of a task's log shown as its live tail.
pub const TAIL: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    /// Finished, with a patch to review (maybe empty).
    Done,
    Failed,
    Applied,
    /// Its process stopped before it finished.
    Interrupted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub prompt: String,
    pub status: Status,
    /// The checkout the result is applied to.
    pub top: PathBuf,
    /// The machine it runs on; `None` is this one.
    #[serde(default)]
    pub machine: Option<String>,
    /// Seconds since the epoch.
    pub created: u64,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub removed: usize,
    #[serde(default)]
    pub answer: String,
    #[serde(default)]
    pub error: Option<String>,
}

/// Where this process keeps tasks: `<data>/tasks`.
pub fn root() -> Result<PathBuf> {
    Ok(crate::import::data().context("lair's data folder isn't open")?.join("tasks"))
}

/// What a task is asked to do, and where.
pub struct Ask {
    pub prompt: String,
    /// The folder it works on (a git checkout, or a folder inside one); `None` is the workspace.
    pub folder: Option<PathBuf>,
    /// `None` runs it here; else the name of another machine that accepts tasks.
    pub machine: Option<String>,
    pub model: Option<String>,
    pub effort: Option<crate::generation::Reasoning>,
    pub system: Option<String>,
}

/// Splits a leading `@machine` off a prompt: `@desk fix the build` runs on desk.
pub fn target(prompt: &str) -> (Option<String>, String) {
    match prompt.trim().strip_prefix('@').and_then(|rest| rest.split_once(char::is_whitespace)) {
        Some((machine, rest)) if !machine.is_empty() => (Some(machine.to_owned()), rest.trim().to_owned()),
        _ => (None, prompt.trim().to_owned()),
    }
}

/// Starts a task on this process's runtime and returns it as recorded. The task keeps running after
/// this returns; its record says when it is done.
pub fn start(lair: &Arc<Lair>, root: &Path, ask: Ask) -> Result<Task> {
    if ask.prompt.trim().is_empty() {
        bail!("a task needs a prompt: what should it do?");
    }
    let (top, prefix) = worktree::locate(ask.folder.as_deref().unwrap_or(&lair.workspace))?;
    if let Some(m) = &ask.machine {
        crate::remote::check_target(lair, m)?;
    }
    let id = crate::util::random_id();
    let folder = root.join(&id);
    std::fs::create_dir_all(&folder)?;
    // Held while the task runs: other processes see a free lock as a task whose process died.
    let lock = File::create(folder.join("lock"))?;
    lock.lock()?;
    let task = Task {
        id,
        prompt: ask.prompt,
        status: Status::Running,
        top,
        machine: ask.machine,
        created: crate::server::now(),
        added: 0,
        removed: 0,
        answer: String::new(),
        error: None,
    };
    save(&folder, &task)?;
    let job = Job {
        title: format!("task: {}", task.prompt),
        prompt: task.prompt.clone(),
        model: ask.model,
        effort: ask.effort,
        system: ask.system,
        verify: None,
    };
    let (lair, mut t) = (lair.clone(), task.clone());
    tokio::spawn(async move {
        let log = folder.join("log");
        let progress = move |line: String| append(&log, &line);
        let done = match &t.machine {
            Some(m) => crate::remote::run(&lair, m, &t.top, &prefix, &job, progress).await,
            None => local(&lair, &t, &prefix, &job, progress).await,
        };
        match done {
            Ok(done) => {
                if let Err(e) = std::fs::write(folder.join("patch"), &done.patch) {
                    t.error = Some(format!("saving its changes failed: {e}"));
                }
                (t.status, t.added, t.removed, t.answer) = (
                    if t.error.is_some() { Status::Failed } else { Status::Done },
                    done.added,
                    done.removed,
                    done.answer,
                );
            }
            Err(e) => (t.status, t.error) = (Status::Failed, Some(format!("{e:#}"))),
        }
        if let Err(e) = save(&folder, &t) {
            eprintln!("saving task {} failed: {e:#}", t.id);
        }
        drop(lock);
        notify(&t);
    });
    Ok(task)
}

/// Runs the task in a worktree of its checkout, removed again once its patch is taken.
async fn local(
    lair: &Arc<Lair>,
    t: &Task,
    prefix: &str,
    job: &Job,
    progress: impl FnMut(String) + Send,
) -> Result<worktree::Done> {
    let dir = std::env::temp_dir().join(format!("lair-task-{}", t.id));
    let (top, d) = (t.top.clone(), dir.clone());
    let base = worktree::blocking(move || Ok((worktree::changes(&top)?, top)))
        .await
        .and_then(|(changes, top)| worktree::prepare(&top, &d, &changes));
    let done = match base {
        Ok(base) => worktree::run(lair, dir.clone(), dir.join(prefix), base, job, progress).await,
        Err(e) => Err(e),
    };
    let (top, d) = (t.top.clone(), dir);
    let _ = worktree::blocking(move || {
        worktree::remove(&top, &d);
        Ok(())
    })
    .await;
    done
}

fn save(folder: &Path, task: &Task) -> Result<()> {
    // Written whole, then renamed over the old one, so a reader never sees half of it.
    let tmp = folder.join("task.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(task)?)?;
    std::fs::rename(&tmp, folder.join("task.json"))?;
    Ok(())
}

fn append(log: &Path, line: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(f, "{line}");
    }
}

/// The task with this id (or unique id prefix), as recorded.
pub fn get(root: &Path, id: &str) -> Result<Task> {
    let mut found = list(root)?.into_iter().filter(|t| t.id.starts_with(id));
    match (found.next(), found.next()) {
        (Some(t), None) if !id.is_empty() => Ok(t),
        (Some(_), Some(_)) => bail!("more than one task starts with {id}; give more of its id"),
        _ => bail!("no task {id}: `lair task list` shows them"),
    }
}

/// Every task, newest first.
pub fn list(root: &Path) -> Result<Vec<Task>> {
    let Ok(entries) = std::fs::read_dir(root) else { return Ok(Vec::new()) };
    let mut all: Vec<Task> = entries
        .flatten()
        .filter_map(|e| {
            let mut t: Task = serde_json::from_slice(&std::fs::read(e.path().join("task.json")).ok()?).ok()?;
            if t.status == Status::Running && !held(&e.path()) {
                t.status = Status::Interrupted;
            }
            Some(t)
        })
        .collect();
    all.sort_by(|a, b| b.created.cmp(&a.created).then_with(|| a.id.cmp(&b.id)));
    Ok(all)
}

/// Whether the process running the task in `folder` still holds its lock.
fn held(folder: &Path) -> bool {
    match File::open(folder.join("lock")) {
        Ok(f) => matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        Err(_) => false,
    }
}

/// The last `n` lines of the task's log.
pub fn tail(root: &Path, id: &str, n: usize) -> Vec<String> {
    let log = std::fs::read_to_string(root.join(id).join("log")).unwrap_or_default();
    let lines: Vec<&str> = log.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|l| (*l).to_owned()).collect()
}

/// The task's changes, as a unified diff.
pub fn patch(root: &Path, id: &str) -> Vec<u8> {
    std::fs::read(root.join(id).join("patch")).unwrap_or_default()
}

/// Applies a finished task's changes to its checkout; refuses, changing nothing, when they clash with
/// what the checkout holds now.
pub fn apply(root: &Path, id: &str) -> Result<Task> {
    let mut t = get(root, id)?;
    if t.status != Status::Done {
        bail!("task {} is {}: only a finished task can be applied", t.id, word(t.status));
    }
    worktree::apply_clean(&t.top, &patch(root, &t.id))?;
    t.status = Status::Applied;
    save(&root.join(&t.id), &t)?;
    Ok(t)
}

/// Forgets a task and its changes. A running one can't be: it is still writing them.
pub fn discard(root: &Path, id: &str) -> Result<Task> {
    let t = get(root, id)?;
    if t.status == Status::Running {
        bail!("task {} is still running; discard it once it finishes", t.id);
    }
    std::fs::remove_dir_all(root.join(&t.id))?;
    Ok(t)
}

pub fn word(s: Status) -> &'static str {
    match s {
        Status::Running => "running",
        Status::Done => "done",
        Status::Failed => "failed",
        Status::Applied => "applied",
        Status::Interrupted => "interrupted",
    }
}

/// One line about a task, for lists.
pub fn line(t: &Task) -> String {
    let short: String = t.prompt.chars().take(60).collect();
    let at = t.machine.as_deref().map(|m| format!(" @{m}")).unwrap_or_default();
    let size = if t.status == Status::Done { format!(" +{} −{}", t.added, t.removed) } else { String::new() };
    format!("{}  {:<11}{size}{at}  {short}", &t.id[..8.min(t.id.len())], word(t.status))
}

/// Hands a task to the lair server running at `server`, which keeps it going after this process ends.
/// `None` when no server answers there, so the caller runs it itself.
pub async fn submit(server: &str, ask: &Ask) -> Result<Option<Task>> {
    let mut req = reqwest::Client::new().post(format!("{}/lair/v1/tasks", server.trim_end_matches('/'))).json(
        &serde_json::json!({ "prompt": prompt_of(ask), "folder": ask.folder, "model": ask.model, "effort": ask.effort }),
    );
    if let Ok(token) = std::env::var("LAIR_TOKEN") {
        req = req.bearer_auth(token);
    }
    match req.timeout(std::time::Duration::from_secs(30)).send().await {
        Err(e) if e.is_connect() => Ok(None),
        Err(e) => Err(e).context("asking the lair server to run the task"),
        Ok(r) if r.status().is_success() => Ok(Some(r.json().await?)),
        Ok(r) => {
            let why: serde_json::Value = r.json().await.unwrap_or_default();
            bail!("{}", why["error"]["message"].as_str().unwrap_or("the lair server refused the task"))
        }
    }
}

/// The prompt as the user wrote it, `@machine` included, for a server that splits it again.
fn prompt_of(ask: &Ask) -> String {
    match &ask.machine {
        Some(m) => format!("@{m} {}", ask.prompt),
        None => ask.prompt.clone(),
    }
}

/// `lair task …`: lists, shows, applies and discards tasks from their records, and hands a new one to
/// the running server. Returns the prompt when no server runs, for the caller to run it here.
pub async fn cli(args: &[String], server: &str) -> Result<Option<String>> {
    let root = root()?;
    let id = || args.get(1).map(String::as_str).context("which task? give its id (`lair task list` shows them)");
    match args.first().map(String::as_str) {
        None | Some("list") => {
            let all = list(&root)?;
            if all.is_empty() {
                println!("no tasks yet: `lair task \"<what to do>\"` starts one");
            }
            all.iter().for_each(|t| println!("{}", line(t)));
        }
        Some("show") => {
            let t = get(&root, id()?)?;
            println!("{}\n", line(&t));
            tail(&root, &t.id, TAIL).iter().for_each(|l| println!("  {l}"));
            if let Some(e) = &t.error {
                println!("\nerror: {e}");
            }
            if !t.answer.trim().is_empty() {
                println!("\n{}", t.answer.trim());
            }
            let patch = patch(&root, &t.id);
            if !patch.is_empty() {
                println!("\n{}", String::from_utf8_lossy(&patch));
                println!(
                    "`lair task apply {0}` applies it, `lair task discard {0}` drops it",
                    &t.id[..8.min(t.id.len())]
                );
            }
        }
        Some("apply") => {
            let t = apply(&root, id()?)?;
            println!("applied task {} to {} (+{} −{})", t.id, t.top.display(), t.added, t.removed);
        }
        Some("discard") => println!("discarded task {}", discard(&root, id()?)?.id),
        Some(_) => {
            let (machine, prompt) = target(&args.join(" "));
            let folder = Some(std::env::current_dir()?);
            let ask = Ask { prompt, folder, machine, model: None, effort: None, system: None };
            let Some(t) = submit(server, &ask).await? else { return Ok(Some(prompt_of(&ask))) };
            println!("started task {} on the lair server; `lair task show {}` follows it", t.id, &t.id[..8]);
        }
    }
    Ok(None)
}

/// Runs a task in this process (no server was running) and waits for it, printing its steps.
pub async fn run_here(lair: &Arc<Lair>, model: String, prompt: &str) -> Result<()> {
    let root = root()?;
    let (machine, prompt) = target(prompt);
    let ask = Ask { prompt, folder: None, machine, model: Some(model), effort: None, system: None };
    let t = start(lair, &root, ask)?;
    eprintln!("no lair server running, so the task runs here: keep this open until it finishes");
    let mut shown = 0;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let lines = tail(&root, &t.id, usize::MAX);
        lines[shown.min(lines.len())..].iter().for_each(|l| eprintln!("  {l}"));
        shown = lines.len();
        let now = get(&root, &t.id)?;
        if now.status != Status::Running {
            println!("{}", line(&now));
            if let Some(e) = &now.error {
                bail!("{e}");
            }
            println!("`lair task show {0}` shows the diff, `lair task apply {0}` applies it", &t.id[..8]);
            return Ok(());
        }
    }
}

/// Tells the desktop that a task finished; on a machine without one nothing happens.
fn notify(t: &Task) {
    if cfg!(test) {
        return; // no pop-ups on the desktop of whoever runs the tests
    }
    let title = match t.status {
        Status::Done => format!("lair: task done (+{} −{})", t.added, t.removed),
        _ => "lair: task failed".to_owned(),
    };
    let body: String = t.prompt.chars().take(120).collect();
    let (program, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        (
            "osascript",
            &[
                "-e",
                r#"display notification (system attribute "LAIR_BODY") with title (system attribute "LAIR_TITLE")"#,
            ],
        )
    } else if cfg!(windows) {
        ("powershell", &["-NoProfile", "-Command", WINDOWS_TOAST])
    } else {
        ("notify-send", &["--app-name=lair", "--", &title, &body])
    };
    // The text goes in the environment, so nothing in a prompt can break out of a script's quoting.
    let _ = std::process::Command::new(program)
        .args(args)
        .env("LAIR_TITLE", &title)
        .env("LAIR_BODY", &body)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

// Unverified on a real Windows machine: the WinRT toast API as PowerShell 5 reaches it.
const WINDOWS_TOAST: &str = "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, \
ContentType = WindowsRuntime] > $null; $t = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent(\
[Windows.UI.Notifications.ToastTemplateType]::ToastText02); $x = $t.GetElementsByTagName('text'); \
$x.Item(0).AppendChild($t.CreateTextNode($env:LAIR_TITLE)) > $null; \
$x.Item(1).AppendChild($t.CreateTextNode($env:LAIR_BODY)) > $null; \
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('lair').Show(\
[Windows.UI.Notifications.ToastNotification]::new($t))";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_machine_picks_where_it_runs() {
        assert_eq!(target("@desk fix the build"), (Some("desk".into()), "fix the build".into()));
        assert_eq!(target("  fix @desk  "), (None, "fix @desk".into()));
        assert_eq!(target("@desk"), (None, "@desk".into()), "a machine alone is no task");
    }

    #[test]
    fn records_list_newest_first_and_a_dead_runner_shows_as_interrupted() {
        let root = std::env::temp_dir().join(format!("lair-tasks-{}", crate::util::random_id()));
        let task = |id: &str, created, status| Task {
            id: id.into(),
            prompt: format!("do {id}"),
            status,
            top: root.clone(),
            machine: None,
            created,
            added: 1,
            removed: 0,
            answer: String::new(),
            error: None,
        };
        for t in [task("aaa1", 1, Status::Done), task("bbb2", 2, Status::Running), task("ccc3", 3, Status::Running)] {
            std::fs::create_dir_all(root.join(&t.id)).unwrap();
            save(&root.join(&t.id), &t).unwrap();
        }
        let live = File::create(root.join("ccc3").join("lock")).unwrap();
        live.lock().unwrap();
        let all = list(&root).unwrap();
        let seen: Vec<_> = all.iter().map(|t| (t.id.as_str(), t.status)).collect();
        assert_eq!(seen, [("ccc3", Status::Running), ("bbb2", Status::Interrupted), ("aaa1", Status::Done)]);
        assert_eq!(get(&root, "bb").unwrap().id, "bbb2");
        assert!(get(&root, "zzz").is_err() && get(&root, "").is_err());
        assert!(discard(&root, "ccc3").is_err(), "a running task stays");
        assert!(apply(&root, "bbb2").unwrap_err().to_string().contains("interrupted"));
        drop(live);
        // A process another test forks at that moment shares the lock until it execs: give it a moment.
        let gone = (0..100).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(10));
            get(&root, "ccc3").unwrap().status == Status::Interrupted
        });
        assert!(gone, "the lock went with its holder");
        discard(&root, "bbb2").unwrap();
        assert_eq!(list(&root).unwrap().len(), 2);
        append(&root.join("aaa1").join("log"), "one");
        append(&root.join("aaa1").join("log"), "two");
        assert_eq!(tail(&root, "aaa1", 1), ["two"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_finished_task_applies_once_and_refuses_on_a_clash() {
        let top = worktree::tests::repo("task");
        let root = top.with_extension("tasks");
        let dir = top.with_extension("wt");
        let base = worktree::prepare(&top, &dir, b"").unwrap();
        std::fs::write(dir.join("a.txt"), "one\ntask\n").unwrap();
        let (patch, ..) = worktree::diff(&dir, &base).unwrap();
        worktree::remove(&top, &dir);
        let t = Task {
            id: "t1".into(),
            prompt: "p".into(),
            status: Status::Done,
            top: top.clone(),
            machine: None,
            created: 0,
            added: 1,
            removed: 0,
            answer: String::new(),
            error: None,
        };
        std::fs::create_dir_all(root.join("t1")).unwrap();
        save(&root.join("t1"), &t).unwrap();
        std::fs::write(root.join("t1").join("patch"), &patch).unwrap();
        std::fs::write(top.join("a.txt"), "changed meanwhile\n").unwrap();
        let clash = apply(&root, "t1").unwrap_err().to_string();
        assert!(clash.contains("nothing was changed"), "{clash}");
        assert_eq!(std::fs::read_to_string(top.join("a.txt")).unwrap(), "changed meanwhile\n");
        std::fs::write(top.join("a.txt"), "one\n").unwrap();
        assert_eq!(apply(&root, "t1").unwrap().status, Status::Applied);
        assert_eq!(std::fs::read_to_string(top.join("a.txt")).unwrap(), "one\ntask\n");
        assert!(apply(&root, "t1").is_err(), "applied once");
        for d in [&top, &root] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
