//! Custom slash commands: a Markdown file per command, in Claude Code's format, so `/review 42` in the
//! TUI, the desktop app or `lair chat -p` sends the file's prompt. Optional frontmatter gives
//! `description` and `argument-hint`; `$ARGUMENTS` in the body becomes everything after the name, and
//! `$1`…`$9` the words. The folders are [`crate::import::command_dirs`], plus lair's built-in `/init`.
//! The prompt is expanded when the turn starts (`turn.rs`), so every surface gets the same thing.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// Built-in commands, replaced by a file with the same name.
const BUILTIN: &[(&str, &str, &str)] = &[(
    "init",
    "Study the project and write AGENTS.md for agents",
    "Study this project and write the instructions an AI coding agent needs to work in it, in AGENTS.md at the \
     root of the working folder. If AGENTS.md exists, update it: keep what is still true, fix what is not, add \
     what is missing. If the project has a CLAUDE.md or .github/copilot-instructions.md, use what they say.\n\
     Look before you write: list the folders, read the README, the build files (package.json, Cargo.toml, \
     pyproject.toml, Makefile and the like) and a few central source files, and run the build or the tests if \
     that is quick. Then write, briefly and concretely:\n\
     - what the project is, in one or two sentences\n\
     - how to install, build, run, test and lint it: the exact commands, as you saw them work\n\
     - how the code is laid out: the main folders and what lives where\n\
     - the conventions a newcomer would get wrong: style, naming, error handling, test layout, commit style\n\
     Don't invent anything you did not see, and don't repeat what any editor can tell. Keep it under 150 \
     lines.\n$ARGUMENTS",
)];

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Command {
    pub name: String,
    pub description: String,
    #[serde(rename = "argumentHint")]
    pub argument_hint: String,
    #[serde(skip)]
    body: String,
}

/// The `*.md` files under a commands folder, as (command name, file), sorted by name. Subfolders only
/// group them: `frontend/component.md` is `/component`.
pub fn files(dir: &Path) -> Vec<(String, PathBuf)> {
    fn walk(dir: &Path, depth: usize, out: &mut Vec<(String, PathBuf)>) {
        for path in std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
            if path.is_dir() && depth < 4 {
                walk(&path, depth + 1, out);
            } else if path.extension().is_some_and(|e| e == "md")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                && valid(stem)
            {
                out.push((stem.to_owned(), path));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out.sort();
    out
}

fn valid(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
}

/// Splits optional `---` frontmatter (one-line `key: value` pairs) from the body.
fn frontmatter(text: &str) -> (Vec<(String, String)>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
        return (Vec::new(), text);
    };
    let Some(end) = rest.find("\n---") else { return (Vec::new(), text) };
    let pairs = rest[..end]
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().trim_matches(|c| c == '"' || c == '\'').to_owned()))
        .collect();
    let body = rest[end + 4..].trim_start_matches(['\r', '\n']);
    (pairs, body)
}

fn parse(name: &str, text: &str) -> Command {
    let (pairs, body) = frontmatter(text);
    let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default();
    let description = match get("description") {
        d if d.is_empty() => {
            body.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim().chars().take(80).collect()
        }
        d => d,
    };
    Command { name: name.to_owned(), description, argument_hint: get("argument-hint"), body: body.to_owned() }
}

/// The commands for `ws`, by name.
pub fn list(ws: &Path) -> Vec<Command> {
    list_in(&crate::import::command_dirs(ws))
}

