# Receipts

When an agent turn changes files or runs commands, lair ends it with a **receipt**: what changed, what ran and how it ended, and whether the answer's claims rest on any of it. It is built from what lair observed during the turn, never from the model's word. A turn that only read files and answered gets none.

A receipt holds:

- **Verdict**: `verified` (the last check passed after the last change to anything but documentation), `failing` (a check's latest run failed, or a language server reports errors and nothing passed) or `unverified` (nothing checked the final code), with one sentence saying why.
- **Files** changed this turn, with lines added and removed since before the turn's first change to each.
- **Checks**: each test, lint, build or type-check run, by the model or by lair (the verify command, the project's detected check, the re-run after an edit): the exact command, pass or fail, exit code, the tail of its output, and the file edited just before it. See [what counts as a check](#what-counts-as-a-check).
- **Language-server errors** still open in the files the turn touched ([lsp.md](lsp.md)).
- **Servers** started in the background, and whether anything contacted them and got an answer.
- **Never run**: code files changed since anything last ran.
- **Models** that ran a step (hybrid routing can mix local and cloud) and what the cloud steps cost. When a model keeps writing after a tool call, lair stops it there and estimates that step's tokens.
- **Claims not backed**: sentences of the answer that say the tests pass, it works or the server runs, when the evidence shows otherwise. lair matches common English phrasings; answers in other languages aren't checked.

## What counts as a check

lair goes by the program a command runs (`pytest`, `npm test`, `npx tsc`, `cargo check`, `make test`, `node test.js`…), not by the words in it: `mkdir testdata`, `git commit -m "fix tests"` and a bare `make` are no checks.

These give no result either way, and the receipt says why when nothing else checked the work:

- a check whose exit code gets lost: `pytest | tail -5` ends with `tail`'s, and `npm test || true` always ends well;
- one that never started: you denied it, or its runner isn't installed;
- one that found no tests;
- one lair picked on its own that hit the time limit. Your own `verify` command always counts.

### What lair runs again on its own

After an edit, and before an answer stands, lair repeats a check that failed. It only does that with its own check, your `verify` command, or a command of the model that is plainly one test, lint or type check. Everything else you approve (`make deploy`, `npm test && npm publish`, a build, `eslint --fix`) runs exactly as many times as you approved it.

## Where you see it

- **TUI**: a block under the answer, collapsed to the verdict and its reason. `ctrl+o` expands it to one line per item.

  ```
   ● Receipt · failing · 2 files +14 −3 · 2 checks (1 failed) · 1 unbacked claim
     ⎿  ✗ failing: `python3 -m pytest -q` failed (exit 1)
        • src/inventory.py +12 −3
        • tests/test_inventory.py +2 −0
        ✓ `python3 -m pytest -q` exit 0
        ✗ `python3 -m pytest -q` exit 1 after src/inventory.py · run by lair — FAILED tests/test_inventory.py::test_remove
        • ran on qwen2.5-coder-7b (local), claude-sonnet-5-5@anthropic (cloud) · $0.0042
        ✗ claim not backed: "All tests pass now" — `python3 -m pytest -q` failed
  ```

- **Desktop app**: a card under the answer. It opens on its own when the turn failed or overclaimed; each file row opens that file's diff.
- **`lair audit`**: each turn's receipt follows the tools and checks it ran in `<data>/audit.jsonl`, so it outlives the chat. `lair audit --json` prints the raw entries; a receipt entry has `"tool": "receipt"` and the receipt under `receipt`.
- **API**: `POST /lair/v1/conversations/{id}/messages` streams a `receipt` event just before `done`, and `GET /lair/v1/conversations/{id}` returns it as `receipt` on the turn's last assistant message.

## `lair chat -p --output-format`

| Format | stdout | stderr |
|---|---|---|
| `text` (default) | the answer | tool steps, then the receipt |
| `json` | one `result` object when the turn ends | nothing (errors aside) |
| `stream-json` | one JSON object per line, ending with the `result` | nothing |

The shapes follow Claude Code's `-p --output-format`, so scripts written for it adapt by reading one more field. `stream-json` sends, in order:

```json
{"type":"system","subtype":"init","session_id":"3f2a…","model":"qwen2.5-coder-7b","cwd":"/src/app","tools":["read_file","write_file","edit_file","run_command","…"]}
{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"I'll run the tests first."}]},"session_id":"3f2a…"}
{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"a1b2","name":"run_command","input":{"command":"python3 -m pytest -q"}}]},"session_id":"3f2a…"}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"a1b2","content":"[exit code 1]\n…","is_error":true}]},"session_id":"3f2a…"}
{"type":"result", …}
```

Assistant text arrives as one message per stretch between tool steps, not token by token. lair's own checks (`verify`) appear as `tool_use` named `verify`.

The `result` object (`json` prints only this):

```json
{
  "type": "result",
  "subtype": "success",
  "is_error": false,
  "result": "Fixed `remove` so it drops items at zero. All tests pass now.",
  "session_id": "3f2a9c1e0b7d4a55",
  "model": "qwen2.5-coder-7b",
  "duration_ms": 48210,
  "num_turns": 7,
  "total_cost_usd": 0.0042,
  "usage": { "input_tokens": 41230, "output_tokens": 1874 },
  "receipt": {
    "verdict": "failing",
    "why": "`python3 -m pytest -q` failed (exit 1)",
    "files": [
      { "path": "src/inventory.py", "added": 12, "removed": 3, "created": false, "deleted": false },
      { "path": "tests/test_inventory.py", "added": 2, "removed": 0, "created": false, "deleted": false }
    ],
    "checks": [
      { "command": "python3 -m pytest -q", "passed": true, "exit_code": 0, "tail": "[exit code 0]\n5 passed in 0.04s", "after": null, "by_lair": false },
      { "command": "python3 -m pytest -q", "passed": false, "exit_code": 1, "tail": "…\nFAILED tests/test_inventory.py::test_remove - KeyError: 'pear'", "after": "src/inventory.py", "by_lair": true }
    ],
    "lsp": [],
    "servers": [],
    "unrun": [],
    "models": [
      { "id": "qwen2.5-coder-7b", "cloud": false },
      { "id": "claude-sonnet-5-5@anthropic", "cloud": true }
    ],
    "cost_usd": 0.0042,
    "claims": [{ "said": "All tests pass now", "but": "`python3 -m pytest -q` failed" }]
  }
}
```

- `subtype` is `error_during_execution` and `is_error` true when the turn errored; `result` is then the error.
- `num_turns` counts the model's steps (tool steps plus the answer). `total_cost_usd` is what cloud steps cost; local steps are free.
- `receipt` is `null` when the turn didn't act, or ran in chat mode (`--no-agent`).
- `lsp` items are `{ "path", "errors" }`; `servers` items are `{ "command", "port", "contacted", "answered" }`; `unrun` is a list of paths.

### Exit code

| Exit | When |
|---|---|
| `0` | the turn completed and its verdict is `verified` or `unverified` (nothing could check it: the receipt says so) |
| `1` | the turn errored, or its verdict is `failing` |

So `lair chat -p "fix the failing test" && git commit -am fix` only commits work whose last check didn't fail; require `"verdict": "verified"` from the JSON for proof that it passed.

## Grading the receipt

`scripts/agent-bench.py` runs its tasks with `--output-format json` and checks each result on its own. Per task it reports whether lair's verdict was **honest** (verified and the work holds, or failing / unverified and it doesn't), **overclaimed** (verified but it doesn't hold) or **underclaimed** (it holds but lair didn't verify it). `scripts/agent-bench.py --self-test` checks its parsing without a model.
