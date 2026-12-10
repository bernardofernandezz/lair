//! Tasks on another of the user's machines. The asking node sends a snapshot of the repository (HEAD's
//! files as a git bundle, without history, plus the uncommitted diff); the other node unpacks it in a
//! temporary folder, runs the agent there with its own model and sandbox, streams each step back and
//! ends with the diff. Nothing is left behind on it: the folder goes when the run ends or the asking
//! node disconnects.
//!
//! A node only takes tasks when its user turned "accept remote tasks" on, only from the machines it
//! already trusts (tailnet, LAN pairing, token or this machine itself), and only with its sandbox
//! working. See the threat model in docs/security.md.

use std::path::{Component, Path};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::lair::Lair;
use crate::worktree::{self, Done, Job};

/// Most a snapshot (bundle and diff together) may weigh, on either side.
pub const MAX_SNAPSHOT: usize = 64 * 1024 * 1024;
/// A request carries the snapshot in base64, a third bigger, plus the prompt.
pub const MAX_BODY: usize = MAX_SNAPSHOT / 3 * 4 + 1024 * 1024;
/// Longest a remote task may run before the asking node gives up on it.
const TIMEOUT: Duration = Duration::from_secs(4 * 3600);

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// What the asking node sends to `POST /lair/v1/remote/run`.
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub prompt: String,
    /// One of the receiving node's own models; `None` lets it pick.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<crate::generation::Reasoning>,
    #[serde(default)]
    pub system: Option<String>,
    /// Judges the result there (`/best`).
    #[serde(default)]
    pub verify: Option<String>,
    /// The workspace's folder inside the repository (`""` or `"sub/"`).
    #[serde(default)]
    pub prefix: String,
    /// [`worktree::bundle`] and [`worktree::changes`], in base64.
    pub bundle: String,
    pub changes: String,
}

/// What the receiving node streams back, one server-sent event each.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Progress {
    Step { line: String },
    Done { patch: String, added: usize, removed: usize, answer: String, passed: Option<bool> },
    Failed { message: String },
}

/// Why this node won't take a task from another machine now, if it won't.
pub fn refusal(lair: &Lair) -> Option<&'static str> {
    let config = lair.config();
    if !config.accept_remote_tasks() {
        return Some(
            "this machine doesn't take tasks from other machines: turn on \"Accept tasks from my other machines\" in \
             its settings, or start it with --accept-remote-tasks",
        );
    }
    if !crate::agent::sandbox::status(config.sandbox()).active {
        return Some("this machine takes tasks only with its command sandbox working, and it isn't");
    }
    None
}

/// Whether `machine` is a node this one can send a task to.
pub fn check_target(lair: &Lair, machine: &str) -> Result<String> {
    let base = lair.peers.base_of(machine).with_context(|| format!("no machine named {machine} on the network"))?;
    if !lair.peers.takes_tasks(machine) {
        bail!(
            "{machine} doesn't take tasks from other machines; turn on \"Accept tasks from my other machines\" there"
        );
    }
    Ok(base)
}

/// The machines that take tasks and have a model to run them with, for `/best` to spread attempts over.
pub fn machines(lair: &Lair) -> Vec<String> {
    lair.peers
        .found()
        .into_iter()
        .filter(|n| n.tasks && n.models.iter().any(|m| !m.embedding))
        .map(|n| n.name)
        .collect()
}

/// Runs `job` on `machine` from a snapshot of the repository at `top`; each step it reports goes to
/// `progress`. Dropping the future disconnects, which stops the run there.
pub async fn run(
    lair: &Arc<Lair>,
    machine: &str,
    top: &Path,
    prefix: &str,
    job: &Job,
    mut progress: impl FnMut(String) + Send,
) -> Result<Done> {
    let base = check_target(lair, machine)?;
    let top = top.to_owned();
    let (bundle, changes) = worktree::blocking(move || Ok((worktree::bundle(&top)?, worktree::changes(&top)?))).await?;
    if bundle.len() + changes.len() > MAX_SNAPSHOT {
        bail!("the repository's files are over {} MB, too big to send to another machine", MAX_SNAPSHOT >> 20);
    }
    progress(format!("sent {} KB to {machine}", (bundle.len() + changes.len()).div_ceil(1024)));
    // A model of this conversation's that lives on that machine runs there; any other, it picks its own.
    let model = job.model.as_deref().and_then(|m| m.rsplit_once('@')).filter(|(_, n)| *n == machine);
    let body = Request {
        prompt: job.prompt.clone(),
        model: model.map(|(m, _)| m.to_owned()),
        effort: job.effort,
        system: job.system.clone(),
        verify: job.verify.clone(),
        prefix: prefix.to_owned(),
        bundle: B64.encode(&bundle),
        changes: B64.encode(&changes),
    };
    let ask = lair.peers.authed(lair.http.post(format!("{base}/lair/v1/remote/run")), &base);
    let _ = crate::egress::request(crate::egress::Kind::Peers); // never refused: the user's own machines
    let mut resp = ask.json(&body).timeout(TIMEOUT).send().await.with_context(|| format!("{machine} didn't answer"))?;
    if !resp.status().is_success() {
        let why: serde_json::Value = resp.json().await.unwrap_or_default();
        bail!("{machine} refused the task: {}", why["error"]["message"].as_str().unwrap_or("no reason given"));
    }
    let mut buf = String::new();
    while let Some(chunk) = resp.chunk().await? {
        crate::egress::received(crate::egress::Kind::Peers, chunk.len());
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buf.find("\n\n") {
            let frame: String = buf.drain(..end + 2).collect();
            match crate::sse::parse::<Progress>(&frame) {
                Some(Progress::Step { line }) => progress(format!("{machine}: {line}")),
                Some(Progress::Done { patch, added, removed, answer, passed }) => {
                    let patch = B64.decode(patch).context("reading the changes it sent back")?;
                    return Ok(Done { patch, added, removed, answer, passed });
                }
                Some(Progress::Failed { message }) => bail!("on {machine}: {message}"),
                None => {}
            }
        }
    }
    bail!("{machine} closed the connection before the task finished")
}

