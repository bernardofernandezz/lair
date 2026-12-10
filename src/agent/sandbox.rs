//! OS-level sandboxing for the agent's `run_command` tool and the language servers it starts (`lsp.rs`).
//!
//! When enabled, shell commands run inside a platform sandbox that keeps writes inside the workspace,
//! ephemeral `/tmp` and the package managers' download caches. `auto` keeps the network so the agent
//! can install dependencies and talk to the servers it starts; `strict` also blocks the network:
//! - Linux: `bwrap` (bubblewrap) with a read-only root, writable workspace bind, and in strict mode
//!   `--unshare-net`.
//! - macOS: `/usr/bin/sandbox-exec` (Seatbelt) denying file writes outside the workspace and, in strict
//!   mode, outbound network connections.
//! - Windows / environments without a working backend: `auto` falls back to the plain shell; `strict`
//!   refuses to run commands until a sandbox is available (or lair runs inside Docker).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Stdio;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

const SEATBELT_BIN: &str = "/usr/bin/sandbox-exec";
/// Variables that hold lair's and the user's keys. The agent's commands don't get them: what they print goes
/// to the model, and the code they run (a project's tests, an install script) may not be the user's.
const SECRETS: &[&str] = &[
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "HF_TOKEN",
    "LAIR_TOKEN",
    "ANTHROPIC_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
];
const STRICT_UNAVAILABLE: &str = "sandbox mode is strict, but no OS sandbox was found \
                                  (install bubblewrap `bwrap` on Linux, or run lair in Docker)";

/// How `run_command` uses the OS sandbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxMode {
    /// Use the OS sandbox when available (writes confined, network on), otherwise the plain shell.
    #[default]
    Auto,
    /// Require an OS sandbox with no network; refuse to run commands if none is available.
    Strict,
    /// Disable OS sandboxing and run commands directly in the shell.
    Off,
}

impl std::fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::Strict => "strict",
            Self::Off => "off",
        })
    }
}

impl std::str::FromStr for SandboxMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(Self::Auto),
            "strict" => Ok(Self::Strict),
            "off" => Ok(Self::Off),
            _ => Err("expected auto, strict or off".into()),
        }
    }
}

/// Platform sandbox backend detected on this machine.
// Each OS only constructs its own variant in `detect()`, while tests and command builders cover all of them.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Linux `bwrap` (bubblewrap).
    Bubblewrap,
    /// macOS `/usr/bin/sandbox-exec` (Seatbelt).
    Seatbelt,
}

impl Backend {
    pub fn name(self) -> &'static str {
        match self {
            Self::Bubblewrap => "bubblewrap",
            Self::Seatbelt => "seatbelt",
        }
    }
}

/// What `/lair/v1/settings` reports about command sandboxing on this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub mode: SandboxMode,
    pub active: bool,
    pub backend: Option<&'static str>,
    pub detail: String,
}

