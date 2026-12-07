#!/bin/sh
# Creates labels and seeds the starter "good first issue" backlog on GitHub.
# Defaults to dry-run; pass --apply to actually create labels and issues via `gh`.
#   scripts/seed-good-first-issues.sh          # dry-run (safe)
#   scripts/seed-good-first-issues.sh --apply  # creates labels & issues on GitHub
set -eu

REPO=${REPO:-bernardofernandezz/lair}
APPLY=0

while [ $# -gt 0 ]; do
  case "$1" in
    --apply) APPLY=1 ;;
    --dry-run) APPLY=0 ;;
    -h | --help)
      echo "usage: $0 [--dry-run | --apply]"
      echo "  REPO=$REPO (override with REPO=owner/name)"
      exit 0
      ;;
    *)
      echo "unknown option: $1" >&2
      exit 1
      ;;
  esac
  shift
done

if [ "$APPLY" -eq 1 ]; then
  if ! command -v gh >/dev/null 2>&1; then
    echo "error: gh CLI is required (https://cli.github.com)" >&2
    exit 1
  fi
  gh auth status >/dev/null 2>&1 || {
    echo "error: gh is not authenticated; run 'gh auth login' first" >&2
    exit 1
  }
  EXISTING=$(gh issue list -R "$REPO" --state all --limit 500 --json title --jq '.[].title')
else
  echo "DRY RUN (pass --apply to create labels and issues in ${REPO})"
  echo
  EXISTING=""
fi

ensure_label() {
  name=$1
  color=$2
  desc=$3
  if [ "$APPLY" -eq 0 ]; then
    printf '[dry-run] gh label create "%s" --repo %s --color %s --description "%s" --force\n' \
      "$name" "$REPO" "$color" "$desc"
  else
    gh label create "$name" --repo "$REPO" --color "$color" --description "$desc" --force
  fi
}

create_issue() {
  title=$1
  labels=$2
  body=$(cat)
  if [ "$APPLY" -eq 0 ]; then
    printf '[dry-run] gh issue create --repo %s --title "%s" --label "%s"\n' \
      "$REPO" "$title" "$labels"
    return 0
  fi
  if printf '%s\n' "$EXISTING" | grep -Fxq "$title"; then
    echo "skip (already exists): $title"
    return 0
  fi
  gh issue create --repo "$REPO" --title "$title" --label "$labels" --body "$body"
}

ensure_label "good first issue" "7057ff" "Scoped starter task for new contributors"
ensure_label "help wanted" "008672" "Extra attention is needed"
ensure_label "area: api" "1d76db" "OpenAI, Ollama, Anthropic, or native HTTP APIs"
ensure_label "area: hardware" "d93f0b" "CPU, RAM, GPU, and backend detection/tuning"
ensure_label "area: models" "0e8a16" "GGUF parsing, Hugging Face hub, Ollama store, speed estimation"
ensure_label "area: networking" "5319e7" "Tailscale discovery, peer trust, and remote generation"

[ "$APPLY" -eq 0 ] && echo

create_issue \
  "Enforce tool_choice: \"required\" and named tool_choice with a grammar" \
  "good first issue,area: api" <<'EOF'
### Context
When OpenAI or Anthropic API clients pass `tool_choice: "required"` (or `{"type": "any"}`) or name a specific function, `src/server/core.rs:43` currently only asks for it in the system prompt instead of enforcing it (see the `// shortcut:` there). Smaller models sometimes ignore the instruction and reply with plain text instead of a `<tool_call>…</tool_call>` block.

### Files to look at
- `src/server/core.rs` (`ToolChoice` at line 43, `start()` at line 264)
- `src/agent/mod.rs` (`CallSplit` / `render_call`)
- `src/engine/mod.rs` (`schema_grammar`)

### Acceptance criteria
- Build a grammar helper for `ToolChoice::Required` and `ToolChoice::Named(name)` that constrains the reply to a valid `<tool_call>{"name": ..., "arguments": ...}</tool_call>` matching the offered tool(s).
- Wire that grammar into `core::start` when `r.tool_choice` is `Required` or `Named`, leaving `Auto` and `None` unconstrained.
- Add unit tests in `src/server/core.rs` covering `Required`, `Named`, and unknown tool names.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass.
EOF

create_issue \
  "Detect physical core count for default --threads instead of assuming logical / 2" \
  "good first issue,area: hardware" <<'EOF'
