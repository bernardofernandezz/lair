//! Unattended agent turns in throwaway git worktrees, shared by `/best`, background tasks and the tasks
//! other machines send this one (see [`crate::remote`]). A worktree starts from HEAD plus the user's
//! uncommitted tracked changes, committed there as its base; what the agent changed since is a binary
//! patch that nothing applies to the real checkout until the user says so.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc;

use crate::agent::{process, tools};
use crate::generation::Reasoning;
use crate::lair::Lair;
use crate::store::Settings;
use crate::turn::{self, Out};

/// What an unattended turn is asked.
#[derive(Clone)]
pub struct Job {
    /// The conversation's title, where the user finds it later.
    pub title: String,
    pub prompt: String,
    /// `None` lets this node pick (`auto`).
    pub model: Option<String>,
    pub effort: Option<Reasoning>,
    pub system: Option<String>,
    /// Judges the result afterwards (`/best`); `None` for tasks.
    pub verify: Option<String>,
}

/// What an unattended turn left.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    /// Binary diff from the base, new files included.
    pub patch: Vec<u8>,
    pub added: usize,
    pub removed: usize,
    pub answer: String,
    /// Whether the job's verify command passed; `None` without one.
    pub passed: Option<bool>,
}

/// The repository's top folder holding `workspace`, and the workspace's path inside it (`""` or `"sub/"`).
pub fn locate(workspace: &Path) -> Result<(PathBuf, String)> {
    let found = git(workspace, &["rev-parse", "--show-toplevel", "--show-prefix"], None)
        .context("the workspace needs to be a git repository")?;
    let found = String::from_utf8_lossy(&found).into_owned();
    let mut lines = found.lines();
    let top = PathBuf::from(lines.next().unwrap_or_default());
    Ok((top, lines.next().unwrap_or_default().to_owned()))
}

/// The user's uncommitted changes to tracked files, as a patch over HEAD (untracked files stay out).
pub fn changes(top: &Path) -> Result<Vec<u8>> {
    git(top, &["diff", "--binary", "HEAD"], None)
}

/// A worktree of `top` at `dir`, at HEAD with `changes` applied and committed as its base. Returns that commit.
pub fn prepare(top: &Path, dir: &Path, changes: &[u8]) -> Result<String> {
    git(top, &["worktree", "add", "--detach", "-q", &dir.to_string_lossy(), "HEAD"], None)?;
    base(dir, changes)
}

/// Commits `changes` over the checkout at `dir` as the base the agent's own diff is taken from.
fn base(dir: &Path, changes: &[u8]) -> Result<String> {
    if !changes.is_empty() {
        git(dir, &["apply", "-"], Some(changes)).context("copying your uncommitted changes")?;
    }
    git(dir, &["add", "-A"], None)?;
    let commit = ["commit", "-q", "--no-verify", "--allow-empty", "-m", "lair base"];
    git(dir, &[&WHO[..], &commit[..]].concat(), None)?;
    Ok(String::from_utf8_lossy(&git(dir, &["rev-parse", "HEAD"], None)?).trim().to_owned())
}

/// Commits are made as lair, unsigned, whatever the user's git config says.
const WHO: [&str; 6] = ["-c", "user.name=lair", "-c", "user.email=lair@localhost", "-c", "commit.gpgsign=false"];

/// HEAD's files, without its history, as a git bundle: what another machine needs to start from the
/// same tree, and no more of the repository than that.
pub fn bundle(top: &Path) -> Result<Vec<u8>> {
    let commit = git(top, &[&WHO[..], &["commit-tree", "HEAD^{tree}", "-m", "lair snapshot"]].concat(), None)?;
    let commit = String::from_utf8_lossy(&commit).trim().to_owned();
    // A bundle carries refs; this one exists only while the bundle is written.
    let refname = format!("refs/lair/snapshot-{}", crate::util::random_id());
    git(top, &["update-ref", &refname, &commit], None)?;
    let file = std::env::temp_dir().join(format!("lair-bundle-{}", crate::util::random_id()));
    let made = git(top, &["bundle", "create", "-q", &file.to_string_lossy(), &refname], None);
    let _ = git(top, &["update-ref", "-d", &refname], None);
    let read = made.and_then(|_| Ok(std::fs::read(&file)?));
    let _ = std::fs::remove_file(&file);
    read
}