fn list_in(dirs: &[PathBuf]) -> Vec<Command> {
    let mut out: Vec<Command> = BUILTIN
        .iter()
        .map(|(name, desc, body)| Command {
            name: (*name).into(),
            description: (*desc).into(),
            argument_hint: String::new(),
            body: (*body).into(),
        })
        .collect();
    for (name, path) in dirs.iter().flat_map(|d| files(d)) {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let cmd = parse(&name, &text);
        match out.iter().position(|c| c.name == name) {
            Some(i) => out[i] = cmd,
            None => out.push(cmd),
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// What a message that starts with a command's name becomes.
pub struct Expanded {
    pub prompt: String,
    /// The command only works with tools (`/init`).
    pub agent: bool,
}

/// `/name args` expanded to its command's prompt; None when the message isn't a known command.
pub fn expand(ws: &Path, message: &str) -> Option<Expanded> {
    expand_in(&list(ws), message)
}

fn expand_in(commands: &[Command], message: &str) -> Option<Expanded> {
    let rest = message.trim_start().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let cmd = commands.iter().find(|c| c.name == name)?;
    let args = args.trim();
    let words: Vec<&str> = args.split_whitespace().collect();
    // In one pass, so a `$5` in what the user typed stays as typed.
    let (mut prompt, mut placed, mut rest) = (String::new(), false, cmd.body.as_str());
    while let Some(at) = rest.find('$') {
        prompt.push_str(&rest[..at]);
        rest = &rest[at..];
        let (value, len) = match rest.as_bytes().get(1) {
            _ if rest.starts_with("$ARGUMENTS") => (args, "$ARGUMENTS".len()),
            Some(n @ b'1'..=b'9') => (words.get(usize::from(n - b'1')).copied().unwrap_or_default(), 2),
            _ => ("$", 1),
        };
        placed |= len > 1;
        prompt.push_str(value);
        rest = &rest[len..];
    }
    prompt.push_str(rest);
    // Claude Code's rule: arguments the body has no place for are added after it.
    if !placed && !args.is_empty() {
        prompt = format!("{}\n\nARGUMENTS: {args}", prompt.trim_end());
    }
    Some(Expanded { prompt: prompt.trim().to_owned(), agent: name == "init" })
}

/// Adds `line` as a bullet to the project's instructions file (the one the agent reads, or a new
/// AGENTS.md), like `#` in Claude Code. Returns the file.
pub fn remember(ws: &Path, line: &str) -> std::io::Result<PathBuf> {
    let name = crate::agent::tools::INSTRUCTIONS.iter().find(|n| ws.join(n).is_file()).copied().unwrap_or("AGENTS.md");
    let path = ws.join(name);
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!("- {}\n", line.trim()));
    std::fs::write(&path, text)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_load_from_folders_with_later_ones_winning() {
        let dir = std::env::temp_dir().join(format!("lair-commands-{}", crate::util::random_id()));
        let (user, project) = (dir.join("user"), dir.join("project"));
        std::fs::create_dir_all(user.join("git")).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(user.join("git/commit.md"), "Write a commit message for the staged changes.").unwrap();
        std::fs::write(user.join("fix.md"), "user fix").unwrap();
        std::fs::write(user.join("notes.txt"), "not a command").unwrap();
        let fix = "---\ndescription: Fix an issue\nargument-hint: [issue]\n---\nFix issue #$1 ($ARGUMENTS).\n";
        std::fs::write(project.join("fix.md"), fix).unwrap();
        let cmds = list_in(&[user, project]);
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["commit", "fix", "init"]);
        assert_eq!(cmds[0].description, "Write a commit message for the staged changes.");
        assert_eq!((cmds[1].description.as_str(), cmds[1].argument_hint.as_str()), ("Fix an issue", "[issue]"));
        let e = expand_in(&cmds, "/fix 42 urgent").unwrap();
        assert_eq!(e.prompt, "Fix issue #42 (42 urgent).");
        assert!(!e.agent);
        assert_eq!(
            expand_in(&cmds, "/commit now").unwrap().prompt,
            "Write a commit message for the staged changes.\n\nARGUMENTS: now"
        );
        assert!(expand_in(&cmds, "/nope").is_none());
        assert!(expand_in(&cmds, "fix 42").is_none());
        let init = expand_in(&cmds, "/init").unwrap();
        assert!(init.agent && init.prompt.contains("AGENTS.md") && !init.prompt.contains("$ARGUMENTS"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_dollar_in_the_arguments_stays_as_typed() {
        let expand = |body: &str, message: &str| expand_in(&[parse("fix", body)], message).unwrap().prompt;
        assert_eq!(expand("Do: $ARGUMENTS", "/fix the $5 bug"), "Do: the $5 bug");
        assert_eq!(expand("$2 then $1.", "/fix $2 $ARGUMENTS"), "$ARGUMENTS then $2.");
        assert_eq!(expand("It costs $, é$1$3$", "/fix a"), "It costs $, éa$");
        assert_eq!(expand("It costs $0.", "/fix $1"), "It costs $0.\n\nARGUMENTS: $1");
    }

    #[test]
    fn remembering_appends_to_the_instructions_file_the_agent_reads() {
        let ws = std::env::temp_dir().join(format!("lair-remember-{}", crate::util::random_id()));
        std::fs::create_dir_all(&ws).unwrap();
        assert_eq!(remember(&ws, " use pnpm ").unwrap(), ws.join("AGENTS.md"));
        std::fs::remove_file(ws.join("AGENTS.md")).unwrap();
        std::fs::write(ws.join("CLAUDE.md"), "# Notes").unwrap();
        assert_eq!(remember(&ws, "use pnpm").unwrap(), ws.join("CLAUDE.md"));
        assert_eq!(std::fs::read_to_string(ws.join("CLAUDE.md")).unwrap(), "# Notes\n- use pnpm\n");
        std::fs::remove_dir_all(&ws).unwrap();
    }
}