### Context
`threads(logical)` in `src/engine/mod.rs:181` computes `(logical / 2).clamp(1, 16)`, assuming two hyperthreads per physical core (see the `// shortcut:` there). On CPUs without SMT — Apple Silicon (M1–M4), Raspberry Pi and ARM64 servers, or SMT-disabled desktops — `logical == physical`, so lair leaves half the cores idle unless `--threads` is passed manually.

### Files to look at
- `src/engine/mod.rs` (`threads()`, line 181)
- `src/hw.rs`

### Acceptance criteria
- Detect physical core count per OS without adding heavy dependencies:
  - Linux: count unique `(physical id, core id)` pairs from `/proc/cpuinfo` (or sysfs topology), falling back to `available_parallelism`.
  - macOS: query `hw.perflevel0.physicalcpu` (falling back to `hw.physicalcpu`) via the existing `sysctl` helper in `src/hw.rs`.
  - Windows: query physical cores via Win32 (`GetLogicalProcessorInformationEx` or `GetLogicalProcessorInformation`), falling back to `(logical / 2).max(1)`.
- Use the physical core count (clamped to `1..=16`) as the default thread count while keeping `--threads` as an explicit override.
- Add unit tests for the Linux topology parser covering SMT, non-SMT, and malformed input.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass.
EOF

create_issue \
  "Honor thinking.budget_tokens in Anthropic /v1/messages" \
  "good first issue,area: api" <<'EOF'
### Context
Anthropic clients (including Claude Code and Anthropic SDKs) send `{"thinking": {"type": "enabled", "budget_tokens": 1024}}` to bound reasoning length. Today `src/server/anthropic.rs:152` ignores `budget_tokens` and runs unlimited `Reasoning::Deep` (see the `// shortcut:` there).

### Files to look at
- `src/server/anthropic.rs` (`request()`, line 152)
- `src/generation.rs`
- `src/engine/mod.rs` (`LIGHT_BUDGET` at line 33, budget check at line 476)

### Acceptance criteria
- Read `req["thinking"]["budget_tokens"]` when `thinking.type` is `"enabled"` or `"adaptive"`.
- Thread an optional thinking token budget through `generation::Params` and close the `<think>` block with `FORCED_CLOSE` in `src/engine/mod.rs` when the budget is reached.
- Preserve existing behavior for `thinking.type == "disabled"`, omitted `budget_tokens`, and OpenAI/Ollama/native APIs.
- Add unit tests in `src/server/anthropic.rs` covering `disabled`, `enabled` without `budget_tokens`, and `enabled` with explicit `budget_tokens`.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass.
EOF

create_issue \
  "Use the loaded model's tokenizer in /v1/messages/count_tokens" \
  "good first issue,area: api" <<'EOF'
### Context
Claude Code calls `POST /v1/messages/count_tokens` to decide when to compact context. Today `src/server/anthropic.rs:292` estimates `chars / 4` (see the `// shortcut:` there), which drifts on code, non-Latin scripts, and JSON tool definitions.

### Files to look at
- `src/server/anthropic.rs` (`count_tokens()`, line 292)
- `src/server/mod.rs` (line 55)
- `src/models.rs` and `src/engine/mod.rs`

### Acceptance criteria
- Pass `State<Arc<AppState>>` to `anthropic::count_tokens` and resolve the requested model (treating `claude-*` as `auto`, matching `anthropic::messages`).
- Count tokens with `model.vocab().tokenize(...)` **only if the model is already loaded in memory** (never force a multi-GB load into VRAM just to count tokens).
- Fall back to the existing `chars / 4` heuristic when the model is unloaded, remote (`model@node`), or missing.
- Add tests in `src/server/tests.rs` verifying the fallback path and `{ "input_tokens": N }` response shape.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass.
EOF

create_issue \
  "Read the Windows CPU marketing name from the registry" \
  "good first issue,area: hardware" <<'EOF'
### Context
In **Settings → Models**, Linux and macOS show a readable processor name (e.g. `AMD Ryzen 7 5800X 8-Core Processor`), while Windows reads `PROCESSOR_IDENTIFIER` (`AMD64 Family 25 Model 97 Stepping 2, AuthenticAMD`) — see the `// shortcut:` at `src/hw.rs:147`.

