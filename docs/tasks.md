# Plan mode, background tasks and other machines

## Plan mode

The agent has three modes: **plan**, **agent** and **auto**.

- **Plan** gets only the tools that look (read, list, search, diagnostics, web search and fetch with your approval). It writes down its steps with `update_plan`, so the plan shows as the usual checklist, and answers with a numbered plan.
- **Agent** asks before it changes files or runs commands.
- **Auto** runs every tool without asking.

In the TUI, **Shift+Tab** cycles plan → agent → auto → chat, and the HUD names the mode. When a plan-mode turn ends, **Ctrl+G** (or `/approve`) switches to agent mode and carries out the plan. The plan is the turn before, so the agent has it in context. In the app's Code mode, the switch sits next to the composer, and **Approve plan** shows under the plan.

Hooks fire in plan mode as in every other mode. A tool that plan mode doesn't offer is refused before any `PreToolUse` hook runs.

## Background tasks

A task is one agent run, unattended, in its own throwaway git worktree. It starts from HEAD plus your uncommitted changes to tracked files (untracked files stay out). Nothing reaches your checkout until you apply it.

| | TUI | App | CLI |
| --- | --- | --- | --- |
| Start | `/task <prompt>` | **Run in background** next to send | `lair task "<prompt>"` |
| Follow | `/task list`, `/task show <id>` | Tasks panel (the list icon at the top) | `lair task list`, `lair task show <id>` |
| Keep | `/task apply <id>` | **Apply** | `lair task apply <id>` |
| Drop | `/task discard <id>` | **Discard** | `lair task discard <id>` |

**Where tasks run.** A task belongs to the lair server when one runs (`lair serve` or `lair app`), so it keeps going after the TUI or the command that started it ends. The TUI and `lair task` hand new tasks to the server at `LAIR_URL` (default `http://127.0.0.1:8080`). When no server answers, the task runs in the TUI, which must stay open until it finishes, or in `lair task`, which waits for it. Either way, every process reads the same records in `<data>/tasks/<id>/`: `task.json`, the `log` of its steps, and the `patch` it left. A task whose process died shows as *interrupted*.

Tasks run like `/best` attempts: every tool is allowed inside the worktree, and commands still run in the sandbox. Servers the agent started there, and the language servers for that worktree, stop when the task ends. When a task finishes, lair shows a desktop notification (`notify-send` on Linux, `osascript` on macOS, a toast on Windows).

**Apply** applies the patch only if all of it applies cleanly to your checkout as it is now. Otherwise it refuses, changes nothing, and names the files that clash.

## On another machine

Start a task with `@machine` to run it on another of your lair nodes: `lair task @desk fix the flaky test`, `/task @desk …`, or the same prompt in the app. That node gets a snapshot (HEAD's files as a git bundle without history, plus the uncommitted diff), runs the agent with its own model in a temporary folder, streams its steps back, and returns the diff. You review and apply it here as with any task. If your model is one of that machine's (`model@desk`), it runs that one; otherwise it picks its own.

`/best N` spreads its attempts over this machine and every node that takes tasks and has a chat model. Each remote attempt is judged by the verify command on its own node.

A node takes tasks only when its user turns on **Settings → Machines → Accept tasks from my other machines**, or starts it with `--accept-remote-tasks`. It takes them only from machines it already trusts (your tailnet, a paired LAN node, its token, or itself), and only while its command sandbox works. The threat model is in [security.md](security.md#remote-tasks-running-the-agent-on-another-of-your-machines).
