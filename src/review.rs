//! `lair review [<base>]` and `lair review --pr <N>`: the agent reads a diff and the code around it and
//! reports findings ranked by severity, as text or `--json`. One ordinary turn (`turn::run`) with review
//! instructions; every tool that would change something or reach outside is denied, so it only reads.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::sync::mpsc;

use crate::agent::Decision;
use crate::lair::Lair;
use crate::store::Settings;
use crate::turn::{self, Out};

/// Characters of the diff put in the prompt; the model reads the files for the rest.
const MAX_DIFF: usize = 60_000;
/// Changed files listed before the diff; a change with more is past what one review can read.
const MAX_FILES: usize = 500;
const SEVERITIES: [&str; 4] = ["critical", "high", "medium", "low"];
/// What the model reads before the diff.
const TASK: &str = "Review this change as a senior engineer. Look for bugs, security holes, data loss, broken \
callers, race conditions and missing error handling; skip style nits. Read the changed files and their callers \
with read_file, search_files and search_code to confirm each finding before you report it. You can only read: \
do not try to edit files or run commands.\n\n\
Reply with one line per finding, most severe first, in exactly this form (no code blocks, no other text):\n\
[severity] path/to/file.ext:LINE — short title: why it is wrong and what happens\n\
where severity is critical, high, medium or low and LINE is a line in the new version of the file. If you \
find nothing worth fixing, reply with only: NO FINDINGS";

#[derive(Serialize, Debug, PartialEq)]
pub struct Finding {
    pub severity: String,
    pub file: String,
    pub line: Option<u64>,
    pub title: String,
    pub detail: String,
}