### Files to look at
- `src/hw.rs` (`cpu()`, line 147)

### Acceptance criteria
- On `#[cfg(windows)]`, read `HKEY_LOCAL_MACHINE\HARDWARE\DESCRIPTION\System\CentralProcessor\0\ProcessorNameString` via Win32 `RegGetValueW` (`extern "system"` FFI against `advapi32`, matching how `GlobalMemoryStatusEx` is called in `src/hw.rs` with zero new crate dependencies).
- Trim trailing NULs and surrounding whitespace, falling back to `PROCESSOR_IDENTIFIER` on error or empty value.
- Document pointer validity and buffer size in a brief `// SAFETY:` comment.
- Passes CI on Linux and Windows (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`).
EOF

create_issue \
  "Report available RAM on macOS via vm_statistics64" \
  "good first issue,area: hardware" <<'EOF'
### Context
On macOS, `hw::ram()` returns `(total, 0)` because free RAM is not queried yet (see the `// shortcut:` at `src/hw.rs:173`). Reporting available RAM lets **Settings → Models** show free memory and enables `engine::open`'s CPU-layer RAM safety check on macOS.

### Files to look at
- `src/hw.rs` (`ram()`, line 173)

### Acceptance criteria
- On `#[cfg(target_os = "macos")]`, query Mach `host_statistics64(mach_host_self(), HOST_VM_INFO64, ...)` and page size (`hw.pagesize` via the existing `sysctl` helper) with no new crate dependencies.
- Compute available RAM as `(free_count + inactive_count + purgeable_count) * page_size`, clamped to `total`, returning `0` on failure.
- Add concise `// SAFETY:` comments for each `unsafe` FFI call.
- Confirm `hw::tests::this_machine_is_read` passes on macOS with `hw.ram_free > 0 && hw.ram_free <= hw.ram`.
EOF

create_issue \
  "Account for shared and attention weights in MoE active-weight estimation" \
  "good first issue,area: models" <<'EOF'
### Context
When a MoE GGUF doesn't include a `totalB-AactiveB` label in its name (like Mixtral 8x7B or renamed files), `gguf::meta_from` falls back to `expert_used_count / expert_count` (see `// shortcut:` at `src/gguf.rs:82`). That ignores shared experts and attention/embedding weights read on every token, making pre-download `~tok/s` estimates slightly optimistic.

### Files to look at
- `src/gguf.rs` (`meta_from()`, line 82)
- `src/speed.rs` (line 9)

### Acceptance criteria
- Read `{arch}.expert_shared_count` when present and account for shared experts plus a documented non-expert (attention/embedding) fraction in the fallback calculation, keeping the ratio strictly in `(0.0, 1.0)`.
- Keep explicit name-based ratios (`Qwen3-30B-A3B`, `gpt-oss`) unchanged.
- Add unit tests in `src/gguf.rs` covering Mixtral-style MoE, MoE with `expert_shared_count > 0`, and dense models.
- `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass.
EOF

create_issue \
  "Support Tailscale peer auto-discovery on Windows via named pipe" \
  "good first issue,help wanted,area: networking" <<'EOF'
### Context
On Linux and macOS, `lair serve` talks to `tailscaled`'s Unix socket for peer discovery and `whois` trust. On native Windows, `local_api()` currently bails out because `tailscaled` listens on a Windows named pipe (`\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled`) — see `// shortcut:` at `src/peers.rs:110`.

### Files to look at
- `src/peers.rs` (`local_api()` / `local_get()`, line 110)
- `src/main.rs` (`--tailscale-socket`, line 162)

### Acceptance criteria
- Default `--tailscale-socket` on Windows to `\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled`.
- Implement `#[cfg(windows)]` local API HTTP/1.1 `GET` requests over the named pipe using `tokio::net::windows::named_pipe::ClientOptions` (already available via `tokio = { features = ["full"] }` — no new crates needed), keeping `PROBE_TIMEOUT`.
- Avoid relying solely on `Path::exists()` to detect protected Windows named pipes, and keep `--peer` working cleanly when Tailscale isn't installed.
- Add cross-platform unit tests for parsing the HTTP/1.1 response returned from the pipe.
- Passes CI on Linux and Windows (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`).
EOF

if [ "$APPLY" -eq 0 ]; then
  echo
  echo "Dry run complete. Re-run with --apply to create the labels and issues above."
fi