/// A fresh repository at `dir` with the snapshot in `bundle` checked out and `changes` committed over
/// it as the base. Returns that commit.
pub fn unbundle(dir: &Path, bundle: &[u8], changes: &[u8]) -> Result<String> {
    std::fs::create_dir_all(dir)?;
    let file = dir.with_extension("bundle");
    std::fs::write(&file, bundle)?;
    let fetched = (|| {
        git(dir, &["init", "-q"], None)?;
        // Windows runners set autocrlf=true, which would rewrite every line the patch touches.
        git(dir, &["config", "core.autocrlf", "false"], None)?;
        git(dir, &["fetch", "-q", &file.to_string_lossy(), "refs/lair/*:refs/lair/*"], None)
            .context("reading the bundle")?;
        let refs = String::from_utf8_lossy(&git(dir, &["for-each-ref", "--format=%(refname)", "refs/lair/"], None)?)
            .into_owned();
        let snapshot = refs.lines().next().context("the bundle holds no snapshot")?.to_owned();
        git(dir, &["checkout", "-q", "--detach", &snapshot], None)
    })();
    let _ = std::fs::remove_file(&file);
    fetched?;
    base(dir, changes)
}

/// Everything changed at `dir` since `base`, new files included, and its lines added and removed.
pub fn diff(dir: &Path, base: &str) -> Result<(Vec<u8>, usize, usize)> {
    git(dir, &["add", "-A"], None)?;
    let patch = git(dir, &["diff", "--cached", "--binary", base], None)?;
    let (added, removed) = stat(&String::from_utf8_lossy(&git(dir, &["diff", "--cached", "--numstat", base], None)?));
    Ok((patch, added, removed))
}

/// Lines added and removed in `git diff --numstat` output; binary files count as none.
pub fn stat(numstat: &str) -> (usize, usize) {
    numstat.lines().fold((0, 0), |(a, r), line| {
        let mut f = line.split('\t').map(|n| n.parse::<usize>().unwrap_or(0));
        (a + f.next().unwrap_or(0), r + f.next().unwrap_or(0))
    })
}

/// Applies `patch` to the checkout at `top` only if all of it applies cleanly; otherwise nothing changes
/// and the error says which files clash.
pub fn apply_clean(top: &Path, patch: &[u8]) -> Result<()> {
    if patch.is_empty() {
        bail!("there are no changes to apply");
    }
    git(top, &["apply", "--check", "-"], Some(patch)).map_err(|e| {
        anyhow::anyhow!("the changes don't apply to your checkout as it is now, nothing was changed: {e}")
    })?;
    git(top, &["apply", "-"], Some(patch))?;
    Ok(())
}

/// Removes the worktree at `dir` of the repository at `top`, and whatever is left of the folder.
pub fn remove(top: &Path, dir: &Path) {
    process::stop_in(dir);
    let _ = git(top, &["worktree", "remove", "--force", &dir.to_string_lossy()], None);
    let _ = std::fs::remove_dir_all(dir);
    let _ = git(top, &["worktree", "prune"], None);
}

/// Stops what a turn left running in its checkout (dev servers, language servers) when the run ends, however
/// it ends: they would hold their memory and ports for as long as lair runs.
struct Leftovers(PathBuf);

impl Drop for Leftovers {
    fn drop(&mut self) {
        process::stop_in(&self.0);
    }
}

/// Runs `job` as one agent turn in `ws` (inside the checkout at `dir`), then takes its diff from `base`
/// and runs its verify command. Each step it takes is passed to `progress` as one line.
pub async fn run(
    lair: &Arc<Lair>,
    dir: PathBuf,
    ws: PathBuf,
    base: String,
    job: &Job,
    mut progress: impl FnMut(String) + Send,
) -> Result<Done> {
    // The real path now: an aborted run may end after its folder is gone.
    let _leftovers = Leftovers(dir.canonicalize()?);
    #[cfg(test)]
    let fake = *FAKE_TURN.lock().unwrap();
    #[cfg(test)]
    let answer = match fake {
        Some(fake) => fake(&ws),
        None => turn_in(lair, &ws, job, &mut progress).await?,
    };
    #[cfg(not(test))]
    let answer = turn_in(lair, &ws, job, &mut progress).await?;
    // The diff is taken before verifying, so build output doesn't count.
    let (patch, added, removed) = blocking(move || diff(&dir, &base)).await?;
    let passed = match &job.verify {
        Some(verify) => {
            progress(format!("verify: {verify}"));
            let verdict = tools::run_command_with(&ws, verify, lair.config().sandbox()).await?;
            Some(verdict.starts_with("[exit code 0]"))
        }
        None => None,
    };
    Ok(Done { patch, added, removed, answer, passed })
}

