# Changelog

## Unreleased

### Autonomous agent

- **The agent builds instead of answering with code.** Agent mode knows it works on real files and a real shell, and gets the machine and project up front: OS, working folder, git state, installed toolchains, package.json scripts, top-level files, running processes, and `AGENTS.md` / `LAIR.md` / `CLAUDE.md`. It is sent back when it pastes code instead of writing files, stops mid-reply, or ends on "Let me…" without doing it.
- **Answers rest on evidence, not on the model's word.**
  - When a test or check command fails (the model's own `pytest`, `npm test`, `cargo check`…), lair re-runs it after every code change and attaches the result to that change. The model sees at once whether its fix worked, and which failure it still has.
  - Before a turn that changed code ends, lair checks it with the project's own check (`--verify`, or what it detects: `npm test`, `tsc`, `cargo check`, `go test`, pytest or unittest), or else with the test command that failed. After a failure, an answer is checked again even with no new edits: a claim is not a fix.
  - A turn that runs out of fix rounds ends with lair's note that the check still fails, with its output, never with "the tests pass".
  - Code changed and never run since gets one request to run it, or to say plainly that it is untested. A server started and never contacted gets one request to curl it.
  - Failures point at the code: the project's own lines named by a traceback or `file:line` (Python, Node, Rust, Go, TypeScript) are shown, numbered.
- **Completion check:** before a turn that acted (changed files or ran commands) ends, the model checks each thing the user asked for against what it actually saw work, and goes back to finish or verify what is missing.
- **Installs and servers work in the sandbox:** `auto` keeps the network and makes package-manager caches writable (`strict` still cuts the network), so `npm install`, `pip install` and `cargo build` work. `run_command` takes `"background": true` for servers and watchers, plus `check_process` / `stop_process`. A server started in the foreground moves to the background once it announces its address; a command that hangs without serving is stopped and reported as hung. Background processes end with the session, along with everything they started (own PID namespace).
- **Commands:** 120 s default timeout, up to 600 with `"timeout"`; output kept when a command times out; failed commands count as failed steps; long output keeps its start and its end (where errors are); progress bars and colors are stripped; common failures (read-only file system, missing module, port in use, command not found) come with what to do instead.
- **Tools that forgive weak models, in any model's format:**
  - Names and arguments from other agents (`bash`, `str_replace`, `file_path`, `old_string`…) are understood.
  - A call written as bare JSON (`{"name": …, "arguments"|"parameters": {…}}`, as Llama- and Mistral-style models write it) is run like a `<tool_call>`.
  - `edit_file` matches ignoring indentation and keeps the file's indentation. It reads `\n` written as two characters as a line break, says so when `find` is a regular expression, and on a miss shows the most similar lines. An edit identical to one already applied is refused instead of stacking copies.
  - Writes are syntax-checked at once (JSON, Python, JS, shell, PHP, Ruby), and the error shows the numbered lines it names. A whole-file write with a `// ... existing code ...` placeholder is refused instead of deleting code.
  - `write_file` can `append` to write long files in parts; a new `search_files` tool; `list_dir` shows a tree; `read_file` reads line ranges.
- **Recovery:** a call repeated three times, or failing twice, gets a note to change approach; a call cut off by the length limit says how to split it; agent steps get up to 16k reply tokens so a whole file fits; up to 100 steps per reply (was 20).
- **Faster agent turns:**
  - Routine steps (after a tool that worked) think at most 256 tokens; steps after a failure or after reading code think fully.
  - The prompt cache carries across steps: 60–130 ms to first token after the first step.
  - Prompt-lookup speculative decoding checks tokens guessed from the context in one pass, with a guess length that grows while guesses hold. Output is unchanged; `LAIR_SPECULATE=0` turns it off.
  - The tool grammar is checked against the sampled token instead of filtering the whole vocabulary.
  - `LAIR_TRACE=1` prints timings, tokens and cache use per step. Measured in docs/benchmarks.md.
- **`lair chat -p "task"`:** runs one agent task without a screen (answer on stdout, steps on stderr), for scripts and CI.
- **`scripts/agent-bench.py`:** real agent tasks (an Express API, a Python and a Node bug hunt, a CLI with tests) checked independently of what the agent says.

## 1.0.0

First major release. lair now reads your hardware, picks and tunes the right GGUF models automatically, shares them across your Tailscale machines, speaks OpenAI, Ollama, and Anthropic APIs on one port, runs an OS-sandboxed MCP-capable agent with local semantic memory, and integrates smoothly into desktop workflows.

### Terminal UI, reliable agent & web UI

- **Refreshed web UI:** new lair emblem, favicon and PWA icon, a basalt-and-ember palette, and a system/dark/light theme switch. The empty screen now shows a hardware and models summary, and the model picker opens above or below so it is never clipped.
- **Full-screen interactive TUI (`lair tui` and `lair run`):** Claude Code-inspired terminal interface styled with lair's Obsidian + Pearl palette, backed directly by local GGUF/Ollama models and Tailscale peers. Features cached streaming Markdown and syntax-highlighted code blocks, collapsible reasoning blocks (`Ctrl+T`), cycleable `agent` / `auto` / `chat` modes (`Shift+Tab`), inline tool approval cards with mini diffs, `/` command and `@` workspace file autocomplete, `/model` and `/resume` pickers, `/status` hardware & GPU offload inspector, OSC 52 `/copy`, synchronized 60 fps rendering, and `--plain` fallback for line-by-line or piped output.
- **Reliable agent on small models:** tool calls are constrained by a lazy llama.cpp grammar once the model opens `<tool_call>` (only offered tools, valid JSON arguments; reasoning stays on). `--verify "<cmd>"` (or `/verify` in the TUI) checks the agent's file edits before it answers and feeds failures back, up to 3 rounds. `/escalate` retries the last prompt on the largest model available, local or on a peer.
- **Live hardware & mesh HUD in the TUI:** where the model runs, VRAM/RAM used, GPU layers offloaded, tok/s, peers online and a context bar, refreshed in the background. `/machine [name]` lists your machines or switches to one's model mid-conversation.
- **Best of N (`/best [N] <prompt>`):** runs 2–4 agent attempts in parallel throwaway git worktrees, judges them with the verify command, and offers the smallest passing diff to `/best apply`.
- **Visible privacy:** an egress meter (`⛨ local` in the TUI footer until something leaves the machine), an append-only audit log of every agent tool call (`<data>/audit.jsonl`, `lair audit`), and `/privacy` to see both.
- **Undo & transparency:** `/undo [N]` reverts the agent's file edits per tool call, `/timeline` lists them, and `/prompt` shows exactly what the model last received with its sampling params. `scripts/tui-bench.py` measures first frame, key latency, idle CPU and memory (see docs/benchmarks.md).

### Hardware auto-pick, tuning & MoE speed estimates

- **Hardware probing:** detects CPU, cores, total and free RAM, each GPU with total and free memory, active backend (Metal, Vulkan, CUDA, or CPU), and WSL environments; shown in **Settings → Models**.
- **Live Hugging Face recommendations:** ranks trending and most-downloaded GGUF repos alongside curated picks against your machine, with clear fit reasons and an offline fallback.
- **Smart first run:** `lair serve` on an empty models folder downloads the best model for your machine (up to 6 GB, falling back to Qwen3 4B offline) — and skips downloading automatically if Ollama models are already present.
- **MoE-aware pre-download speed estimates:** every generation calibrates local GPU/CPU bandwidth so lair estimates `~tok/s` for models before you download them, pricing Mixture-of-Experts models (`Qwen3-30B-A3B`, `gpt-oss`, etc.) by their active weights per token instead of total file size.
- **Per-model VRAM & context fitting:** fits GPU offload layers and context length (`8,192` up to `32,768` tokens) per model against live free memory at load time. `--gpu-layers`, `--ctx`, and `--threads` override the automatic fit.
- **Multi-model memory pool:** keeps multiple models resident concurrently, serves different models at the same time, reuses KV-cache prompt prefixes across turns, and evicts the longest-idle model when a new one needs room.

### Multi-machine Tailscale mesh & `auto` routing

- **`auto` per-message routing:** choosing **Auto** (or `"model": "auto"`) picks the largest fast model available across your local machine and Tailscale peers, factoring in what is loaded and how busy each node is (images always route to a local vision model).
- **Remote node management:** inspect a peer's hardware and installed models from **Settings → Models**, download/load/unload/delete remotely, or pull straight onto another node from the CLI with `lair pull <model> --node <name>`.

### APIs (Anthropic, OpenAI & Ollama) & CORS

- **Anthropic Messages API (Claude Code):** native `POST /v1/messages` (streaming, tools, thinking, inline images, KV-cache `cache_read_input_tokens`) and `POST /v1/messages/count_tokens`. Accepts `x-api-key` for `LAIR_TOKEN`, and maps `claude-*` model names to `auto`.
- **OpenAI API:** `/v1/chat/completions`, `/v1/completions`, `/v1/embeddings`, `/v1/models`, and `/v1/models/{id}` with `response_format` (`json_object` and grammar-constrained `json_schema`), `stop`, `top_k`, `min_p`, `repeat_penalty`, `tool_choice`, `reasoning_effort`, `stream_options.include_usage`, parallel tool calls, and response timings.
- **Ollama API:** `/api/chat`, `/api/generate`, `/api/embed`, `/api/embeddings`, `/api/tags`, `/api/show`, `/api/ps`, `/api/pull`, `/api/delete`, and `/api/version`, including `format`, `think`, `keep_alive`, `raw`, GGUF family/parameter/quant details, and durations.
- **CORS support:** API endpoints handle CORS headers and preflight requests cleanly for browser-based clients and local tools.

### Ollama zero-copy store & downloads

- **Zero-copy `~/.ollama/models` support:** reads models Ollama already downloaded directly in place (including `OLLAMA_MODELS`), **including vision projectors (`mmproj`)**, without duplicating or ever modifying Ollama's blobs. `lair list` displays them alongside lair models tagged `(ollama)` and `(vision)`.
- **Ollama library names:** `lair pull qwen3`, `llama3.2:3b`, `gemma3`, `deepseek-r1:7b`, `gpt-oss`, `bge-m3`, and `/api/pull` map common Ollama names to trusted Hugging Face GGUF repos.
- **Resumable, SHA-256 verified downloads:** interrupted Hugging Face downloads resume from `.part` files, every file is verified against Hugging Face's published SHA-256 LFS digest before activation, split multi-file GGUFs download and list as one model, gated/private repos work with `HF_TOKEN` (sent to `huggingface.co` only), and `lair rm` / **Settings → Models** manage deletion and unloading.

### Agent, MCP, OS sandboxing & local memory

- **MCP servers:** reads `<data>/mcp.json` (Claude Desktop / Cursor format), exposes tools as `mcp__<server>__<tool>` behind explicit approval cards, and hot-reloads whenever `mcp.json` changes.
- **Longer, structured agent runs:** `update_plan` checklist tool, automatic compaction of older tool results so long tasks stay within context, and up to 20 tool steps per reply by default (`--max-steps` / `LAIR_MAX_STEPS`).
- **OS-level `run_command` sandboxing:** `--sandbox auto|strict|off` (`LAIR_SANDBOX`, configurable in Settings, default `auto`) isolates approved shell commands with Linux `bwrap` (read-only root, writable workspace, ephemeral `/tmp`, `--unshare-net`) and macOS `/usr/bin/sandbox-exec` (Seatbelt), with live status reported under `/lair/v1/settings`.
- **Local hybrid memory:** indexes SQLite conversations and workspace files (text, code, Markdown, PDFs) with FTS5 full-text search and optional local embeddings (`bge-m3`). Exposed via `search_memory` in agent mode and automatic relevant-passage recall in chat, toggleable and clearable in **Settings → General**.

### Benchmarking (`lair bench`)

- **Reproducible Ollama comparison & JSON output:** `lair bench` adds `--compare-ollama <url>`, `--ollama-model <name>`, `--runs <n>`, `--tokens <n>`, and `--json` for deterministic cold-load and median throughput comparisons, alongside `scripts/bench-vs-ollama.sh` and `docs/benchmarks.md`.

### Desktop mode, autostart & tray helpers

- **One-command desktop launch:** `lair app` starts lair in the background if needed and opens it in a standalone browser app window; `lair serve --open` opens the UI once listening.
- **Background autostart service:** `lair service install|status|uninstall` installs and manages native user services across macOS (LaunchAgent), Linux (`systemd --user` + `.desktop` launcher), and Windows (hidden Startup launcher).
- **PWA & native tray helpers:** added Web App Manifest and app icon for browser PWA installation, plus lightweight native menu-bar / system-tray helpers under `packaging/desktop/` (macOS Swift app, Windows PowerShell tray, Linux GTK/AppIndicator tray).

### Platforms, packaging & supply-chain security

- **Linux arm64 builds:** prebuilt binaries for Raspberry Pi 4+, Jetson, and AWS Graviton, auto-selected by `install.sh` and `lair update`.
- **Package manager support:** automated Homebrew formula updates (`Formula/lair.rb`), Nix flake (`flake.nix`), and release-generated Scoop (`lair.json`, `lair-cpu.json`), Winget (`winget/*.yaml`), and AUR (`aur/PKGBUILD`) manifests bundled in `lair-packaging-manifests.tar.gz`.
- **SLSA provenance & optional code signing:** GitHub Releases attach verifiable SLSA build provenance attestations (`actions/attest-build-provenance`) for all release tarballs and `SHA256SUMS`, and support optional macOS Developer ID signing/notarization and Windows Authenticode signing via repository secrets.

### Changed

- The server starts cleanly even with an empty models folder (so you can download a model from **Settings → Models**) instead of exiting.
- Backend prompts, errors, and API messages are in English throughout.
- `DELETE /lair/v1/hub/downloads` takes `repo` and `file` as query parameters so downloads are identified by both repo and filename.