/// Detects a working OS sandbox backend on this host, if one exists.
pub fn detect() -> Option<Backend> {
    #[cfg(target_os = "linux")]
    {
        bwrap_available().then_some(Backend::Bubblewrap)
    }
    #[cfg(target_os = "macos")]
    {
        Path::new(SEATBELT_BIN).is_file().then_some(Backend::Seatbelt)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn bwrap_available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        // Probe with the real isolation flags once: in unprivileged containers or AppArmor-restricted
        // hosts, `bwrap` may be on PATH yet fail to create mount or network namespaces.
        std::process::Command::new("bwrap")
            .args([
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--unshare-net",
                "--unshare-pid",
                "--die-with-parent",
                "--new-session",
                "--",
                "sh",
                "-c",
                "true",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Current sandbox status for `mode` on this machine.
pub fn status(mode: SandboxMode) -> Status {
    status_for(mode, detect())
}

fn status_for(mode: SandboxMode, backend: Option<Backend>) -> Status {
    match (mode, backend) {
        (SandboxMode::Off, _) => Status {
            mode,
            active: false,
            backend: None,
            detail: "sandboxing is off; commands run directly as your user".into(),
        },
        (_, Some(b)) => Status {
            mode,
            active: true,
            backend: Some(b.name()),
            detail: format!(
                "commands run inside {} (writes only in the workspace, /tmp and package caches; {})",
                b.name(),
                if mode == SandboxMode::Strict { "no network" } else { "network on" }
            ),
        },
        (SandboxMode::Auto, None) => Status {
            mode,
            active: false,
            backend: None,
            detail: "no OS sandbox available; commands run directly as your user \
                     (install bubblewrap `bwrap` on Linux, or run lair in Docker)"
                .into(),
        },
        (SandboxMode::Strict, None) => Status { mode, active: false, backend: None, detail: STRICT_UNAVAILABLE.into() },
    }
}

/// Builds the `tokio::process::Command` to run `cmd` in workspace `ws` under `mode`.
pub fn command(ws: &Path, cmd: &str, mode: SandboxMode) -> Result<Command> {
    Ok(build_command(ws, cmd, mode, detect())?.into())
}

/// The same as a `std` command, for a long-lived process lair talks to from its own threads (language servers).
pub fn std_command(ws: &Path, cmd: &str, mode: SandboxMode) -> Result<std::process::Command> {
    build_command(ws, cmd, mode, detect())
}

fn build_command(ws: &Path, cmd: &str, mode: SandboxMode, backend: Option<Backend>) -> Result<std::process::Command> {
    let mut c = match mode {
        SandboxMode::Off => plain_command(ws, cmd),
        SandboxMode::Auto => match backend {
            Some(Backend::Bubblewrap) => bwrap_command(ws, cmd, true)?,
            Some(Backend::Seatbelt) => seatbelt_command(ws, cmd, true)?,
            None => plain_command(ws, cmd),
        },
        SandboxMode::Strict => match backend {
            Some(Backend::Bubblewrap) => bwrap_command(ws, cmd, false)?,
            Some(Backend::Seatbelt) => seatbelt_command(ws, cmd, false)?,
            None => bail!("{STRICT_UNAVAILABLE}"),
        },
    };
    for key in SECRETS {
        c.env_remove(key);
    }
    Ok(c)
}

/// `cmd` in the plain shell with lair's whole environment: for the commands the user types themselves.
pub fn plain_command(ws: &Path, cmd: &str) -> std::process::Command {
    let shell = if cfg!(windows) { "powershell" } else { "sh" };
    let flags: &[&str] = if cfg!(windows) { &["-NoProfile", "-NonInteractive", "-Command"] } else { &["-c"] };
    let mut c = std::process::Command::new(shell);
    c.args(flags).arg(cmd).current_dir(ws);
    c
}

/// Download caches under the home folder that package managers must write to (npm, pip, uv, cargo,
/// go, bun, maven, gradle, pnpm, yarn). Never folders on PATH such as `~/.cargo/bin`: a program dropped there
/// would run outside the sandbox. pnpm and Yarn keep theirs next to their stores, so only the stores are here.
const CACHES: &[&str] = &[
    ".npm",
    ".cache",
    ".cargo/registry",
    ".cargo/git",
    ".bun/install/cache",
    "go/pkg/mod",
    ".m2/repository",
    ".gradle/caches",
    ".local/share/pnpm/store",
    ".yarn/berry",
];

/// The caches as absolute paths, with the two every JS/Python setup needs created so they can be bound, and
/// the stores of an installed pnpm or Yarn that has none yet.
fn caches() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else { return Vec::new() };
    for dir in [".npm", ".cache"] {
        let _ = std::fs::create_dir_all(home.join(dir));
    }
    for store in [".local/share/pnpm/store", ".yarn/berry"] {
        let _ = std::fs::create_dir(home.join(store));
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path: Vec<PathBuf> = std::env::split_paths(&path).collect();
    off_path(CACHES.iter().map(|c| home.join(c)).collect(), &path)
}

/// `caches` without what would let a command put a program on the user's PATH: a cache that is or holds a
/// PATH folder (`~/.cache/lm-studio/bin`) gives way to the folders in it that don't.
fn off_path(caches: Vec<PathBuf>, path: &[PathBuf]) -> Vec<PathBuf> {
    // As written and without symlinks: a PATH folder may not exist yet, or be a link into a cache.
    let both = |p: &Path| [Some(p.to_owned()), p.canonicalize().ok()].into_iter().flatten();
    let path: Vec<PathBuf> = path.iter().flat_map(|p| both(p)).collect();
    let holds = |dir: &Path| both(dir).any(|d| path.iter().any(|p| p.starts_with(&d)));
    let inside = |dir: &Path| -> Vec<PathBuf> {
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
        entries.map(|e| e.path()).filter(|p| p.is_dir() && !holds(p)).collect()
    };
    caches.into_iter().flat_map(|c| if holds(&c) { inside(&c) } else { vec![c] }).collect()
}

fn bwrap_command(ws: &Path, cmd: &str, net: bool) -> Result<std::process::Command> {
    let ws = ws.canonicalize().with_context(|| format!("workspace {} is not available", ws.display()))?;
    let mut c = std::process::Command::new("bwrap");
    c.args(bwrap_args(&ws, cmd, net, &caches()));
    Ok(c)
}

fn seatbelt_command(ws: &Path, cmd: &str, net: bool) -> Result<std::process::Command> {
    // Canonicalize so symlinks such as `/tmp` -> `/private/tmp` match Seatbelt's real-path rules.
    let ws = ws.canonicalize().with_context(|| format!("workspace {} is not available", ws.display()))?;
    let mut c = std::process::Command::new(SEATBELT_BIN);
    c.args(["-p", &seatbelt_profile(&ws, net, &caches()), "sh", "-c", cmd]).current_dir(&ws);
    Ok(c)
}

/// Arguments passed to `bwrap`: read-only root, ephemeral `/tmp`, writable `ws` and `caches` (those
/// that exist), and with `net` off an isolated network.
pub fn bwrap_args(ws: &Path, cmd: &str, net: bool, caches: &[PathBuf]) -> Vec<OsString> {
    let ws = ws.as_os_str();
    let mut args: Vec<OsString> = vec![
        "--ro-bind".into(),
        "/".into(),
        "/".into(),
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--bind".into(),
        ws.to_owned(),
        ws.to_owned(),
        "--chdir".into(),
        ws.to_owned(),
    ];
    for c in caches {
        args.extend(["--bind-try".into(), c.into(), c.into()]);
    }
    if !net {
        args.push("--unshare-net".into());
    }
    // Its own PID namespace: when lair stops the command, everything it started dies with it.
    args.extend(["--unshare-pid", "--die-with-parent", "--new-session", "--", "sh", "-c"].map(OsString::from));
    args.push(cmd.into());
    args
}

fn escape_seatbelt(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            c => out.push(c),
        }
    }
    out
}

/// Seatbelt profile passed to macOS `sandbox-exec -p`: writes stay in `ws`, `/tmp` and `caches`; without
/// `net`, outbound network access is denied.
pub fn seatbelt_profile(ws: &Path, net: bool, caches: &[PathBuf]) -> String {
    let ws = escape_seatbelt(&ws.to_string_lossy());
    let caches: String = caches
        .iter()
        .map(|c| format!("           (subpath \"{}\")\n", escape_seatbelt(&c.to_string_lossy())))
        .collect();
    let network = if net { "" } else { "(deny network-outbound)\n" };
    format!(
        "(version 1)\n\
         (allow default)\n\
         (deny file-write*)\n\
         (allow file-write*\n\
           (subpath \"{ws}\")\n\
           (subpath \"/tmp\")\n\
           (subpath \"/private/tmp\")\n\
           (subpath \"/dev/null\")\n\
           (subpath \"/dev/tty\")\n\
         {caches})\n\
         {network}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_workspace(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("lair-sandbox-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn sandbox_mode_parses_displays_and_round_trips_json() {
        assert_eq!(SandboxMode::default(), SandboxMode::Auto);
        for (mode, text) in [(SandboxMode::Auto, "auto"), (SandboxMode::Strict, "strict"), (SandboxMode::Off, "off")] {
            assert_eq!(mode.to_string(), text);
            assert_eq!(text.parse::<SandboxMode>().unwrap(), mode);
            let json = serde_json::to_string(&mode).unwrap();
            assert_eq!(json, format!("\"{text}\""));
            assert_eq!(serde_json::from_str::<SandboxMode>(&json).unwrap(), mode);
        }
        for bad in ["", "AUTO", "strict ", "none", "bwrap"] {
            assert!(bad.parse::<SandboxMode>().is_err(), "{bad:?}");
            assert!(serde_json::from_str::<SandboxMode>(&format!("\"{bad}\"")).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn bwrap_args_enforce_read_only_root_writable_workspace_and_no_network() {
        let ws = Path::new("/home/me/workspace");
        let args: Vec<String> =
            bwrap_args(ws, "ls -la", false, &[]).into_iter().map(|s| s.to_string_lossy().into_owned()).collect();
        assert_eq!(
            args,
            [
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
                "--bind",
                "/home/me/workspace",
                "/home/me/workspace",
                "--chdir",
                "/home/me/workspace",
                "--unshare-net",
                "--unshare-pid",
                "--die-with-parent",
                "--new-session",
                "--",
                "sh",
                "-c",
                "ls -la",
            ]
        );
    }

    #[test]
    fn auto_mode_keeps_the_network_and_binds_package_caches() {
        let caches = [std::path::PathBuf::from("/home/me/.npm")];
        let args: Vec<String> = bwrap_args(Path::new("/w"), "npm i", true, &caches)
            .into_iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert!(!args.contains(&"--unshare-net".to_owned()), "{args:?}");
        assert!(args.windows(3).any(|w| w == ["--bind-try", "/home/me/.npm", "/home/me/.npm"]), "{args:?}");
        let profile = seatbelt_profile(Path::new("/w"), true, &caches);
        assert!(!profile.contains("network-outbound") && profile.contains(r#"(subpath "/home/me/.npm")"#));
    }

    #[test]
    fn no_cache_puts_a_folder_on_path_within_reach() {
        let home = temp_workspace("caches");
        for dir in [".local/share/pnpm/store", ".yarn/bin", ".cache/pip", ".cache/lm-studio/bin", ".npm"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        let path = [".local/share/pnpm", ".yarn/bin", ".cache/lm-studio/bin"].map(|d| home.join(d));
        let found = off_path(CACHES.iter().map(|c| home.join(c)).collect(), &path);
        for c in &found {
            assert!(!path.iter().any(|p| p.starts_with(c)), "{} holds a PATH folder", c.display());
        }
        for kept in [".local/share/pnpm/store", ".yarn/berry", ".cache/pip", ".npm"] {
            assert!(found.contains(&home.join(kept)), "{kept} stays writable: {found:?}");
        }
        assert_eq!(off_path(vec![home.join(".cache")], &[]), [home.join(".cache")], "whole when PATH has none of it");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn commands_do_not_see_tokens_and_api_keys() {
        let ws = temp_workspace("secrets");
        for (mode, backend) in [
            (SandboxMode::Off, None),
            (SandboxMode::Auto, None),
            (SandboxMode::Auto, Some(Backend::Bubblewrap)),
            (SandboxMode::Strict, Some(Backend::Seatbelt)),
        ] {
            let cmd = build_command(&ws, "env", mode, backend).unwrap();
            for key in ["GH_TOKEN", "GITHUB_TOKEN", "HF_TOKEN", "LAIR_TOKEN", "ANTHROPIC_API_KEY", "OPENAI_API_KEY"]
                .iter()
                .chain(&["GEMINI_API_KEY", "GOOGLE_API_KEY"])
            {
                assert!(cmd.get_envs().any(|(k, v)| k == *key && v.is_none()), "{mode} {backend:?} leaks {key}");
            }
        }
        assert_eq!(plain_command(&ws, "env").get_envs().count(), 0, "the user's own commands keep all of it");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn seatbelt_profile_escapes_paths_and_restricts_writes_and_network() {
        let profile = seatbelt_profile(Path::new(r#"/tmp/ws "quoted"\sub"#), false, &[]);
        assert!(profile.contains("(version 1)"));
        assert!(profile.contains("(allow default)"));
        assert!(profile.contains("(deny file-write*)"));
        assert!(profile.contains(r#"(subpath "/tmp/ws \"quoted\"\\sub")"#), "{profile}");
        assert!(profile.contains(r#"(subpath "/tmp")"#));
        assert!(profile.contains(r#"(subpath "/private/tmp")"#));
        assert!(profile.contains(r#"(subpath "/dev/null")"#));
        assert!(profile.contains(r#"(subpath "/dev/tty")"#));
        assert!(profile.contains("(deny network-outbound)"));
    }

    #[test]
    fn build_command_handles_all_modes_and_backends_deterministically() {
        let ws = temp_workspace("build");
        let canon = ws.canonicalize().unwrap();

        // Strict fails cleanly when no backend exists.
        let err = build_command(&ws, "echo hi", SandboxMode::Strict, None).unwrap_err();
        assert!(err.to_string().contains("sandbox mode is strict"));
        assert!(err.to_string().contains("bwrap"));

        // Off always uses the plain shell, even when a backend is available.
        let off = build_command(&ws, "echo hi", SandboxMode::Off, Some(Backend::Bubblewrap)).unwrap();
        let expected_shell = if cfg!(windows) { "powershell" } else { "sh" };
        assert_eq!(off.get_program(), expected_shell);
        assert_eq!(off.get_current_dir(), Some(ws.as_path()));

        // Auto falls back to the plain shell when no backend exists.
        let fallback = build_command(&ws, "echo hi", SandboxMode::Auto, None).unwrap();
        assert_eq!(fallback.get_program(), expected_shell);

        // Bubblewrap is used in both Auto and Strict when available.
        for mode in [SandboxMode::Auto, SandboxMode::Strict] {
            let cmd = build_command(&ws, "echo hi", mode, Some(Backend::Bubblewrap)).unwrap();
            assert_eq!(cmd.get_program(), "bwrap");
            let args: Vec<&std::ffi::OsStr> = cmd.get_args().collect();
            assert_eq!(args.last().copied(), Some(std::ffi::OsStr::new("echo hi")));
            assert!(args.contains(&canon.as_os_str()), "canonical workspace is bound");
        }

        // Seatbelt is used in both Auto and Strict when available.
        for mode in [SandboxMode::Auto, SandboxMode::Strict] {
            let cmd = build_command(&ws, "echo hi", mode, Some(Backend::Seatbelt)).unwrap();
            assert_eq!(cmd.get_program(), SEATBELT_BIN);
            let args: Vec<String> = cmd.get_args().map(|s| s.to_string_lossy().into_owned()).collect();
            assert_eq!(args[0], "-p");
            assert!(args[1].contains(&escape_seatbelt(&canon.to_string_lossy())));
            assert_eq!(&args[2..], ["sh", "-c", "echo hi"]);
            assert_eq!(cmd.get_current_dir(), Some(canon.as_path()));
        }

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn status_reports_active_and_backend_for_every_combination() {
        let cases = [
            (SandboxMode::Auto, Some(Backend::Bubblewrap), true, Some("bubblewrap")),
            (SandboxMode::Auto, Some(Backend::Seatbelt), true, Some("seatbelt")),
            (SandboxMode::Auto, None, false, None),
            (SandboxMode::Strict, Some(Backend::Bubblewrap), true, Some("bubblewrap")),
            (SandboxMode::Strict, Some(Backend::Seatbelt), true, Some("seatbelt")),
            (SandboxMode::Strict, None, false, None),
            (SandboxMode::Off, Some(Backend::Bubblewrap), false, None),
            (SandboxMode::Off, Some(Backend::Seatbelt), false, None),
            (SandboxMode::Off, None, false, None),
        ];
        for (mode, backend, active, name) in cases {
            let st = status_for(mode, backend);
            assert_eq!((st.mode, st.active, st.backend), (mode, active, name), "{mode:?}/{backend:?}");
            assert!(!st.detail.is_empty());
            let v = serde_json::to_value(&st).unwrap();
            assert_eq!(v["mode"], mode.to_string());
            assert_eq!(v["active"], active);
            assert_eq!(v["backend"].as_str(), name);
        }
    }

    #[tokio::test]
    async fn live_sandbox_allows_workspace_writes_and_blocks_outside_writes() {
        let Some(backend) = detect() else { return };
        let parent = temp_workspace("live");
        let ws = parent.join("ws");
        let outside = parent.join("outside");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let script = format!(
            "echo ok > inside.txt; touch {}/escape 2>/dev/null && echo ESCAPED || echo BLOCKED",
            outside.display()
        );
        let out = command(&ws, &script, SandboxMode::Strict).unwrap().output().await.unwrap();
        assert!(out.status.success(), "{backend:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read_to_string(ws.join("inside.txt")).unwrap().trim(), "ok");
        assert!(!outside.join("escape").exists(), "writes outside the workspace must be blocked");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "BLOCKED");

        let _ = std::fs::remove_dir_all(&parent);
    }
}
