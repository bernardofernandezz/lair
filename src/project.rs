//! Code mode's project folder: checking a folder someone picked, the system's folder dialog, and a cheap
//! look at what is in it (test command, TODOs, README, uncommitted changes) that becomes three task
//! suggestions for the empty screen in the desktop app and the TUI's welcome box.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::Serialize;
use serde_json::Value;

/// `git -C dir args…`'s trimmed output; `None` without git, outside a repo, or when it fails.
pub fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args).stdin(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // The desktop app has no console, so each git call would flash one.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A folder someone chose to work in: absolute, existing, a directory; answered canonical, so the path
/// jail compares it like the paths it resolves.
pub fn folder(raw: &str) -> Result<PathBuf> {
    let p = Path::new(raw.trim());
    if raw.contains('\0') || !p.is_absolute() {
        bail!("give the full path of a folder, like /home/you/project");
    }
    let Ok(canonical) = p.canonicalize() else { bail!("{} doesn't exist", p.display()) };
    if !canonical.is_dir() {
        bail!("{} is a file, not a folder", p.display());
    }
    Ok(canonical)
}

/// The folder `lair app` opens Code mode on: the one named, else the current folder when it was started
/// from a terminal inside a git checkout. `None`: the app opens as it was left.
pub fn launch_folder(named: Option<&Path>, cwd: &Path, from_terminal: bool) -> Result<Option<PathBuf>> {
    if let Some(p) = named {
        let abs = if p.is_absolute() { p.to_path_buf() } else { cwd.join(p) };
        return folder(&abs.to_string_lossy()).map(Some);
    }
    Ok((from_terminal && cwd.ancestors().any(|d| d.join(".git").exists())).then(|| cwd.to_path_buf()))
}

/// Asks the system's folder dialog for a folder; `Ok(None)` when it was cancelled, an error when this
/// system has no dialog lair knows how to open (the UI then takes a typed path).
pub fn pick_folder() -> Result<Option<PathBuf>> {
    #[cfg(target_os = "macos")]
    let tries: &[(&str, &[&str])] =
        &[("osascript", &["-e", "POSIX path of (choose folder with prompt \"Open a project\")"])];
    #[cfg(windows)]
    let tries: &[(&str, &[&str])] = &[(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; \
             if ($d.ShowDialog() -eq 'OK') { $d.SelectedPath }",
        ],
    )];
    #[cfg(not(any(target_os = "macos", windows)))]
    let tries: &[(&str, &[&str])] = &[
        ("zenity", &["--file-selection", "--directory", "--title=Open a project"]),
        ("kdialog", &["--getexistingdirectory", "--title", "Open a project"]),
        ("qarma", &["--file-selection", "--directory", "--title=Open a project"]),
    ];
    for (bin, args) in tries {
        let Ok(out) = Command::new(bin).args(*args).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
            continue; // not installed
        };
        let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        // Every one of them exits non-zero with nothing printed when cancelled.
        return Ok((!path.is_empty()).then(|| PathBuf::from(path)));
    }
    bail!("no folder dialog on this system; type the folder's path instead")
}

/// What the empty screen knows about a project.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Project {
    pub readme: bool,
    /// How the project runs its tests, as a command (not run).
    pub test: Option<String>,
    /// `package.json`'s `lint` script, as a command.
    pub lint: Option<String>,
    /// TODO and FIXME comments in tracked files, and where the first one is (`src/a.rs:12`).
    pub todos: usize,
    pub first_todo: Option<String>,
    /// Files changed since the last commit.
    pub dirty: usize,
    /// Three things to ask, best first.
    pub suggestions: Vec<Suggestion>,
}

/// One task to offer: `key` picks the wording (in the UI's language), `arg` fills it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Suggestion {
    pub key: &'static str,
    pub arg: String,
}

impl Suggestion {
    /// The English line the TUI shows.
    pub fn line(&self) -> String {
        let a = &self.arg;
        match self.key {
            "review" => format!("review the {a} uncommitted changes"),
            "tests" if a.is_empty() => "find how to run the tests, run them and fix what fails".into(),
            "tests" => format!("run `{a}` and fix what fails"),
            "todos" => format!("resolve the TODO at {a}"),
            "readme" => "write a README for this project".into(),
            "lint" => format!("run `{a}` and fix the warnings"),
            "improve" => "suggest three improvements".into(),
            _ => "map this project".into(),
        }
    }
}

/// How long a look at a folder is reused: the empty screen asks on every visit.
const FRESH: Duration = Duration::from_secs(30);

static SEEN: Mutex<Option<HashMap<PathBuf, (Instant, Project)>>> = Mutex::new(None);

/// [`look`], reused for [`FRESH`].
pub fn detect(dir: &Path) -> Project {
    if let Some((at, p)) = SEEN.lock().unwrap().get_or_insert_default().get(dir)
        && at.elapsed() < FRESH
    {
        return p.clone();
    }
    let p = look(dir);
    SEEN.lock().unwrap().get_or_insert_default().insert(dir.to_path_buf(), (Instant::now(), p.clone()));
    p
}

