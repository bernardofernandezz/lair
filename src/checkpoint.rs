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

    /// Drops the checkpoint of a call that failed: it changed nothing worth undoing.
    pub fn forget(&self, call: &str) {
        self.0.lock().unwrap().retain(|c| c.call != call);
    }

    /// The conversation's checkpoints, oldest first.
    pub fn list(&self, conv: &str) -> Vec<Checkpoint> {
        self.0.lock().unwrap().iter().filter(|c| c.conv == conv).cloned().collect()
    }

    /// Reverts the conversation's latest checkpoint; `None` when there is none. A failed revert stays listed.
    pub fn undo(&self, conv: &str) -> Result<Option<Checkpoint>> {
        let mut all = self.0.lock().unwrap();
        let Some(i) = all.iter().rposition(|c| c.conv == conv) else { return Ok(None) };
        all[i].restore()?;
        Ok(all.remove(i))
    }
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

        assert_eq!(cps.undo("c").unwrap().unwrap().call, "2");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
        assert_eq!(cps.undo("c").unwrap().unwrap().call, "1");
        assert!(!file.exists(), "created by the agent, so undo removes it");
        assert!(cps.undo("c").unwrap().is_none());
        assert_eq!(cps.list("other").len(), 1, "other conversations keep theirs");
        let _ = std::fs::remove_dir_all(ws);
    }
}
