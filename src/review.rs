//! `lair review [<base>]` and `lair review --pr <N>`: the agent reads a diff and the code around it and
//! reports findings ranked by severity, as text or `--json`. One ordinary turn (`turn::run`) with review
//! instructions; every tool that would change something or reach outside is denied, so it only reads.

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
        Some(n) => (format!("pull request #{n}"), pr_diff(n)?),
        None => {
            let base = match base {
                Some(b) => b,
                None => merge_base()?,
            };
            (format!("changes since {base}"), git(&["diff", &base])?)
        }
    };
    if diff.trim().is_empty() {
        bail!("nothing to review: no {what}");
    }
    let shown: String = diff.chars().take(MAX_DIFF).collect();
    let cut = if shown.len() < diff.len() { "\n[diff cut here; read the files for the rest]" } else { "" };
    let content = format!("{TASK}\n\nThe {what}:\n<diff>\n{shown}{cut}\n</diff>");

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
        workspace: None,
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
    if json {
        let out = serde_json::json!({ "reviewed": what, "findings": findings, "answer": answer.trim() });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if findings.is_empty() {
        println!("{}", if answer.contains("NO FINDINGS") { "No findings." } else { answer.trim() });
    } else {
        print!("{}", render(&findings));
    }
    Ok(())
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

fn git(args: &[&str]) -> Result<String> {
    let out = Command::new("git").args(args).output().context("could not run git; is it installed?")?;
    if !out.status.success() {
        bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Where this branch left the default branch (origin's HEAD, else main or master).
fn merge_base() -> Result<String> {
    let default = git(&["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .map(|s| s.trim().to_owned())
        .ok()
        .or_else(|| {
            ["origin/main", "origin/master", "main", "master"]
                .into_iter()
                .find(|b| git(&["rev-parse", "--verify", "--quiet", b]).is_ok())
                .map(str::to_owned)
        })
        .context("could not find the default branch; name the base, e.g. `lair review main`")?;
    Ok(git(&["merge-base", "HEAD", &default])?.trim().to_owned())
}

fn pr_diff(n: u64) -> Result<String> {
    if !crate::agent::tools::on_path("gh") {
        bail!(
            "`lair review --pr` needs the GitHub CLI (gh): install it from https://cli.github.com, or review a branch with `lair review <base>`"
        );
    }
    let out = Command::new("gh").args(["pr", "diff", &n.to_string()]).output().context("could not run gh")?;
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
}