/// Reads a few files and asks git twice; never runs the project's own commands.
fn look(dir: &Path) -> Project {
    let has = |f: &str| dir.join(f).exists();
    let pkg =
        std::fs::read_to_string(dir.join("package.json")).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let script = |name: &str| pkg.as_ref()?.pointer(&format!("/scripts/{name}"))?.as_str().map(str::to_owned);
    let runner = if has("bun.lock") || has("bun.lockb") {
        "bun run"
    } else if has("pnpm-lock.yaml") {
        "pnpm"
    } else if has("yarn.lock") {
        "yarn"
    } else {
        "npm run"
    };
    let test = match script("test") {
        // `npm init` writes a test script that only fails.
        // npm spells it `npm test`; `bun test` would be bun's own runner, not the script.
        Some(t) if !t.contains("no test specified") && runner == "npm run" => Some("npm test".into()),
        Some(t) if !t.contains("no test specified") => Some(format!("{runner} test")),
        _ if has("Cargo.toml") => Some("cargo test".into()),
        _ if has("go.mod") => Some("go test ./...".into()),
        _ => crate::agent::tools::detect_check(dir),
    };
    let lint = script("lint").map(|_| format!("{runner} lint"));
    let readme = std::fs::read_dir(dir)
        .map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().to_ascii_lowercase().starts_with("readme")))
        .unwrap_or(false);
    // shortcut: TODOs are only counted in git checkouts (git grep is fast); walk the folder if non-git
    // projects need it.
    let hits = git(dir, &["grep", "-n", "-I", "-w", "-E", "TODO|FIXME", "--", "."]).unwrap_or_default();
    let todos = hits.lines().count();
    let first_todo = hits.lines().next().and_then(|l| {
        let mut it = l.splitn(3, ':');
        Some(format!("{}:{}", it.next()?, it.next()?))
    });
    let dirty = git(dir, &["status", "--porcelain", "--", "."]).map_or(0, |s| s.lines().count());
    let mut p = Project { readme, test, lint, todos, first_todo, dirty, suggestions: Vec::new() };
    p.suggestions = suggest(&p);
    p
}

/// The three most useful of what the project offers; general ones fill the rest.
fn suggest(p: &Project) -> Vec<Suggestion> {
    let s = |key, arg: String| Suggestion { key, arg };
    let candidates = [
        (p.dirty > 0).then(|| s("review", p.dirty.to_string())),
        // Without a known command the agent finds out how the project tests itself.
        Some(s("tests", p.test.clone().unwrap_or_default())),
        p.first_todo.clone().map(|t| s("todos", t)),
        (!p.readme).then(|| s("readme", String::new())),
        p.lint.clone().map(|l| s("lint", l)),
        Some(s("map", String::new())),
        Some(s("improve", String::new())),
    ];
    candidates.into_iter().flatten().take(3).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("lair-project-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn folders_must_be_absolute_existing_directories() {
        let dir = temp("folder");
        std::fs::write(dir.join("f"), "").unwrap();
        assert_eq!(folder(&dir.to_string_lossy()).unwrap(), dir.canonicalize().unwrap());
        assert!(folder("relative/path").is_err());
        assert!(folder(&dir.join("f").to_string_lossy()).is_err(), "a file");
        assert!(folder(&dir.join("missing").to_string_lossy()).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_app_opens_the_named_folder_or_a_repo_it_was_started_in() {
        let dir = temp("launch");
        let sub = dir.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        assert_eq!(launch_folder(None, &sub, true).unwrap(), None, "not a repo");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        assert_eq!(launch_folder(None, &sub, true).unwrap(), Some(sub.clone()));
        assert_eq!(launch_folder(None, &sub, false).unwrap(), None, "a launcher, not a terminal");
        assert_eq!(launch_folder(Some(Path::new("src")), &dir, false).unwrap(), Some(sub.canonicalize().unwrap()));
        assert!(launch_folder(Some(Path::new("nope")), &dir, false).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn suggestions_prefer_what_the_project_needs() {
        let dir = temp("look");
        std::fs::write(dir.join("package.json"), r#"{"scripts":{"test":"vitest","lint":"eslint ."}}"#).unwrap();
        std::fs::write(dir.join("bun.lock"), "").unwrap();
        let p = look(&dir);
        assert_eq!(
            (p.test.as_deref(), p.lint.as_deref(), p.readme),
            (Some("bun run test"), Some("bun run lint"), false)
        );
        let keys: Vec<_> = p.suggestions.iter().map(|s| s.key).collect();
        assert_eq!(keys, ["tests", "readme", "lint"]);

        let full = Project { dirty: 2, first_todo: Some("a.rs:3".into()), readme: true, ..p.clone() };
        let keys: Vec<_> = suggest(&full).iter().map(|s| s.key).collect();
        assert_eq!(keys, ["review", "tests", "todos"]);
        let bare = Project { readme: true, ..Default::default() };
        assert_eq!(suggest(&bare).iter().map(|s| s.key).collect::<Vec<_>>(), ["tests", "map", "improve"]);
        assert_eq!(suggest(&full)[2].line(), "resolve the TODO at a.rs:3");
        let _ = std::fs::remove_dir_all(dir);
    }
}
