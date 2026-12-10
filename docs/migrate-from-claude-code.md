# Switch from Claude Code to lair

**Nothing to redo.** One command brings your Claude Code setup into lair: skills, custom slash commands, your `~/.claude/CLAUDE.md`, hooks and MCP servers. Most of it is read where Claude Code keeps it, so an edit there applies in lair too. lair never changes Claude Code's files.

```bash
cd ~/code/my-project          # so project-level settings are found too
lair import claude-code       # dry run: lists exactly what would be imported
lair import claude-code --yes # apply
```

Codex users: `lair import codex` brings `~/.codex/AGENTS.md` and the `[mcp_servers]` of `~/.codex/config.toml` (or `$CODEX_HOME`).

(Want Claude Code itself to run on your local models instead? See [Run Claude Code locally with lair](claude-code.md).)

---

## What is imported, and how

| Claude Code | In lair | How |
|---|---|---|
| `~/.claude/skills/*/SKILL.md`, `.claude/skills/*/SKILL.md` | skills (read-only, shown in Settings → Skills) | read in place |
| `~/.claude/commands/**/*.md`, `.claude/commands/**/*.md` | slash commands in the TUI and the desktop app's composer | read in place |
| `~/.claude/CLAUDE.md` | your instructions, given to the agent with every request | read in place |
| `hooks` in `~/.claude/settings.json` | hooks | read in place |
| `hooks` in `.claude/settings.json` and `.claude/settings.local.json` | hooks, in this project only | read in place, once the project is trusted (see below) |
| `mcpServers` in `~/.claude.json` (yours and this project's), `.mcp.json`, `.claude/settings*.json` | MCP servers in `<data>/mcp.json` | **copied**: merged in, never replacing a server you already have, skipping duplicates |

The project's own `CLAUDE.md` needed no import: lair's agent already reads the first of `AGENTS.md`, `LAIR.md`, `CLAUDE.md` or `.github/copilot-instructions.md` it finds in the working folder.

**Why read in place?** It keeps one source of truth. Importing only records that lair should read those folders (in `<data>/imports.json`). MCP servers are the exception because lair starts the servers listed in its own `mcp.json` (made readable by your user only, since servers often carry tokens); `${VAR}` and `${VAR:-default}` in an imported server's command, args and env are filled from your environment when it starts, so keys stay out of the file.

**Not imported:** remote (`http`/`sse`) MCP servers (lair runs local command servers), `permissions` and `allowedTools` (lair asks before every tool that changes something and remembers "always" per chat), `!`command`` and `@file` lines inside command files, and output styles.

## Slash commands

A command is a Markdown file; its name is the file name (`review.md` is `/review`; subfolders only group them). Optional frontmatter gives `description` and `argument-hint`. In the body, `$ARGUMENTS` is everything after the name and `$1` … `$9` the single words (a `$5` you type yourself stays as it is); when the body has neither, the arguments are added at the end. Commands work the same in the TUI, the desktop app and `lair chat -p "/review 42"`.

lair also reads its own: `<data>/commands/` for every project, and `.lair/commands/` in a project. A project's command replaces a user command with the same name.

`/init` is built in: the agent studies the project (README, build files, central code, a quick build or test run) and writes `AGENTS.md`, or updates it if there is one. A `commands/init.md` of your own replaces it.

## Hooks

lair runs Claude Code hooks unchanged: the same settings format, the same events and the same JSON on stdin.

```json
{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "./scripts/guard.sh", "timeout": 30 }] }
    ],
    "PostToolUse": [
      { "matcher": "Edit|Write", "hooks": [{ "type": "command", "command": "npx prettier --write \"$(jq -r .tool_input.file_path)\"" }] }
    ]
  }
}
```

- **Where:** `<data>/hooks.json` (yours, in every project), the project's `.lair/hooks.json`, and the imported Claude Code settings above. `lair hooks` lists the ones in effect in the current folder.
- **Events:** `SessionStart` (the first message of a chat), `UserPromptSubmit`, `PreToolUse`, `PostToolUse` (after a tool succeeded) and `Stop`. They fire for chats in the TUI, the desktop app and `lair chat -p`.
- **Matchers** pick tools by Claude Code's names or lair's: `Bash` is `run_command`, `Edit`/`MultiEdit` is `edit_file`, `Write` is `write_file`, `Read` is `read_file`, `Grep` is `search_files`, `Glob` is `search_files` or `list_dir`, `LS` is `list_dir`, `WebFetch` is `fetch_url`, `WebSearch` is `web_search`. `Edit|Write`, `mcp__github__.*`, `*` and an empty matcher work; other regular expressions don't.
- **Input:** `session_id` (the chat's id), `cwd`, `hook_event_name`, and per event `tool_name` (Claude Code's name), `tool_input` (with `file_path`, `old_string` and `new_string` alongside lair's `path`, `find`, `replace`), `tool_response`, `prompt`, `stop_hook_active`, `last_assistant_message`. `lair_tool` has lair's tool name. `transcript_path` is empty: lair keeps chats in its database. `CLAUDE_PROJECT_DIR` and `LAIR_PROJECT_DIR` are set to the working folder.
- **Exit code 2 blocks:** the tool call isn't run and stderr goes to the model; the message isn't sent and stderr goes to you; the turn doesn't end and stderr tells the model what's left (at most 3 times a turn). For `PostToolUse`, stderr is shown to the model next to the result.
- **JSON on stdout** decides the same way: `decision: "block"` with `reason`, `continue: false`, `hookSpecificOutput.permissionDecision` (`allow` skips the approval prompt, `deny` blocks, `ask` always asks) and `additionalContext`. Plain stdout of `UserPromptSubmit` and `SessionStart` is added to the model's context.
- **Failures don't break turns:** another exit code, a hook that can't start, or one that runs past its `timeout` (60 s by default) is skipped. Every hook run is in the audit log (`lair audit`, `/privacy`), with its exit code.
- Hooks of one event run one after another, in file order; Claude Code runs them in parallel.

**Project hooks need trust.** A project's `.lair/hooks.json` and `.claude/settings*.json` hooks run commands from a folder that may be someone else's clone, so they stay off until you trust the project: `lair hooks --trust` in it, or `lair import claude-code --yes` from inside it, which trusts it when it has hooks and says so in the dry run.

Trust covers the hooks as they are at that moment. When a project's hooks change (a `git pull`, another branch, or the agent editing the file), they stop running, the chat says so, and `lair hooks` lists them so you can read them and trust them again. Other changes in `.claude/settings*.json`, such as a saved permission, don't matter. lair compares the hook definitions only: a script that a hook runs, like `./scripts/guard.sh`, can change without a question.

## Shortcuts you already know (TUI)

| Claude Code | lair |
|---|---|
| `Esc` | stops the reply |
| `/clear` | new conversation (also `/new`) |
| `/resume` | browse and resume saved chats (also `ctrl+r`, `lair chat --continue`) |
| `/model` | switch model (also `ctrl+p`) |
| `!command` | runs it in the working folder; the output is shown and saved in the chat, so the model sees it with your next message |
| `# note` (with the space, on one line) | adds `- note` to the project's instructions file (the one the agent reads, or a new `AGENTS.md`) |
| `/init` | writes or updates `AGENTS.md` |
| `@file` | mentions a file |
| `shift+tab` | cycles agent, auto and chat mode |

`!` and `#` count only when you type them: pasted text that starts with one goes to the model.

`/help` lists the rest. Once, on the first `lair chat` where `~/.claude` exists and nothing was imported, lair shows a one-line hint about `lair import claude-code`.
