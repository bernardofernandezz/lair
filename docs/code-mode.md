# Code mode in the desktop app

Code mode is the desktop app's agent view. It works on a project folder you choose, shows what the agent changed as diffs you can take back, and starts every new thread with three tasks picked for that folder.

## Opening a folder

- `lair app ~/src/my-project` opens Code mode on that folder. Running `lair app` from a terminal inside a git checkout opens that checkout.
- In the app, click the folder name in the header, **Change folder** on the empty screen, or **+** next to **Projects** in the sidebar. **Choose a folder…** opens the system's folder dialog (macOS, Windows, and zenity, kdialog or qarma on Linux). Without one, type the folder's full path; lair checks that it exists and is a folder.
- The folder belongs to the conversation: its tools, undo and diffs all work there, with the same path jail and sandbox as lair's own workspace. A new thread uses the last folder you opened. A conversation keeps its folder once created.
- Only this machine can choose a folder. Requests from peers and paired nodes that try to set one are refused (`403`).

## Diffs, hunks and the Changes panel

- `write_file` and `edit_file` cards show a unified diff. Long diffs are folded until you expand them.
- **Keep** marks a hunk as reviewed. **Undo hunk** puts that hunk's lines back the way they were before the call. The server only accepts text the file actually had before the call, and it applies the same fix to later snapshots, so a later `/undo` won't bring the hunk back.
- The workspace card's **Changed files** lists every file the thread changed with `+/−` counts. Click a file to open its combined diff, or **Revert file** to restore it as it was before the thread's first change.
- Snapshots live in memory, so they last only while lair is running. After a restart, cards rebuild the diff from the tool call's own arguments, marked as such, and can't take it back.

## Status line

Under the composer, the status line shows `model@machine`, memory, GPU layers, tok/s, context used, peers, the approval mode (`agent · ask` in Code mode, with the sandbox mode on hover) and the egress meter. `/lair/v1/status` can also carry `context` (0–100), `cost` and `offline`; when present, the status line shows them.

## Project tasks

`GET /lair/v1/workspace?conv=<id>` (or `?path=` from this machine, for a thread not created yet) returns the folder's git summary and a `project`: test command, lint script, README presence, TODO/FIXME count and the first one, and uncommitted files. From that it picks three tasks: review changes, run the tests, resolve a TODO, write a README, fix lint, map the project, suggest improvements. Detection only reads files and runs `git grep` and `git status`; it never runs the project's own commands. Results are cached for 30 seconds. The TUI's welcome box shows the same three tasks.

## API

| Route | What it does |
|---|---|
| `POST /lair/v1/conversations` / `PATCH …/{id}` with `workspace` | sets the conversation's folder (this machine only; `""` resets it) |
| `POST /lair/v1/folder/pick` | opens the system folder dialog; `{path}`, or `null` when cancelled; `501` when there is no dialog |
| `GET …/conversations/{id}/changes` | every changed file, before the first change and now |
| `GET …/conversations/{id}/changes/{call}` | one call's file before and after |
| `POST …/conversations/{id}/reject` | `{call, before, after, line}`: takes back one hunk |
| `POST …/conversations/{id}/revert` | `{path}`: restores one file |
