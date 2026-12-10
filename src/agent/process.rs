//! Shell commands for the agent: foreground runs that keep what they printed when they time out, and
//! background processes (dev servers, watchers) the agent starts, reads and stops across steps.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Child;

use super::sandbox::{self, SandboxMode};

/// How long a background start waits before reporting what the process printed so far.
const STARTUP: Duration = Duration::from_secs(4);
/// How long to wait for output still in the pipes after the shell exits (a child it left behind may
/// hold them open forever, as `npm start &` does).
const DRAIN: Duration = Duration::from_millis(500);
/// A foreground command that printed an address and then went quiet this long is a server that is up.
const SERVER_IDLE: Duration = Duration::from_secs(3);

type Buf = Arc<Mutex<Vec<u8>>>;

// shortcut: buffers grow for as long as a process prints; cap them if chatty servers run for days.
fn capture(pipe: Option<impl AsyncRead + Unpin + Send + 'static>, bufs: Vec<Buf>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut pipe) = pipe else { return };
        let mut chunk = [0u8; 8192];
        while let Ok(n) = pipe.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            for buf in &bufs {
                buf.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
        }
    })
}

/// Output of a program that is serving: dev servers announce where they listen, on this machine. Any other
/// URL says nothing: installs, clones and test logs print them too.
fn serving(output: &str) -> bool {
    let lower = output.to_lowercase();
    ["localhost:", "127.0.0.1:", "0.0.0.0:", "[::1]:", "listening", "ready in", "running on", "server started"]
        .iter()
        .any(|s| lower.contains(s))
}

/// The process groups of the commands running now, foreground ones too, and the folder each works in.
static GROUPS: LazyLock<Mutex<HashMap<u32, PathBuf>>> = LazyLock::new(Default::default);

/// A command and everything it started. Dropping it (a stopped process, a cancelled turn) kills them all,
/// unless the command already ended.
struct Group {
    child: Child,
    pid: u32,
    ws: PathBuf,
}

impl Drop for Group {
    fn drop(&mut self) {
        GROUPS.lock().unwrap().remove(&self.pid);
        // None once it was waited for: its number may be another process's by now.
        if self.child.id().is_some() {
            kill_group(self.pid);
            let _ = self.child.start_kill();
        }
    }
}

/// Runs `command` in `ws`; without a `mode` it is the user's own, with no sandbox and all of their environment.
fn spawn(ws: &Path, command: &str, mode: Option<SandboxMode>) -> Result<Group> {
    let mut cmd = match mode {
        Some(mode) => sandbox::command(ws, command, mode)?,
        None => sandbox::plain_command(ws, command).into(),
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // Its own process group, so stopping it also stops what it started.
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.spawn()?;
    let pid = child.id().context("the command ended before it started")?;
    let ws = real(ws);
    GROUPS.lock().unwrap().insert(pid, ws.clone());
    Ok(Group { child, pid, ws })
}

/// Kills every process of group `pid` (Unix only: Windows has no groups, and its console stops them all).
fn kill_group(pid: u32) {
    #[cfg(unix)]
    let _ = std::process::Command::new("kill").args(["-KILL", &format!("-{pid}")]).stderr(Stdio::null()).status();
    #[cfg(not(unix))]
    let _ = pid;
}

/// `dir` without symlinks, so two spellings of a folder compare equal; as it is when it's gone.
fn real(dir: &Path) -> PathBuf {
    dir.canonicalize().unwrap_or_else(|_| dir.to_owned())
}

fn text(buf: &Buf) -> String {
    clean(&String::from_utf8_lossy(&buf.lock().unwrap()))
}

/// Output as a terminal would leave it on screen: progress bars redrawn with `\r` keep only their last
/// state, and color codes go. Saves a small model's context for what matters.
fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        let (body, nl) = line.strip_suffix('\n').map_or((line, ""), |b| (b, "\n"));
        let body = body.strip_suffix('\r').unwrap_or(body);
        let last = body.rsplit('\r').next().unwrap_or(body);
        let mut chars = last.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                // CSI sequence: ESC [ params final-byte.
                if chars.next() == Some('[') {
                    for c in chars.by_ref() {
                        if c.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
            } else {
                out.push(c);
            }
        }
        out.push_str(nl);
    }
    out
}