/// Stands in for the agent's turn in tests, which have no model: changes the files and returns the answer.
#[cfg(test)]
pub static FAKE_TURN: std::sync::Mutex<Option<Fake>> = std::sync::Mutex::new(None);
#[cfg(test)]
pub type Fake = fn(&Path) -> String;

/// The agent's turn itself, every tool allowed: a throwaway worktree with nobody watching, like `/mode auto`.
async fn turn_in(lair: &Arc<Lair>, ws: &Path, job: &Job, progress: &mut (impl FnMut(String) + Send)) -> Result<String> {
    let conv = lair.store.create(Settings {
        title: Some(job.title.clone()),
        model: job.model.clone(),
        effort: job.effort,
        agent: Some(true),
        ..Default::default()
    })?;
    let mcp = lair.mcp.get().await;
    for name in tools::SPECS.iter().map(|s| s.name).chain(mcp.tools().iter().map(|t| t.name.as_str())) {
        lair.approvals.allow(&conv.id, name);
    }
    let input = turn::Input {
        content: job.prompt.clone(),
        refs: Vec::new(),
        model: job.model.clone(),
        effort: job.effort,
        agent: Some(true),
        attachments: Vec::new(),
        system: job.system.clone(),
        plan: false,
        workspace: Some(ws.to_owned()),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (mut answer, mut error) = (String::new(), None);
    let read = async {
        while let Some(out) = rx.recv().await {
            match out {
                Out::Answer { text } => answer.push_str(&text),
                // What it said before a tool call isn't the final answer.
                Out::ToolCall { label, subject, .. } => {
                    answer.clear();
                    progress(format!("{label} {subject}").trim_end().to_owned());
                }
                Out::ToolResult { status: crate::store::ToolStatus::Error, output, .. } => {
                    progress(format!("  failed: {}", output.lines().next().unwrap_or_default()));
                }
                Out::Error { message } => error = Some(message),
                _ => {}
            }
        }
    };
    // Same task as the reader, so dropping the run drops the turn and stops its generation.
    tokio::join!(turn::run(lair.clone(), conv.id, input, tx), read);
    match error {
        Some(e) => bail!(e),
        None => Ok(answer),
    }
}

pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await?
}

