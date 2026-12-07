# Good First Issues

Eight scoped starter issues pulled directly from `// shortcut:` notes in `src/`. Each one has a clear boundary, fast local tests, and zero hype.

If you want to pick one up, comment on the corresponding GitHub issue (or open one if it isn't seeded yet) so nobody duplicates the work. See [CONTRIBUTING.md](../CONTRIBUTING.md) for build and test commands (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`).

---

## 1. Enforce `tool_choice: "required"` and named `tool_choice` with a grammar

- **Labels:** `good first issue`, `area: api`
- **Files:** `src/server/core.rs` (line 43, `ToolChoice`, and line 264, `start()`), `src/agent/mod.rs`, `src/engine/mod.rs` (`schema_grammar`)

### Why it matters
When OpenAI or Anthropic API clients pass `tool_choice: "required"` (or `{"type": "any"}`) or name a specific function, lair currently only appends an instruction to the system prompt (`"You must call a tool in this reply."`). Smaller models occasionally ignore that instruction and reply with plain text instead of a `<tool_call>…</tool_call>` block, breaking callers that expect a guaranteed tool invocation.

### Acceptance criteria
- Build a JSON schema / GBNF grammar helper for `ToolChoice::Required` and `ToolChoice::Named(name)` that constrains the output to a valid `<tool_call>{"name": ..., "arguments": ...}</tool_call>` matching the offered tool(s).
- Wire that grammar into `core::start` in `src/server/core.rs` when `r.tool_choice` is `Required` or `Named` (while keeping `ToolChoice::Auto` and `ToolChoice::None` unconstrained).
- Verify `agent::CallSplit` cleanly parses grammar-constrained calls emitted by `core::start`.
- Add unit tests in `src/server/core.rs` confirming valid grammar generation for `Required`, `Named`, and invalid/unknown named tool handling.
- `cargo test` and `cargo clippy --all-targets -- -D warnings` pass.

---

## 2. Detect physical core count for default `--threads` instead of assuming `logical / 2`

- **Labels:** `good first issue`, `area: hardware`
- **Files:** `src/engine/mod.rs` (line 181, `threads()`), `src/hw.rs`

### Why it matters
`threads(logical)` currently computes `(logical / 2).clamp(1, 16)` on the assumption that every CPU has 2-way hyperthreading. On CPUs without SMT — Apple Silicon (M1–M4), Raspberry Pi and ARM64 servers, or SMT-disabled desktops — `logical == physical`, so lair leaves half the cores unused unless the user passes `--threads` explicitly.

### Acceptance criteria
- Detect physical core count per OS without adding heavy dependencies:
  - **Linux:** count unique `(physical id, core id)` pairs from `/proc/cpuinfo` (or sysfs topology), falling back to `available_parallelism`.
  - **macOS:** query `hw.perflevel0.physicalcpu` (performance cores on Apple Silicon), falling back to `hw.physicalcpu` via the existing `sysctl` helper in `src/hw.rs`.
  - **Windows:** query physical cores via Win32 (`GetLogicalProcessorInformationEx` or `GetLogicalProcessorInformation`), falling back to `(logical / 2).max(1)`.
- Use the detected physical core count (clamped to `1..=16`) as the default in `src/engine/mod.rs` while keeping `--threads` as an explicit override.
- Add unit tests for the Linux topology parser covering SMT (`2 threads/core`), non-SMT (`1 thread/core`), and empty/malformed input.
- `cargo test` and `cargo clippy --all-targets -- -D warnings` pass.

---

## 3. Honor `thinking.budget_tokens` in Anthropic `/v1/messages`

- **Labels:** `good first issue`, `area: api`
- **Files:** `src/server/anthropic.rs` (line 152, `request()`), `src/generation.rs`, `src/engine/mod.rs` (line 33, `LIGHT_BUDGET`, and line 476)

### Why it matters
Anthropic clients (including Claude Code and Anthropic SDKs) send `{"thinking": {"type": "enabled", "budget_tokens": 1024}}` to cap how long a reasoning model thinks. Today `src/server/anthropic.rs` ignores `budget_tokens` and runs unlimited `Reasoning::Deep`, which can spend minutes thinking or consume `max_tokens` before producing a final answer.

### Acceptance criteria
- Read `req["thinking"]["budget_tokens"]` when `thinking.type` is `"enabled"` or `"adaptive"`.
- Thread an optional thinking token cap through `generation::Params` (defaulting to `LIGHT_BUDGET` for `Reasoning::Light` and unlimited for `Reasoning::Deep`), closing the `<think>` block with `FORCED_CLOSE` in `src/engine/mod.rs` once the budget is reached.
- Keep existing behavior unchanged for `thinking.type == "disabled"`, omitted `budget_tokens`, and the OpenAI/Ollama/native APIs.
- Add unit tests in `src/server/anthropic.rs` verifying `disabled`, `enabled` without `budget_tokens`, and `enabled` with explicit `budget_tokens` (including ignoring `0` or non-integer values safely).
- `cargo test` and `cargo clippy --all-targets -- -D warnings` pass.

---

## 4. Use the loaded model's tokenizer in `/v1/messages/count_tokens`

- **Labels:** `good first issue`, `area: api`
- **Files:** `src/server/anthropic.rs` (line 292, `count_tokens()`), `src/server/mod.rs` (line 55), `src/models.rs`, `src/engine/mod.rs`

### Why it matters
Claude Code calls `POST /v1/messages/count_tokens` to track context usage and decide when to compact history. The current `chars / 4` estimate can drift significantly on source code, non-Latin scripts, and JSON tool definitions.

### Acceptance criteria
- Pass `State<Arc<AppState>>` to `anthropic::count_tokens` and resolve the requested model (treating `claude-*` as `auto`, matching `anthropic::messages`).
- Add a helper on `Engine` / `Models` that counts tokens using `model.vocab().tokenize(...)` **only if the model is already loaded in memory** (never trigger a multi-GB load into VRAM just to count tokens).
- Render `system`, `messages`, and `tools` through the existing `anthropic::convo` / `core::tool_prompt` path when tokenizing, and fall back to the existing `chars / 4` heuristic when the model is unloaded, remote (`model@node`), or missing.
- Add tests in `src/server/tests.rs` verifying the fallback path and `{ "input_tokens": N }` response shape.
- `cargo test` and `cargo clippy --all-targets -- -D warnings` pass.

---

## 5. Read the Windows CPU marketing name from the registry

- **Labels:** `good first issue`, `area: hardware`
- **Files:** `src/hw.rs` (line 147, `cpu()`)

### Why it matters
In **Settings → Models**, Linux and macOS show a human-readable CPU model (like `AMD Ryzen 7 5800X 8-Core Processor` or `Apple M3 Pro`), while Windows displays the raw `PROCESSOR_IDENTIFIER` environment string (like `AMD64 Family 25 Model 97 Stepping 2, AuthenticAMD`).

### Acceptance criteria
- In `#[cfg(windows)] fn cpu()` in `src/hw.rs`, read `HKEY_LOCAL_MACHINE\HARDWARE\DESCRIPTION\System\CentralProcessor\0\ProcessorNameString` using Win32 `RegGetValueW` (via `extern "system"` FFI against `advapi32`, matching how `GlobalMemoryStatusEx` is already called in `src/hw.rs` with no new crate dependencies).
- Decode the UTF-16 string, trim trailing NULs and surrounding whitespace, and fall back to `PROCESSOR_IDENTIFIER` if the call fails or returns an empty string.
- Include a brief `// SAFETY:` comment on the `unsafe` block explaining pointer validity and buffer size.
- Passes CI on both Linux and Windows (`cargo test` and `cargo clippy --all-targets -- -D warnings`).

---

## 6. Report available RAM on macOS via `vm_statistics64`

- **Labels:** `good first issue`, `area: hardware`
- **Files:** `src/hw.rs` (line 173, `ram()`)

### Why it matters
On macOS, `hw::ram()` currently returns `(total, 0)` because `ram_free` is unimplemented. While Metal unified memory handles GPU fitting, **Settings → Models** cannot display available RAM on macOS, and `engine::open`'s CPU-layer RAM check (`hw.ram_free > 0`) is bypassed when running CPU-only builds or partial offload.

### Acceptance criteria
- In `#[cfg(target_os = "macos")] fn ram()` in `src/hw.rs`, call Mach `host_statistics64(mach_host_self(), HOST_VM_INFO64, ...)` and read the system page size (`hw.pagesize` via the existing `sysctl` helper) without adding external dependencies.
- Compute available RAM from `(free_count + inactive_count + purgeable_count) * page_size`, clamped to `total`, returning `0` on failure.
- Include a concise `// SAFETY:` comment on each `unsafe` FFI call.
- Confirm `hw::tests::this_machine_is_read` passes on macOS with `hw.ram_free > 0 && hw.ram_free <= hw.ram`.

---

## 7. Account for shared and attention weights in MoE active-weight estimation

- **Labels:** `good first issue`, `area: models`
- **Files:** `src/gguf.rs` (line 82, `meta_from()`), `src/speed.rs` (line 9)

### Why it matters
When a MoE GGUF doesn't carry a `totalB-AactiveB` label in its name (for example Mixtral 8x7B or renamed GGUFs), `gguf::meta_from` estimates the active weight fraction as `expert_used_count / expert_count` (`2 / 8 = 0.25`). That ignores attention layers, embeddings, and shared experts (`expert_shared_count`) that are read on every token, making pre-download `~tok/s` estimates overly optimistic for those models.

### Acceptance criteria
- Read `{arch}.expert_shared_count` from GGUF metadata when present and fold shared experts plus a documented non-expert (attention/embedding) fraction into the fallback estimate in `src/gguf.rs`, keeping the result strictly in `(0.0, 1.0)`.
- Keep explicit name-based ratios (`Qwen3-30B-A3B`, `gpt-oss`) unchanged where active parameter counts are already known.
- Add unit tests in `src/gguf.rs` covering Mixtral-style MoE (`8` experts, `2` used -> closer to ~0.28–0.30 than `0.25`), MoE models with `expert_shared_count > 0`, and dense models (`moe == None`).
- `cargo test` passes.

---

## 8. Support Tailscale peer auto-discovery on Windows via named pipe

- **Labels:** `good first issue`, `help wanted`, `area: networking`
- **Files:** `src/peers.rs` (line 110, `local_api()` / `local_get()`), `src/main.rs` (line 162, `--tailscale-socket`)

### Why it matters
On Linux and macOS, `lair serve` talks to `tailscaled`'s Unix socket to discover other lair nodes automatically and verify tailnet requests with `whois`. On native Windows (where users run the Vulkan GPU build), `local_api()` currently returns an error because `tailscaled` listens on a Windows named pipe (`\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled`), so Windows nodes have to configure `--peer` and `LAIR_TOKEN` by hand.

### Acceptance criteria
- Update `--tailscale-socket`'s default value on Windows to `\\.\pipe\ProtectedPrefix\Administrators\Tailscale\tailscaled`.
- Implement `#[cfg(windows)]` local API HTTP/1.1 `GET` requests over the named pipe in `src/peers.rs` using `tokio::net::windows::named_pipe::ClientOptions` (already available via `tokio = { features = ["full"] }` — no new crates required), with the same `PROBE_TIMEOUT` as Unix.
- Avoid relying solely on `Path::exists()` to detect a Windows named pipe if it returns false for protected pipes, and keep `--peer` working cleanly when Tailscale is not installed.
- Add cross-platform unit tests for the minimal HTTP/1.1 response parser (status line, headers, chunked or `Content-Length` JSON body).
- Passes CI on both Linux and Windows (`cargo test` and `cargo clippy --all-targets -- -D warnings`).
