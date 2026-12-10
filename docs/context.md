# Long sessions on small contexts

Local models usually run with 8k–32k tokens of context. lair keeps long agent sessions on track within that in three ways.

## Compaction

When a conversation's history passes 80% of its share of the context (half the window; the other half is for the reply), lair asks the same model to summarize the older turns into one summary. The summary keeps what you need to carry on: your requirements and constraints, the files changed, the commands that worked, the checks still failing, the decisions made, and what is left to do. Your own requests are copied into it word for word (shortened), so the first requirement can't get lost in a weak model's summary. The newest turns stay whole.

The summary is stored in the conversation as a `summary` message that records the last message it covers. Resuming the conversation keeps it, and every original message stays in the store and in the transcript, so nothing you can read disappears. If summarizing fails or would itself overflow the context, lair falls back to dropping the oldest messages, as it did before.

To compact on demand:

- **TUI:** `/compact [focus]`. The optional focus tells the summary what to keep in most detail, for example `/compact the database migration`.
- **Desktop app:** click the context meter next to the model picker. It shows how much of the window the last reply used, as a percentage.
- **API:** `POST /lair/v1/conversations/{id}/compact` with an optional `{"focus": "…"}`. It answers `{"compacted": {"covered": <messages>, "tokens": <estimate>}}`, or `{"compacted": null}` when nothing is older than the latest turn.

## Repo map

In agent mode, each turn starts with an outline of the workspace's source files: the types, functions and classes each one defines, with their signatures. Files come first when your request names them or what they define, when they changed since the last commit, when changed files use names they define, or when they were edited recently. The map gets a sixteenth of the context window (512 tokens on an 8k model, 2048 from 32k up). On this repository it fills about 2,040 tokens at a 2k budget and about 4,090 tokens at 4k.

The outline comes from a per-language heuristic (Rust, TypeScript/JavaScript, Python, Go, C/C++, and a keyword fallback for Java, Kotlin, C#, Ruby, PHP, Swift, Scala and Lua), not a full parser. It's cached by file modification time. In a git repository the file list comes from git, so `.gitignore` is respected.

## search_code

When memory is on, the agent can call `search_code` to find the pieces of source code most related to a question or a name, ranked by words and, with the local embedding model, by meaning. Each piece comes with `path:first-last` lines. It reads memory's existing index of the workspace, so nothing is indexed twice. That index covers lair's own workspace only: in another folder opened in Code mode, or in the worktree of a background task, the agent isn't offered `search_code` and uses `search_files`. Memory re-indexes after each turn, so a file changed during the current turn may be reported as changed since it was indexed.
