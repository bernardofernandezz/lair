//! An append-only record of every tool the agent ran, at `<data>/audit.jsonl`, and of each turn's receipt
//! after its tools: what an agent did on this machine stays answerable after its chat is gone.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::receipt::{Receipt, Verdict};
use crate::store::ToolStatus;

/// Strings longer than this (file contents, patches) are kept only as their length.
const BIG: usize = 200;

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    /// Unix seconds.
    pub at: u64,
    pub conv: String,
    pub tool: String,
    pub subject: String,
    pub arguments: Value,
    pub status: ToolStatus,
    /// The sandbox mode `run_command` ran under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<String>,
    /// The turn's receipt, on the line that ends a turn (`tool` is `receipt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
}

static PATH: OnceLock<PathBuf> = OnceLock::new();

/// Turns the log on for this process; until then (tests, plain chat) nothing is written.
pub fn open(data: &Path) {
    let path = file(data);
    // One from before lair kept it private.
    if path.exists()
        && let Err(e) = crate::util::keep_private(&path)
    {
        eprintln!("lair: could not make {} private: {e}", path.display());
    }
    let _ = PATH.set(path);
}

pub fn file(data: &Path) -> PathBuf {
    data.join("audit.jsonl")
}

pub fn path() -> Option<&'static Path> {
    PATH.get().map(PathBuf::as_path)
}

/// Logs one tool call. A log that can't be written is reported, never a reason to fail the turn.
pub fn record(conv: &str, tool: &str, subject: &str, arguments: &Value, status: ToolStatus, sandbox: Option<String>) {
    let Some(path) = path() else { return };
    let entry = Entry {
        at: now(),
        conv: conv.to_owned(),
        tool: tool.to_owned(),
        subject: subject.to_owned(),
        arguments: shrunk(arguments),
        status,
        sandbox,
        receipt: None,
    };
    write(path, &entry);
}

/// Logs the receipt that ends a turn, after the turn's tools.
pub fn receipt(conv: &str, r: &Receipt) {
    let Some(path) = path() else { return };
    let entry = Entry {
        at: now(),
        conv: conv.to_owned(),
        tool: "receipt".into(),
        subject: r.summary(),
        arguments: Value::Null,
        status: if r.verdict == Verdict::Failing { ToolStatus::Error } else { ToolStatus::Ok },
        sandbox: None,
        receipt: Some(r.clone()),
    };
    write(path, &entry);
}

/// A log that can't be written is reported, never a reason to fail the turn.
fn write(path: &Path, entry: &Entry) {
    if let Err(e) = append(path, entry) {
        eprintln!("lair: could not write the audit log {}: {e:#}", path.display());
    }
}

fn append(path: &Path, entry: &Entry) -> Result<()> {
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    // It holds commands and their arguments.
    if !path.exists() {
        crate::util::keep_private(path)?;
    }
    // One write per line, so concurrent turns can't interleave inside one.
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(&line)?;
    Ok(())
}

/// `arguments` with every big string replaced by its size.
fn shrunk(v: &Value) -> Value {
    match v {
        Value::String(s) if s.len() > BIG => json!(format!("<{} bytes>", s.len())),
        Value::Array(a) => a.iter().map(shrunk).collect(),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), shrunk(v))).collect()),
        v => v.clone(),
    }
}

/// The last `n` entries, oldest first; an absent log is an empty one.
pub fn recent(path: &Path, n: usize) -> Result<Vec<Entry>> {
    let text = match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let lines: Vec<&str> = text.lines().collect();
    Ok(lines[lines.len().saturating_sub(n)..].iter().filter_map(|l| serde_json::from_str(l).ok()).collect())
}

impl Entry {
    /// One line for people: `3m ago  run_command  ok  cargo test  [sandbox auto]  · chat 1a2b3c4d`.
    pub fn line(&self, now: u64) -> String {
        let ago = now.saturating_sub(self.at);
        let ago = match ago {
            0..60 => format!("{ago}s"),
            60..3600 => format!("{}m", ago / 60),
            3600..86400 => format!("{}h", ago / 3600),
            _ => format!("{}d", ago / 86400),
        };
        let sandbox = self.sandbox.as_ref().map(|s| format!("  [sandbox {s}]")).unwrap_or_default();
        let conv: String = self.conv.chars().take(8).collect();
        let status = format!("{:?}", self.status).to_lowercase();
        let mut line = format!("{ago:>4} ago  {}  {status}  {}{sandbox}  · chat {conv}", self.tool, self.subject);
        // A receipt reads as one line per item under its turn's tools.
        for (mark, item) in self.receipt.iter().flat_map(Receipt::lines) {
            line.push_str(&format!("\n          {} {item}", mark.glyph()));
        }
        line
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip_with_big_fields_reduced_to_their_size() {
        let dir = std::env::temp_dir().join(format!("lair-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = file(&dir);
        assert!(recent(&path, 10).unwrap().is_empty());

        let big = "x".repeat(5000);
        for (i, tool) in ["write_file", "run_command", "read_file"].iter().enumerate() {
            let entry = Entry {
                at: 1000 + i as u64,
                conv: "c1".into(),
                tool: (*tool).into(),
                subject: "src/a.rs".into(),
                arguments: shrunk(&json!({ "path": "src/a.rs", "content": big, "edits": [{ "new": big }] })),
                status: ToolStatus::Ok,
                sandbox: (*tool == "run_command").then(|| "auto".into()),
                receipt: None,
            };
            append(&path, &entry).unwrap();
        }
        let mut got = recent(&path, 2).unwrap();
        assert_eq!(got.iter().map(|e| e.tool.as_str()).collect::<Vec<_>>(), ["run_command", "read_file"]);
        assert_eq!(got[0].arguments["content"], "<5000 bytes>");
        assert_eq!(got[0].arguments["edits"][0]["new"], "<5000 bytes>");
        assert_eq!(got[0].arguments["path"], "src/a.rs");
        assert_eq!(got[0].line(1001 + 120), "  2m ago  run_command  ok  src/a.rs  [sandbox auto]  · chat c1");
        let r = Receipt { why: "no check ran".into(), ..Default::default() };
        let entry =
            Entry { tool: "receipt".into(), subject: r.summary(), sandbox: None, receipt: Some(r), ..got.remove(0) };
        assert_eq!(
            entry.line(1001),
            "  0s ago  receipt  ok  unverified  · chat c1\n          • unverified: no check ran"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
