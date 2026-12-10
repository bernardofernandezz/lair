//! Undo for the agent's file tools: before one changes a file, its bytes are kept in memory so the TUI
//! can put them back. Only file tools are covered; what `run_command` does can't be undone.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::Result;
use serde_json::Value;

/// Tools whose `path` argument is snapshot before they run.
const FILE_TOOLS: [&str; 3] = ["write_file", "edit_file", "delete_file"];
/// The oldest checkpoints go first past either limit.
const MAX_ENTRIES: usize = 200;
const MAX_BYTES: usize = 64 << 20;

#[derive(Clone)]
pub struct Checkpoint {
    pub conv: String,
    /// The tool call this undoes.
    pub call: String,
    pub tool: String,
    pub path: PathBuf,
    /// `None`: the file did not exist.
    pub before: Option<Vec<u8>>,
    pub time: Instant,
}

impl Checkpoint {
    /// Lines the file has now minus before the edit, for `/timeline`.
    pub fn lines_delta(&self) -> i64 {
        let lines = |b: &[u8]| b.iter().filter(|&&c| c == b'\n').count() as i64;
        std::fs::read(&self.path).map_or(0, |b| lines(&b)) - self.before.as_deref().map_or(0, lines)
    }

    fn restore(&self) -> Result<()> {
        match &self.before {
            Some(bytes) => {
                if let Some(dir) = self.path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&self.path, bytes)?;
            }
            None => match std::fs::remove_file(&self.path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Checkpoints(Mutex<VecDeque<Checkpoint>>);

impl Checkpoints {
    /// Snapshots the file a file tool is about to change, resolved like the tools do. Other tools, and
    /// paths the tool will refuse anyway, are ignored.
    pub fn record(&self, conv: &str, call: &str, tool: &str, workspace: &Path, arguments: &Value) {
        if !FILE_TOOLS.contains(&tool) {
            return;
        }
        let rel = arguments.get("path").and_then(Value::as_str).unwrap_or_default();
        let Ok(path) = crate::jail::creatable(workspace, rel) else { return };
        let before = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return,
        };
        let mut all = self.0.lock().unwrap();
        all.push_back(Checkpoint {
            conv: conv.into(),
            call: call.into(),
            tool: tool.into(),
            path,
            before,
            time: Instant::now(),
        });
        while all.len() > MAX_ENTRIES
            || all.iter().map(|c| c.before.as_ref().map_or(0, Vec::len)).sum::<usize>() > MAX_BYTES
        {
            all.pop_front();
        }
    }

    /// Drops the checkpoint of a call that failed, unless the file changed all the same (a write that left a
    /// syntax error, or that the disk cut short): what it held is then still needed.
    pub fn forget(&self, call: &str) {
        self.0.lock().unwrap().retain(|c| c.call != call || std::fs::read(&c.path).ok() != c.before);
    }

    /// The conversation's checkpoints, oldest first.
    pub fn list(&self, conv: &str) -> Vec<Checkpoint> {
        self.0.lock().unwrap().iter().filter(|c| c.conv == conv).cloned().collect()
    }

    /// The checkpoint of `call` and the file's bytes right after it: the next snapshot of the same file in
    /// this conversation, else what it holds now (`None`: absent).
    pub fn change(&self, conv: &str, call: &str) -> Option<(Checkpoint, Option<Vec<u8>>)> {
        let all = self.0.lock().unwrap();
        let i = all.iter().position(|c| c.conv == conv && c.call == call)?;
        let c = all[i].clone();
        let next = all.iter().skip(i + 1).find(|n| n.conv == conv && n.path == c.path);
        let after = match next {
            Some(n) => n.before.clone(),
            None => std::fs::read(&c.path).ok(),
        };
        Some((c, after))
    }

    /// Every file the conversation changed, in the order first touched, with its bytes before the first
    /// change (`None`: the agent created it).
    pub fn files(&self, conv: &str) -> Vec<(PathBuf, Option<Vec<u8>>)> {
        let mut out: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
        for c in self.0.lock().unwrap().iter().filter(|c| c.conv == conv) {
            if !out.iter().any(|(p, _)| *p == c.path) {
                out.push((c.path.clone(), c.before.clone()));
            }
        }
        out
    }

    /// Puts `path` back as it was before the conversation first changed it, and forgets those changes.
    /// False when the conversation never changed it.
    pub fn revert_file(&self, conv: &str, path: &Path) -> Result<bool> {
        let mut all = self.0.lock().unwrap();
        let Some(first) = all.iter().find(|c| c.conv == conv && c.path == path) else { return Ok(false) };
        first.restore()?;
        all.retain(|c| !(c.conv == conv && c.path == path));
        Ok(true)
    }

    /// Takes back one hunk of `call`'s change: the lines `after` (with their context) become `before`
    /// again in the file, at the match nearest `line`. `before` must come from the file as it was before
    /// the call, so a client can only restore what was there. Later snapshots of the file get the same
    /// replacement, so undoing a later edit doesn't bring the hunk back.
    pub fn reject(&self, conv: &str, call: &str, before: &str, after: &str, line: usize) -> Result<PathBuf> {
        let mut all = self.0.lock().unwrap();
        let Some(i) = all.iter().position(|c| c.conv == conv && c.call == call) else {
            anyhow::bail!("that change is no longer known; it may have been undone")
        };
        let path = all[i].path.clone();
        let old = String::from_utf8_lossy(all[i].before.as_deref().unwrap_or_default()).into_owned();
        if !old.contains(before) {
            anyhow::bail!("that hunk isn't part of this change");
        }
        let now = std::fs::read_to_string(&path)?;
        let Some(new) = replace_lines(&now, after, before, line) else {
            anyhow::bail!("the file changed since; those lines aren't there any more")
        };
        std::fs::write(&path, new)?;
        for c in all.iter_mut().skip(i + 1).filter(|c| c.conv == conv && c.path == path) {
            if let Some(text) = c.before.as_deref().and_then(|b| std::str::from_utf8(b).ok())
                && let Some(fixed) = replace_lines(text, after, before, 0)
            {
                c.before = Some(fixed.into_bytes());
            }
        }
        Ok(path)
    }

    /// Reverts the conversation's latest checkpoint; `None` when there is none. A failed revert stays listed.
    pub fn undo(&self, conv: &str) -> Result<Option<Checkpoint>> {
        let mut all = self.0.lock().unwrap();
        let Some(i) = all.iter().rposition(|c| c.conv == conv) else { return Ok(None) };
        all[i].restore()?;
        Ok(all.remove(i))
    }
}

/// `text` with the whole lines `find` (lines joined by `\n`) replaced by `with`, at the match whose first
/// line is nearest line `near` (0-based); `None` when `find` isn't there.
fn replace_lines(text: &str, find: &str, with: &str, near: usize) -> Option<String> {
    let at_line = |i: usize| i == 0 || text.as_bytes()[i - 1] == b'\n';
    let ends_line = |j: usize| j == text.len() || text.as_bytes()[j] == b'\n';
    let start = if find.is_empty() {
        // Only an empty file has an empty block to replace.
        text.is_empty().then_some(0)?
    } else {
        text.match_indices(find)
            .map(|(i, _)| i)
            .filter(|&i| at_line(i) && ends_line(i + find.len()))
            .min_by_key(|&i| text[..i].matches('\n').count().abs_diff(near))?
    };
    let (mut a, mut b) = (start, start + find.len());
    // Removing a block entirely also removes the line break that kept it apart.
    if with.is_empty() && !find.is_empty() {
        if b < text.len() {
            b += 1;
        } else {
            a = a.saturating_sub(1);
        }
    }
    Some(format!("{}{with}{}", &text[..a], &text[b..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn edits_revert_newest_first_back_to_absent() {
        let ws = std::env::temp_dir().join(format!("lair-checkpoint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let cps = Checkpoints::default();
        let file = ws.join("a.txt");
        let args = json!({"path": "a.txt"});

        cps.record("c", "1", "write_file", &ws, &args);
        std::fs::write(&file, "one").unwrap();
        cps.record("c", "2", "edit_file", &ws, &args);
        std::fs::write(&file, "two").unwrap();
        cps.record("other", "3", "write_file", &ws, &json!({"path": "b.txt"}));
        cps.record("c", "4", "run_command", &ws, &json!({"command": "rm a.txt"}));
        cps.record("c", "5", "write_file", &ws, &json!({"path": "../escape.txt"}));
        cps.record("c", "6", "edit_file", &ws, &args);
        cps.forget("6");
        assert_eq!(cps.list("c").iter().map(|c| c.call.as_str()).collect::<Vec<_>>(), ["1", "2"]);
        // A call that failed after it had written the file keeps its checkpoint.
        cps.record("c", "7", "write_file", &ws, &args);
        std::fs::write(&file, "broken(").unwrap();
        cps.forget("7");
        assert_eq!(cps.undo("c").unwrap().unwrap().call, "7");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "two");

        assert_eq!(cps.undo("c").unwrap().unwrap().call, "2");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
        assert_eq!(cps.undo("c").unwrap().unwrap().call, "1");
        assert!(!file.exists(), "created by the agent, so undo removes it");
        assert!(cps.undo("c").unwrap().is_none());
        assert_eq!(cps.list("other").len(), 1, "other conversations keep theirs");
        let _ = std::fs::remove_dir_all(ws);
    }

    #[test]
    fn hunks_go_back_where_they_were() {
        assert_eq!(replace_lines("a\nB\nc\n", "a\nB\nc", "a\nb\nc", 0).unwrap(), "a\nb\nc\n");
        // The match nearest the hunk's line wins over an earlier identical one.
        assert_eq!(replace_lines("x\ny\nx\n", "x", "z", 2).unwrap(), "x\ny\nz\n");
        assert!(replace_lines("ax\n", "x", "z", 0).is_none(), "whole lines only");
        assert_eq!(replace_lines("a\nnew\n", "new", "", 1).unwrap(), "a\n");
        assert_eq!(replace_lines("", "", "was\n", 0).unwrap(), "was\n");
    }

    #[test]
    fn rejecting_a_hunk_and_reverting_a_file() {
        let ws = std::env::temp_dir().join(format!("lair-checkpoint-hunk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let cps = Checkpoints::default();
        let file = ws.join("a.txt");
        let args = json!({"path": "a.txt"});
        std::fs::write(&file, "1\n2\n3\n4\n").unwrap();
        cps.record("c", "1", "edit_file", &ws, &args);
        std::fs::write(&file, "one\n2\n3\nfour\n").unwrap();
        cps.record("c", "2", "edit_file", &ws, &args);
        std::fs::write(&file, "one\n2\n3\nfour\nfive\n").unwrap();

        let (c, after) = cps.change("c", "1").unwrap();
        assert_eq!((c.before.unwrap(), after.unwrap()), (b"1\n2\n3\n4\n".to_vec(), b"one\n2\n3\nfour\n".to_vec()));
        assert!(cps.reject("c", "1", "evil", "one", 0).is_err(), "only text the file had can come back");
        cps.reject("c", "1", "1\n2", "one\n2", 0).unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "1\n2\n3\nfour\nfive\n");
        cps.undo("c").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "1\n2\n3\nfour\n", "the rejected hunk stays out");

        assert_eq!(cps.files("c").len(), 1);
        assert!(cps.revert_file("c", &c.path).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "1\n2\n3\n4\n");
        assert!(cps.list("c").is_empty());
        assert!(!cps.revert_file("c", &c.path).unwrap());
        let _ = std::fs::remove_dir_all(ws);
    }
}