pub fn git(dir: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>> {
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
pub(crate) mod tests {
    use super::*;

    /// A repository with one committed file `a.txt` ("one\n"), at a fresh folder.
    pub(crate) fn repo(name: &str) -> PathBuf {
        let top = std::env::temp_dir().join(format!("lair-wt-{name}-{}", crate::util::random_id()));
        std::fs::create_dir_all(&top).unwrap();
        git(&top, &["init", "-q"], None).unwrap();
        // Windows runners set autocrlf=true, which would check the worktree out with CRLF.
        git(&top, &["config", "core.autocrlf", "false"], None).unwrap();
        std::fs::write(top.join("a.txt"), "one\n").unwrap();
        git(&top, &["add", "."], None).unwrap();
        git(&top, &[&WHO[..], &["commit", "-qm", "init"]].concat(), None).unwrap();
        top
    }

    /// The agent's turn of every test that sets [`FAKE_TURN`]: they share it, so it is one.
    pub(crate) fn fake_turn(ws: &Path) -> String {
        std::fs::write(ws.join("made.txt"), "made there\n").unwrap();
        let a = std::fs::read_to_string(ws.join("a.txt")).unwrap();
        std::fs::write(ws.join("a.txt"), format!("{a}there\n")).unwrap();
        "done there".into()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn what_a_run_left_running_ends_with_it() {
        use crate::agent::sandbox::SandboxMode;
        *FAKE_TURN.lock().unwrap() = Some(fake_turn);
        let lair = crate::server::tests::state(None).lair.clone();
        let top = repo("leftovers");
        let dir = top.with_extension("attempt");
        let base = prepare(&top, &dir, b"").unwrap();
        process::start(&dir, "sleep 304", SandboxMode::Off).await.unwrap();
        process::start(&top, "sleep 305", SandboxMode::Off).await.unwrap();
        let job = Job { title: "t".into(), prompt: "p".into(), model: None, effort: None, system: None, verify: None };
        let done = run(&lair, dir.clone(), dir.clone(), base, &job, drop).await.unwrap();
        assert_eq!(done.answer, "done there");
        let runs = process::running();
        assert!(!runs.iter().any(|(_, c)| c == "sleep 304"), "{runs:?}");
        assert!(runs.iter().any(|(_, c)| c == "sleep 305"), "the checkout's own stay: {runs:?}");
        process::stop_in(&top);
        remove(&top, &dir);
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_worktree_starts_from_uncommitted_changes_and_only_its_own_diff_is_applied() {
        let top = repo("local");
        let dir = top.with_extension("attempt");
        std::fs::write(top.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(top.join("untracked.txt"), "x").unwrap();

        let base = prepare(&top, &dir, &changes(&top).unwrap()).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "one\ntwo\n", "uncommitted changes come along");
        assert!(!dir.join("untracked.txt").exists(), "untracked files don't");
        std::fs::write(dir.join("a.txt"), "one\n2\n").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        let (patch, added, removed) = diff(&dir, &base).unwrap();
        assert_eq!((added, removed), (2, 1), "only the worktree's own changes count");

        apply_clean(&top, &patch).unwrap();
        assert_eq!(std::fs::read_to_string(top.join("a.txt")).unwrap(), "one\n2\n");
        assert_eq!(std::fs::read_to_string(top.join("new.txt")).unwrap(), "new\n");
        remove(&top, &dir);
        let listed = String::from_utf8(git(&top, &["worktree", "list"], None).unwrap()).unwrap();
        assert!(!dir.exists() && listed.lines().count() == 1, "removing it removes the worktree: {listed}");
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_bundle_carries_the_tree_without_history_and_its_patch_comes_back() {
        let top = repo("bundle");
        std::fs::write(top.join("a.txt"), "one\nsecret commit\n").unwrap();
        git(&top, &[&WHO[..], &["commit", "-qam", "second"]].concat(), None).unwrap();
        std::fs::write(top.join("a.txt"), "one\nsecret commit\nuncommitted\n").unwrap();

        let (snapshot, changes) = (bundle(&top).unwrap(), changes(&top).unwrap());
        let refs = String::from_utf8(git(&top, &["for-each-ref", "refs/lair/"], None).unwrap()).unwrap();
        assert!(refs.is_empty(), "the snapshot's ref is gone again: {refs}");
        let there = top.with_extension("remote");
        let base = unbundle(&there, &snapshot, &changes).unwrap();
        assert_eq!(std::fs::read_to_string(there.join("a.txt")).unwrap(), "one\nsecret commit\nuncommitted\n");
        let log = String::from_utf8(git(&there, &["log", "--format=%s"], None).unwrap()).unwrap();
        assert_eq!(log.lines().collect::<Vec<_>>(), ["lair base", "lair snapshot"], "no history travels: {log}");

        std::fs::write(there.join("a.txt"), "one\nsecret commit\nuncommitted\nremote\n").unwrap();
        std::fs::write(there.join("b.txt"), "made there\n").unwrap();
        let (patch, added, removed) = diff(&there, &base).unwrap();
        assert_eq!((added, removed), (2, 0));
        apply_clean(&top, &patch).unwrap();
        assert!(std::fs::read_to_string(top.join("a.txt")).unwrap().ends_with("uncommitted\nremote\n"));
        assert_eq!(std::fs::read_to_string(top.join("b.txt")).unwrap(), "made there\n");

        let clash = apply_clean(&top, &patch).unwrap_err().to_string();
        assert!(clash.contains("nothing was changed"), "{clash}");
        assert!(unbundle(&top.with_extension("junk"), b"not a bundle", b"").is_err());
        for d in [&top, &there, &top.with_extension("junk")] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn numstat_adds_up_and_binary_files_count_as_none() {
        assert_eq!(stat("3\t1\tsrc/a.rs\n10\t0\tb.txt\n-\t-\tlogo.png\n"), (13, 1));
        assert_eq!(stat(""), (0, 0));
    }
}