/// How a foreground command ended.
#[derive(Debug, PartialEq)]
pub enum End {
    Exit(i32),
    /// Stopped at the timeout.
    Killed,
    /// Still running (a server, a watcher): moved to the background as this process.
    Background(u32),
}

/// Runs `command` to the end or until `timeout`, and returns how it ended and what it printed, stderr
/// after stdout. With `promote`, a command still running at the timeout, or one that announced an
/// address and went quiet, keeps running in the background instead of being killed: the model started
/// a server in the foreground, and what it needs next is that server, not a timeout. Without a `mode` the
/// command is the user's own (see [`spawn`]). Dropping the run stops the command.
pub async fn run(
    ws: &Path,
    command: &str,
    mode: impl Into<Option<SandboxMode>>,
    timeout: Duration,
    promote: bool,
) -> Result<(End, String)> {
    let mut group = spawn(ws, command, mode.into())?;
    let (out, err, all): (Buf, Buf, Buf) = Default::default();
    let readers = [
        capture(group.child.stdout.take(), vec![out.clone(), all.clone()]),
        capture(group.child.stderr.take(), vec![err.clone(), all.clone()]),
    ];
    let started = std::time::Instant::now();
    let (mut printed, mut quiet_since) = (0, started);
    let end = loop {
        tokio::select! {
            status = group.child.wait() => break End::Exit(status?.code().unwrap_or(-1)),
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
        let len = all.lock().unwrap().len();
        if len != printed {
            (printed, quiet_since) = (len, std::time::Instant::now());
        }
        let serves = len > 0 && serving(&text(&all));
        let up = serves && quiet_since.elapsed() >= SERVER_IDLE;
        // Past the timeout only a server is kept: an install that hangs is reported as hung, not "running".
        if promote && (up || serves && started.elapsed() >= timeout) {
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            PROCS.lock().unwrap().insert(id, Proc { command: command.to_owned(), group, out: all, read: len });
            break End::Background(id);
        }
        if started.elapsed() >= timeout {
            drop(group);
            break End::Killed;
        }
    };
    if !matches!(end, End::Background(_)) {
        let _ = tokio::time::timeout(DRAIN, futures_join(readers)).await;
    }
    let mut text = text(&out);
    let err = self::text(&err);
    if !err.trim().is_empty() {
        text.push_str(&format!("\n[stderr]\n{err}"));
    }
    Ok((end, text.trim_end().to_owned()))
}

async fn futures_join(handles: [tokio::task::JoinHandle<()>; 2]) {
    for h in handles {
        let _ = h.await;
    }
}

struct Proc {
    command: String,
    group: Group,
    /// stdout and stderr together, as a terminal shows them.
    out: Buf,
    /// Bytes of `out` the agent has already read.
    read: usize,
}

static PROCS: LazyLock<Mutex<HashMap<u32, Proc>>> = LazyLock::new(Default::default);
static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

/// Starts `command` in the background and reports its first seconds of output, or how it ended if it
/// ended in that time.
pub async fn start(ws: &Path, command: &str, mode: SandboxMode) -> Result<String> {
    let mut group = spawn(ws, command, Some(mode))?;
    let out: Buf = Default::default();
    capture(group.child.stdout.take(), vec![out.clone()]);
    capture(group.child.stderr.take(), vec![out.clone()]);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // It finished on its own (the model sent a plain command to the background): report it as a run.
    if let Ok(status) = tokio::time::timeout(STARTUP, group.child.wait()).await {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let code = status?.code().unwrap_or(-1);
        let report = format!("[exit code {code}]\n{}", text(&out).trim_end());
        return if code == 0 { Ok(report) } else { Err(anyhow::anyhow!(report)) };
    }
    let printed = text(&out);
    let read = out.lock().unwrap().len();
    PROCS.lock().unwrap().insert(id, Proc { command: command.to_owned(), group, out, read });
    Ok(format!(
        "[running in the background as process {id}]\n{}\nUse check_process with {{\"id\": {id}}} to read its new output, stop_process to end it.",
        if printed.trim().is_empty() { "(no output yet)" } else { printed.trim_end() }
    ))
}

/// Whether process `id` still runs, and what it printed since the last read.
pub fn check(id: u32) -> Result<String> {
    let mut procs = PROCS.lock().unwrap();
    let running = list(&procs);
    let p = procs.get_mut(&id).with_context(|| format!("no background process {id}; running: {running}"))?;
    let state = match p.group.child.try_wait()? {
        Some(s) => format!("exited with code {}", s.code().unwrap_or(-1)),
        None => "running".to_owned(),
    };
    let all = p.out.lock().unwrap().clone();
    let new = String::from_utf8_lossy(&all[p.read.min(all.len())..]).into_owned();
    p.read = all.len();
    Ok(format!(
        "[process {id}: {state}] {}\n{}",
        p.command,
        if new.trim().is_empty() { "(no new output)" } else { new.trim_end() }
    ))
}

/// Stops process `id` and returns its unread output.
pub fn stop(id: u32) -> Result<String> {
    let report = check(id)?;
    PROCS.lock().unwrap().remove(&id);
    Ok(format!("{report}\n[stopped]"))
}

fn list(procs: &HashMap<u32, Proc>) -> String {
    if procs.is_empty() {
        return "none".into();
    }
    procs.iter().map(|(id, p)| format!("{id} ({})", p.command)).collect::<Vec<_>>().join(", ")
}

/// The background processes still registered, for the agent's context.
pub fn running() -> Vec<(u32, String)> {
    let mut procs = PROCS.lock().unwrap();
    procs.retain(|_, p| p.group.child.try_wait().ok().flatten().is_none());
    let mut v: Vec<_> = procs.iter().map(|(id, p)| (*id, p.command.clone())).collect();
    v.sort();
    v
}

/// Stops every command, background process and language server; called when lair exits.
pub fn stop_all() {
    stop_where(|_| true);
    super::lsp::stop_all();
}

/// Stops the commands, background processes and language servers working in `dir` or below it; called when
/// the folder is about to go (the worktree of a task or a `/best` attempt).
pub fn stop_in(dir: &Path) {
    let dir = real(dir);
    stop_where(|ws| ws.starts_with(&dir));
    super::lsp::stop_in(&dir);
}

fn stop_where(chosen: impl Fn(&Path) -> bool) {
    PROCS.lock().unwrap().retain(|_, p| !chosen(&p.group.ws));
    // What is left are commands in the foreground: whoever waits for one sees it end.
    let left: Vec<u32> = GROUPS.lock().unwrap().iter().filter(|(_, ws)| chosen(ws)).map(|(pid, _)| *pid).collect();
    left.into_iter().for_each(kill_group);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn ws() -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("lair-proc-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn progress_bars_and_colors_are_left_as_a_terminal_shows_them() {
        assert_eq!(clean("  0%\r 50%\r100% done\r\nnext \x1b[32mok\x1b[0m\n"), "100% done\nnext ok\n");
    }

    #[tokio::test]
    async fn a_timed_out_command_keeps_its_output_and_a_left_behind_child_does_not_hang_it() {
        let (end, out) =
            run(&ws(), "echo started; sleep 30", SandboxMode::Off, Duration::from_secs(1), false).await.unwrap();
        assert_eq!((end, out.as_str()), (End::Killed, "started"));
        let t = std::time::Instant::now();
        let (end, out) =
            run(&ws(), "sleep 30 & echo done", SandboxMode::Off, Duration::from_secs(10), false).await.unwrap();
        assert_eq!((end, out.as_str()), (End::Exit(0), "done"));
        assert!(t.elapsed() < Duration::from_secs(3), "a background child holding the pipe must not block");
    }

    #[tokio::test]
    async fn a_server_started_in_the_foreground_moves_to_the_background_once_it_is_up() {
        let t = std::time::Instant::now();
        let cmd = "echo 'Listening on http://localhost:3000'; sleep 60";
        let (end, out) = run(&ws(), cmd, SandboxMode::Off, Duration::from_secs(120), true).await.unwrap();
        let End::Background(id) = end else { panic!("{end:?}") };
        assert!(t.elapsed() < Duration::from_secs(8) && out.contains("localhost:3000"), "{out}");
        assert!(check(id).unwrap().contains("running"));
        stop(id).unwrap();
        let (end, _) = run(&ws(), "sleep 60", SandboxMode::Off, Duration::from_secs(1), true).await.unwrap();
        assert_eq!(end, End::Killed, "a command that never served is not kept past the timeout");
    }

    #[tokio::test]
    async fn only_a_local_address_makes_a_quiet_command_a_server() {
        for local in ["  Local:   http://localhost:5173/", "Serving on http://[::1]:8000/", "Listening on port 3000"] {
            assert!(serving(local), "{local}");
        }
        for other in ["Looking in indexes: https://pypi.org/simple", "Cloning into 'x' from https://github.com/a/b"] {
            assert!(!serving(other), "{other}");
        }
        let cmd = "echo 'Looking in indexes: https://pypi.org/simple'; sleep 4; echo finished; exit 1";
        let (end, out) = run(&ws(), cmd, SandboxMode::Off, Duration::from_secs(60), true).await.unwrap();
        assert!(end == End::Exit(1) && out.ends_with("finished"), "its real result is kept: {end:?} {out}");
    }

    #[tokio::test]
    async fn stopping_a_folder_stops_what_runs_there_and_nothing_else() {
        let (gone, other) = (ws().join("gone"), ws().join("other"));
        std::fs::create_dir_all(gone.join("sub")).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        start(&gone.join("sub"), "sleep 301", SandboxMode::Off).await.unwrap();
        start(&other, "sleep 302", SandboxMode::Off).await.unwrap();
        let (dir, t) = (gone.clone(), std::time::Instant::now());
        let foreground =
            tokio::spawn(async move { run(&dir, "sleep 30", SandboxMode::Off, Duration::from_secs(60), false).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        stop_in(&gone);
        let runs = running();
        assert!(!runs.iter().any(|(_, c)| c == "sleep 301"), "{runs:?}");
        let (id, _) = runs.iter().find(|(_, c)| c == "sleep 302").expect("another folder's process stays");
        stop(*id).unwrap();
        let (end, _) = foreground.await.unwrap().unwrap();
        assert!(end != End::Exit(0) && t.elapsed() < Duration::from_secs(10), "the running command stopped too");
    }

    #[tokio::test]
    async fn a_cancelled_run_stops_the_command_and_what_it_started() {
        let late = ws().join("late.txt");
        let _ = std::fs::remove_file(&late);
        let cmd = "(sleep 1; touch late.txt) & wait";
        let task = tokio::spawn(run(Box::leak(Box::new(ws())), cmd, SandboxMode::Off, Duration::from_secs(60), false));
        tokio::time::sleep(Duration::from_millis(300)).await;
        task.abort();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!late.exists(), "nothing it started goes on changing files");
    }

    #[tokio::test]
    async fn a_command_nobody_waits_for_any_more_stops_with_all_it_started() {
        let ws = ws();
        let file = ws.join(format!("late-{}", crate::util::random_id()));
        // The subshell is the shell's own child, which killing the shell alone would leave running.
        let cmd = format!("(sleep 2; touch '{}') & wait", file.display());
        for background in [false, true] {
            let stopped = async {
                match background {
                    true => drop(start(&ws, &cmd, SandboxMode::Off).await),
                    false => drop(run(&ws, &cmd, SandboxMode::Off, Duration::from_secs(30), false).await),
                }
            };
            assert!(tokio::time::timeout(Duration::from_millis(500), stopped).await.is_err());
        }
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert!(!file.exists(), "it ran on after its caller left");
    }

    #[tokio::test]
    async fn background_processes_report_new_output_and_stop() {
        let started = start(&ws(), "echo up; sleep 5; echo tick; sleep 30", SandboxMode::Off).await.unwrap();
        assert!(started.contains("up") && started.contains("process"), "{started}");
        let id: u32 = started.split("process ").nth(1).unwrap().split(']').next().unwrap().parse().unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let checked = check(id).unwrap();
        assert!(checked.contains("running") && checked.ends_with("\ntick"), "only the new output: {checked}");
        assert!(stop(id).unwrap().contains("[stopped]"));
        assert!(check(id).is_err());
        let quick = start(&ws(), "echo bye; exit 3", SandboxMode::Off).await.unwrap_err().to_string();
        assert_eq!(quick, "[exit code 3]\nbye", "a command that ends at once is reported as a plain run");
    }
}