/// Runs the review and prints it.
pub async fn run(lair: Arc<Lair>, model: String, base: Option<String>, pr: Option<u64>, json: bool) -> Result<()> {
    let (what, diff) = match pr {
        Some(n) => (format!("pull request #{n}"), pr_diff(&lair.workspace, n)?),
        None => diff_since(&lair.workspace, base)?,
    };
    if diff.trim().is_empty() {
        bail!("nothing to review: no {what}");
    }
    let (content, left_out) = prompt(&what, &diff);

    let conv = lair.store.create(Settings { model: Some(model.clone()), agent: Some(true), ..Default::default() })?.id;
    let input = turn::Input {
        plan: false,
        content,
        refs: Vec::new(),
        model: Some(model),
        effort: None,
        agent: Some(true),
        attachments: Vec::new(),
        system: None,
        workspace: top(&lair.workspace),
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    tokio::spawn(turn::run(lair.clone(), conv, input, tx));
    let (mut answer, mut failed) = (String::new(), None);
    while let Some(event) = rx.recv().await {
        match event {
            Out::Answer { text } => answer.push_str(&text),
            Out::ToolCall { id, label, subject, needs_approval, .. } => {
                eprintln!("\x1b[2m▸ {label} {}\x1b[0m", subject.lines().next().unwrap_or_default());
                if needs_approval {
                    let lair = lair.clone();
                    let deny = Decision { allow: false, always: false };
                    tokio::spawn(async move { lair.approvals.answer_when_asked(&id, deny).await });
                }
            }
            Out::Error { message } => failed = Some(message),
            _ => {}
        }
    }
    crate::agent::process::stop_all();
    if let Some(message) = failed {
        bail!(message);
    }
    let findings = parse(&answer);
    if let Some(left_out) = &left_out {
        eprintln!("warning: {left_out}");
    }
    if json {
        let truncated = left_out.is_some();
        let out = serde_json::json!({ "reviewed": what, "truncated": truncated, "findings": findings, "answer": answer.trim() });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if findings.is_empty() {
        let none = if left_out.is_some() { "No findings in the part it read." } else { "No findings." };
        println!("{}", if answer.contains("NO FINDINGS") { none } else { answer.trim() });
    } else {
        print!("{}", render(&findings));
    }
    Ok(())
}

/// What the model is asked, and, when the diff is too long to show in full, a warning that says so.
fn prompt(what: &str, diff: &str) -> (String, Option<String>) {
    let mut files: Vec<(&str, &str)> = sections(diff).into_iter().map(|s| (path(s), s)).collect();
    // Generated, long and rarely where the bug is: lock files use what the rest leaves.
    files.sort_by_key(|(path, _)| is_lock(path));
    let (mut list, mut shown, mut used, mut partial) = (String::new(), String::new(), 0, 0);
    for (i, (path, section)) in files.iter().enumerate() {
        let part: String = section.chars().take(MAX_DIFF - used).collect();
        used += part.chars().count();
        shown.push_str(&part);
        let note = match part.len() {
            n if n == section.len() => "",
            0 => " (not in the diff below)",
            _ => " (cut short in the diff below)",
        };
        partial += usize::from(!note.is_empty());
        if i < MAX_FILES {
            list.push_str(&format!("{path}{note}\n"));
        }
    }
    if files.len() > MAX_FILES {
        list.push_str(&format!("and {} more\n", files.len() - MAX_FILES));
    }
    let cut = if partial > 0 { "\n[diff cut here; read the files for the rest]" } else { "" };
    let content = format!("{TASK}\n\nThe {what}. Changed files:\n{list}\n<diff>\n{shown}{cut}\n</diff>");
    let left_out = (partial > 0).then(|| {
        format!(
            "the diff is too long to show the model in full: {partial} of {} changed files were cut or left out. \
             It was told to open them itself and may have missed some; review a smaller change to be sure",
            files.len()
        )
    });
    (content, left_out)
}

/// `diff` split before each file's `diff --git` line. Nothing in a file's own text can look like one: there
/// every line starts with a space, `+`, `-` or `\\`.
fn sections(diff: &str) -> Vec<&str> {
    let mut starts: Vec<usize> =
        diff.match_indices("diff --").map(|(i, _)| i).filter(|&i| i == 0 || diff.as_bytes()[i - 1] == b'\n').collect();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    starts.push(diff.len());
    starts.windows(2).map(|w| &diff[w[0]..w[1]]).collect()
}

/// The path in a section's `diff --git a/old b/new` line (git quotes one with unusual characters).
fn path(section: &str) -> &str {
    let header = section.lines().next().unwrap_or_default();
    [" b/", " \"b/"].iter().find_map(|b| header.rsplit_once(b)).map_or(header, |(_, p)| p.trim_end_matches('"'))
}

fn is_lock(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.ends_with(".lock") || ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "go.sum"].contains(&name)
}

/// The findings in the model's reply, most severe first; lines in another form are left out.
pub fn parse(answer: &str) -> Vec<Finding> {
    let mut found: Vec<Finding> = answer.lines().filter_map(finding).collect();
    found.sort_by_key(|f| SEVERITIES.iter().position(|s| *s == f.severity));
    found
}

/// `[high] src/a.rs:42 — title: detail` (a `-` or `–` works for the dash, and the line number is optional).
fn finding(line: &str) -> Option<Finding> {
    let line = line.trim().trim_start_matches(['-', '*', ' ']);
    let rest = line.strip_prefix('[')?;
    let (severity, rest) = rest.split_once(']')?;
    let severity = severity.trim().to_ascii_lowercase();
    if !SEVERITIES.contains(&severity.as_str()) {
        return None;
    }
    let (place, text) = [" — ", " – ", " - "].iter().find_map(|d| rest.split_once(d))?;
    let place = place.trim().trim_matches('`');
    let (file, line) = match place.rsplit_once(':') {
        Some((f, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => (f, n.parse().ok()),
        _ => (place, None),
    };
    let (title, detail) = text.split_once(": ").unwrap_or((text, ""));
    Some(Finding {
        severity,
        file: file.to_owned(),
        line,
        title: title.trim().to_owned(),
        detail: detail.trim().to_owned(),
    })
}

fn render(findings: &[Finding]) -> String {
    let mut out = String::new();
    for f in findings {
        let at = match f.line {
            Some(n) => format!("{}:{n}", f.file),
            None => f.file.clone(),
        };
        out.push_str(&format!("{:<8} {at}  {}\n", f.severity.to_uppercase(), f.title));
        if !f.detail.is_empty() {
            out.push_str(&format!("         {}\n", f.detail));
        }
    }
    out
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let out =
        Command::new("git").current_dir(dir).args(args).output().context("could not run git; is it installed?")?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The top of `dir`'s repository: a diff names files from there, so that is where the tools have to look.
fn top(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"]).ok().map(|s| PathBuf::from(s.trim()))
}

/// What the branch changed since it left `base`, uncommitted edits included, and how to call it. From the
/// merge base: against the tip of a base that moved on, its new commits would read as deletions made here.
fn diff_since(dir: &Path, base: Option<String>) -> Result<(String, String)> {
    let base = match base {
        Some(b) => b,
        None => default_branch(dir)?,
    };
    // A base that shares no history with this branch has no merge base; the two are then compared as they are.
    let from = git(dir, &["merge-base", "HEAD", &base]).map_or_else(|_| base.clone(), |s| s.trim().to_owned());
    // Whatever the user's own git config, `prompt` needs the plain form.
    let plain = ["--no-color", "--no-ext-diff", "--src-prefix=a/", "--dst-prefix=b/"];
    let diff = git(dir, &[&["-c", "core.quotePath=false", "diff"], &plain[..], &[&from, "--"]].concat())?;
    Ok((format!("changes since {base}"), diff))
}

/// The branch this one is measured against (origin's HEAD, else main or master).
fn default_branch(dir: &Path) -> Result<String> {
    git(dir, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .map(|s| s.trim().to_owned())
        .ok()
        .or_else(|| {
            ["origin/main", "origin/master", "main", "master"]
                .into_iter()
                .find(|b| git(dir, &["rev-parse", "--verify", "--quiet", b]).is_ok())
                .map(str::to_owned)
        })
        .context("could not find the default branch; name the base, e.g. `lair review main`")
}

fn pr_diff(dir: &Path, n: u64) -> Result<String> {
    if !crate::agent::tools::on_path("gh") {
        bail!(
            "`lair review --pr` needs the GitHub CLI (gh): install it from https://cli.github.com, or review a branch with `lair review <base>`"
        );
    }
    let out = Command::new("gh")
        .current_dir(dir)
        .args(["pr", "diff", &n.to_string()])
        .output()
        .context("could not run gh")?;
    if !out.status.success() {
        bail!("gh pr diff {n} failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn findings_are_read_and_ranked() {
        let answer = "Here is what I found.\n\
            [low] src/a.rs:3 — unused import: dead code\n\
            - [CRITICAL] `src/db.rs:120` — SQL injection: the id is formatted into the query\n\
            [medium] README.md - stale docs: mentions a removed flag\n\
            [nit] x.rs:1 — whatever: ignored\n\
            not a finding";
        let f = parse(answer);
        assert_eq!(f.len(), 3);
        assert_eq!(
            f[0],
            Finding {
                severity: "critical".into(),
                file: "src/db.rs".into(),
                line: Some(120),
                title: "SQL injection".into(),
                detail: "the id is formatted into the query".into(),
            }
        );
        assert_eq!((f[1].file.as_str(), f[1].line), ("README.md", None));
        assert_eq!(f[2].severity, "low");
        assert!(parse("NO FINDINGS").is_empty());
        assert_eq!(
            render(&f[..1]),
            "CRITICAL src/db.rs:120  SQL injection\n         the id is formatted into the query\n"
        );
    }

    #[test]
    fn a_long_diff_names_every_file_and_says_it_was_cut() {
        let file = |path: &str, lines: usize| {
            let body = "+x = 1\n".repeat(lines);
            format!("diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -0,0 +1,{lines} @@\n{body}")
        };
        let (content, left_out) = prompt("changes since main", &(file("a.lock", 3) + &file("src/z.py", 2)));
        assert!(left_out.is_none() && !content.contains("cut"), "{content}");
        assert!(content.contains("Changed files:\nsrc/z.py\na.lock\n\n<diff>\ndiff --git a/src/z.py"), "{content}");

        let diff = file("AAA.lock", 20_000) + &file("src/big.py", 20_000) + &file("src/z.py", 1);
        let (content, left_out) = prompt("changes since main", &diff);
        assert!(left_out.unwrap().contains("3 of 3 changed files"));
        for want in [
            "src/big.py (cut short in the diff below)\n",
            "src/z.py (not in the diff below)\n",
            "AAA.lock (not in the diff below)\n",
            "+x = 1",
        ] {
            assert!(content.contains(want), "missing {want:?}");
        }
        assert!(content.chars().count() < MAX_DIFF + 3000);
    }

    #[test]
    fn a_diff_is_split_by_file_whatever_the_paths_and_contents_look_like() {
        let diff = "diff --git a/old name.txt b/new name.txt\nrename from old name.txt\n\
            diff --git \"a/t\\tb\" \"b/t\\tb\"\n--- x\n+diff --git a/no b/no\n\
            diff --git a/pic.png b/pic.png\nBinary files differ\n";
        let paths: Vec<&str> = sections(diff).into_iter().map(path).collect();
        assert_eq!(paths, ["new name.txt", "t\\tb", "pic.png"]);
        assert_eq!(sections(diff).concat(), diff);
    }

    /// A repository in its own folder, removed at the end, and what runs git in it.
    struct Repo(PathBuf);

    impl Repo {
        fn new() -> Repo {
            let dir = std::env::temp_dir().join(format!("lair-review-{}", crate::util::random_id()));
            std::fs::create_dir_all(dir.join("sub")).unwrap();
            let repo = Repo(dir);
            repo.git(&["init", "-q", "-b", "main"]);
            repo.write("a.txt", "one\n");
            repo.commit();
            repo
        }

        fn write(&self, file: &str, text: &str) {
            std::fs::write(self.0.join(file), text).unwrap();
        }

        fn git(&self, args: &[&str]) -> String {
            git(&self.0, args).unwrap()
        }

        fn commit(&self) {
            self.git(&["add", "-A"]);
            let who = ["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"];
            self.git(&[&who[..], &["commit", "-qm", "x"]].concat());
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_base_that_moved_on_does_not_read_as_deletions() {
        let repo = Repo::new();
        repo.git(&["switch", "-qc", "feat"]);
        repo.write("a.txt", "two\n");
        repo.commit();
        repo.git(&["switch", "-q", "main"]);
        repo.write("newfile.txt", "new\n");
        repo.commit();
        repo.git(&["switch", "-q", "feat"]);
        repo.write("a.txt", "two\nunsaved\n");
        for base in [Some("main".to_owned()), None] {
            let (what, diff) = diff_since(&repo.0.join("sub"), base).unwrap();
            assert_eq!(what, "changes since main");
            assert!(diff.contains("+two") && diff.contains("+unsaved"), "uncommitted edits count: {diff}");
            assert!(!diff.contains("newfile.txt"), "{diff}");
            // Started in a subfolder, the tools still open the paths the diff names.
            let root = top(&repo.0.join("sub")).unwrap();
            assert!(crate::jail::existing(&root, path(sections(&diff)[0])).is_ok());
        }
        assert!(diff_since(&repo.0, Some("no-such-branch".into())).is_err());
    }
}

/// The GitHub Action (`.github/actions/lair`) is shell around `lair review` and `lair chat -p`: its steps run
/// here as GitHub runs them, with a stub `gh` and `lair` that write down how they were called.
#[cfg(all(test, unix))]
mod action {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Output};

    use clap::Parser;

    const ACTION: &str = include_str!("../.github/actions/lair/action.yml");

    /// The `run: |` script of the step called `name`.
    fn script(name: &str) -> String {
        let step = ACTION.split("\n    - name: ").find(|s| s.starts_with(name)).expect("the step exists");
        let (_, run) = step.split_once("      run: |\n").expect("the step has a script");
        run.lines().map(|l| l.strip_prefix("        ").unwrap_or(l)).collect::<Vec<_>>().join("\n")
    }

    /// A runner's folders: a checkout with an `origin` to push to, and the stubs first on the PATH.
    struct Runner(PathBuf);

    impl Runner {
        fn new() -> Runner {
            let dir = std::env::temp_dir().join(format!("lair-action-{}", crate::util::random_id()));
            for d in ["bin", "temp", "repo"] {
                std::fs::create_dir_all(dir.join(d)).unwrap();
            }
            let r = Runner(dir);
            r.sh("git init -q --bare ../origin.git && git init -q -b main && git remote add origin ../origin.git && \
                  echo one > a.txt && git add -A && git -c user.name=t -c user.email=t@t commit -qm x");
            r.stub("gh", "");
            r.stub("lair", "");
            r
        }

        /// A command that logs its arguments, one per line, then runs `body`.
        fn stub(&self, name: &str, body: &str) {
            use std::os::unix::fs::PermissionsExt;
            let file = self.0.join("bin").join(name);
            let log = self.0.join(format!("{name}.log"));
            let text = format!("#!/bin/bash\nprintf '%s\\n' \"$@\" >> '{}'\n{body}\n", log.display());
            std::fs::write(&file, text).unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        fn run(&self, script: &str, env: &[(&str, &str)]) -> Output {
            let path = format!("{}:{}", self.0.join("bin").display(), std::env::var("PATH").unwrap());
            Command::new("bash")
                .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", script])
                .current_dir(self.0.join("repo"))
                .env("PATH", path)
                .env("RUNNER_TEMP", self.0.join("temp"))
                .env("GITHUB_OUTPUT", self.0.join("output"))
                .env("GITHUB_RUN_ID", "77")
                .env("RUN_URL", "https://run")
                .env("MODEL", "")
                .envs(env.iter().copied())
                .output()
                .unwrap()
        }

        fn sh(&self, script: &str) -> String {
            let out = self.run(script, &[]);
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).into_owned()
        }

        fn task(&self, on_pr: &str) -> Output {
            self.asked("/lair fix the failing test", on_pr)
        }

        fn asked(&self, comment: &str, on_pr: &str) -> Output {
            let env = [("BODY", comment), ("NUMBER", "5"), ("ON_PR", on_pr)];
            self.run(&script("Do the task"), &env)
        }

        fn read(&self, file: impl AsRef<Path>) -> String {
            std::fs::read_to_string(self.0.join(file)).unwrap_or_default()
        }
    }

    impl Drop for Runner {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_task_never_touches_a_pull_request_from_a_fork() {
        // Also when gh can't say whether it is one.
        for view in ["echo true", "exit 1"] {
            let r = Runner::new();
            r.stub("gh", &format!("[ \"$1 $2\" != 'pr view' ] || {{ {view}; }}"));
            let out = r.task("true");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let gh = r.read("gh.log");
            assert!(!gh.contains("checkout"), "{gh}");
            assert!(gh.contains("pull requests from forks"), "it says why: {gh}");
            assert_eq!(r.read("lair.log"), "", "lair never ran");
        }
    }

    #[test]
    fn a_task_opens_a_pull_request() {
        let r = Runner::new();
        r.stub("gh", "case \"$1 $2\" in 'pr view') echo false ;; 'pr create') echo https://pr/9 ;; esac");
        r.stub("lair", "echo 'It was the import.'; echo two > a.txt");
        let out = r.task("true");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let gh = r.read("gh.log");
        assert!(gh.contains("pr\ncheckout\n5\n"), "the branch's own pull request is checked out: {gh}");
        assert!(gh.contains("lair opened https://pr/9\n") && !gh.contains("--draft"), "{gh}");
        assert_eq!(r.read("output"), "pr-url=https://pr/9\n");
        assert_eq!(r.sh("git show origin/lair/5-77:a.txt"), "two\n");
        assert!(r.read("temp/body.md").starts_with("It was the import.\n"));
    }

    #[test]
    fn a_long_comment_still_gets_its_pull_request() {
        let r = Runner::new();
        r.stub("gh", "[ \"$1 $2\" != 'pr create' ] || echo https://pr/9");
        r.stub("lair", "echo 'Done.'; echo two > a.txt");
        let out = r.asked(&format!("/lair fix the import\n{}", "a line of a log\n".repeat(7000)), "false");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(r.read("gh.log").contains("lair: fix the import\n"));
    }

    #[test]
    fn a_task_whose_checks_fail_still_replies_and_keeps_the_work() {
        let r = Runner::new();
        // A plan without draft pull requests: gh refuses `--draft`.
        r.stub("gh", "[ \"$1 $2\" != 'pr create' ] || { [[ \"$*\" != *--draft* ]] && echo https://pr/9; }");
        r.stub("lair", "echo 'Half done.'; echo two > a.txt; exit 1");
        let out = r.task("false");
        assert_eq!(out.status.code(), Some(1), "the job still shows the failure");
        let gh = r.read("gh.log");
        assert!(gh.contains("--draft") && gh.contains("lair opened https://pr/9. **lair could not confirm"), "{gh}");
        assert!(r.read("temp/body.md").contains("could not confirm"));
        assert_eq!(r.sh("git show origin/lair/5-77:a.txt"), "two\n");

        // Nothing changed and nothing said: the thread still hears about it.
        let r = Runner::new();
        r.stub("lair", "exit 1");
        assert_eq!(r.task("false").status.code(), Some(1));
        assert!(r.read("gh.log").contains("issue\ncomment\n5\n"));
        assert!(r.read("temp/comment.md").contains("lair stopped before it answered."));
    }

    #[test]
    fn a_review_names_the_model_the_way_lair_reads_it() {
        let r = Runner::new();
        let review = r#"{"truncated": true, "findings": [{"severity": "high", "file": "a.rs", "line": 3, "title": "t", "detail": ""}], "answer": ""}"#;
        r.stub("lair", &format!("echo '{review}'"));
        let out = r.run(&script("Review the pull request"), &[("PR", "42"), ("MODEL", "claude-sonnet-5-5@anthropic")]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let log = r.read("lair.log");
        let cli = crate::Cli::try_parse_from(std::iter::once("lair").chain(log.lines())).unwrap();
        let Some(crate::Cmd::Review { base, pr, json, tui }) = cli.cmd else { panic!("{log}") };
        // With --pr, the one name is the model (see `Cmd::Review` in main.rs).
        assert_eq!((base.as_deref(), pr, json), (Some("claude-sonnet-5-5@anthropic"), Some(42), true));
        assert!(tui.model.models.is_empty(), "--model names a .gguf file");
        let body = r.read("temp/review.md");
        assert!(body.contains("- **high** `a.rs:3` t") && body.contains("too long to show"), "{body}");
    }

    #[test]
    fn every_provider_is_registered_in_a_form_lair_accepts() {
        for (provider, model, models) in [
            ("anthropic", "", 3),
            ("anthropic", "sonnet-5-5@anthropic", 3),
            ("anthropic", "claude-sonnet-5-5@anthropic", 1),
            ("openai", "gpt-5@openai", 1),
            ("gemini", "gemini-3-pro@gemini", 1),
        ] {
            let r = Runner::new();
            r.stub("lair", "exec sleep 30");
            r.stub("curl", "[ \"$2\" != -X ] || cat > ../temp/sent.json");
            let out = r.run(&script("Add the cloud provider"), &[("PROVIDER", provider), ("MODEL", model)]);
            assert!(out.status.success(), "{provider}: {}", String::from_utf8_lossy(&out.stderr));
            let mut sent: serde_json::Value = serde_json::from_str(&r.read("temp/sent.json")).unwrap();
            let providers = crate::cloud::validated(serde_json::from_value(sent["providers"].take()).unwrap()).unwrap();
            assert_eq!(providers[0].models().len(), models, "{provider} {model}");
            assert!(model.is_empty() || model.starts_with(&providers[0].models()[0]) || models > 1);
        }
        // Nothing to offer: say what is missing rather than fail on lair's 400.
        let r = Runner::new();
        let out = r.run(&script("Add the cloud provider"), &[("PROVIDER", "openai"), ("MODEL", "auto")]);
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("<name>@openai"));
    }
}