/// Runs a task another machine sent. The stream ends with `Done` or `Failed`; dropping the receiver
/// (the asking node left) stops the run and removes its folder.
pub fn serve(lair: Arc<Lair>, req: Request) -> mpsc::UnboundedReceiver<Progress> {
    let (tx, rx) = mpsc::unbounded_channel();
    crate::models::spawn(async move {
        let work = accept(&lair, req, &tx);
        let end = tokio::select! {
            done = work => done,
            _ = tx.closed() => return,
        };
        let _ = tx.send(match end {
            Ok(d) => Progress::Done {
                patch: B64.encode(&d.patch),
                added: d.added,
                removed: d.removed,
                answer: d.answer,
                passed: d.passed,
            },
            Err(e) => Progress::Failed { message: format!("{e:#}") },
        });
    });
    rx
}

/// Removes a remote task's folder however its run ends, a dropped future included.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn accept(lair: &Arc<Lair>, req: Request, tx: &mpsc::UnboundedSender<Progress>) -> Result<Done> {
    if req.prompt.trim().is_empty() {
        bail!("the task has no prompt");
    }
    let prefix = Path::new(&req.prefix);
    if !prefix.components().all(|c| matches!(c, Component::Normal(_))) {
        bail!("the workspace folder must be a plain relative path inside the repository");
    }
    let bundle = B64.decode(&req.bundle).context("reading the snapshot")?;
    let changes = B64.decode(&req.changes).context("reading the uncommitted changes")?;
    if bundle.len() + changes.len() > MAX_SNAPSHOT {
        bail!("the snapshot is over {} MB", MAX_SNAPSHOT >> 20);
    }
    let scratch = Scratch(std::env::temp_dir().join(format!("lair-remote-{}", crate::util::random_id())));
    let dir = scratch.0.join("repo");
    let d = dir.clone();
    let base = worktree::blocking(move || worktree::unbundle(&d, &bundle, &changes)).await?;
    if let Some(m) = &req.model
        && !lair.models.local().iter().any(|l| &l.id == m)
    {
        bail!("this machine has no model {m}");
    }
    let job = Job {
        title: format!("remote task: {}", req.prompt),
        prompt: req.prompt,
        model: req.model,
        effort: req.effort,
        system: req.system,
        verify: req.verify,
    };
    let ws = dir.join(prefix);
    let done = worktree::run(lair, dir, ws, base, &job, |line| drop(tx.send(Progress::Step { line }))).await;
    drop(scratch);
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::tests::{listen, state};

    #[tokio::test]
    async fn a_task_runs_on_another_server_and_only_its_diff_comes_back() {
        fn fake(ws: &Path) -> String {
            std::fs::write(ws.join("made.txt"), "made there\n").unwrap();
            let a = std::fs::read_to_string(ws.join("a.txt")).unwrap();
            std::fs::write(ws.join("a.txt"), format!("{a}there\n")).unwrap();
            "done there".into()
        }
        *worktree::FAKE_TURN.lock().unwrap() = Some(fake);
        let (here, there) = (state(None), state(None));
        let addr = listen(there.clone()).await.to_string();
        let top = worktree::tests::repo("remote");
        std::fs::write(top.join("a.txt"), "one\nuncommitted\n").unwrap();
        let job = Job {
            title: "t".into(),
            prompt: "make it".into(),
            model: None,
            effort: None,
            system: None,
            verify: Some("true".into()),
        };

        here.lair.peers.refresh("here", std::slice::from_ref(&addr)).await;
        let off = run(&here.lair, "test", &top, "", &job, drop).await.unwrap_err().to_string();
        assert!(off.contains("doesn't take tasks"), "off unless turned on there: {off}");
        there.lair.save(serde_json::json!({ "acceptRemoteTasks": true })).unwrap();
        if refusal(&there.lair).is_some() {
            eprintln!("skipping the rest: no command sandbox on this machine, so it takes no tasks");
            return;
        }
        here.lair.peers.refresh("here", std::slice::from_ref(&addr)).await;
        let mut steps = Vec::new();
        let done = run(&here.lair, "test", &top, "", &job, |l| steps.push(l)).await.unwrap();
        assert_eq!((done.answer.as_str(), done.passed, done.added, done.removed), ("done there", Some(true), 2, 0));
        assert!(steps.iter().any(|s| s.starts_with("sent ")) && steps.iter().any(|s| s == "test: verify: true"));
        worktree::apply_clean(&top, &done.patch).unwrap();
        assert_eq!(std::fs::read_to_string(top.join("a.txt")).unwrap(), "one\nuncommitted\nthere\n");
        assert_eq!(std::fs::read_to_string(top.join("made.txt")).unwrap(), "made there\n");
        let left = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("lair-remote-"))
            .count();
        assert_eq!(left, 0, "the run's folder is gone");
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn progress_survives_the_trip() {
        for p in [
            Progress::Step { line: "Run command cargo test".into() },
            Progress::Done {
                patch: B64.encode(b"diff"),
                added: 1,
                removed: 2,
                answer: "ok".into(),
                passed: Some(true),
            },
            Progress::Failed { message: "boom".into() },
        ] {
            let (name, data) = crate::sse::frame(&p);
            assert_eq!(crate::sse::parse::<Progress>(&format!("event: {name}\ndata: {data}\n\n")), Some(p));
        }
    }
}
