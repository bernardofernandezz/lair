# Changelog

## Unreleased

## 1.0.2

### Switch from Claude Code

- `lair import claude-code` shows what it would bring and `--yes` applies it: skills, slash commands, `~/.claude/CLAUDE.md` and hooks are read in place, MCP servers are merged into `mcp.json`. `lair import codex` brings `AGENTS.md` and `[mcp_servers]`. See docs/migrate-from-claude-code.md.
- Hooks in Claude Code's format (SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, Stop): same JSON on stdin, Claude tool names in matchers, exit 2 blocks. A project's own hooks run only after `lair hooks --trust`.
- Custom slash commands with `$ARGUMENTS`, `/init` writes `AGENTS.md`, `!cmd` runs a shell command and `# note` adds a line to the project's instructions.

### Plan, tasks and other machines

- Plan mode: Shift+Tab cycles plan → agent → auto → chat (a switch next to the composer in the app). The agent only looks and proposes a numbered plan; Approve plan (Ctrl+G, `/approve`) runs it.
- Background tasks in their own git worktree: `/task`, Run in background, or `lair task "…"` with `list`, `show`, `apply` and `discard`. A desktop notification says when one finishes; apply refuses if the diff doesn't apply cleanly.
- `@machine <prompt>` runs a task on another of your machines with its own model and sandbox and brings the diff back; `/best N` spreads attempts across them. A machine takes tasks only when its user turns on **Accept tasks from my other machines** and its sandbox works. See docs/tasks.md.

### Proof, not claims

- Every agent turn that acted ends with a receipt: files changed, each check with its command and exit code, language-server errors still open, servers and whether they answered, code never run since edited, models used and cost, and claims in the answer the evidence doesn't back. Verdict: verified, failing or not verified. In the TUI (`ctrl+o`), the app, `lair audit` and the native API. See docs/receipts.md.
- Language-server diagnostics after each edit (rust-analyzer, typescript-language-server or vtsls, pyright or pylsp, gopls, clangd, when installed), inside the command sandbox, plus a `diagnostics` tool. See docs/lsp.md.
- `lair chat -p --output-format text|json|stream-json` in Claude Code's shapes; it exits 1 when the turn errored or its final check failed.

### Any model, opt-in

- Cloud models with your own key, off by default: Anthropic, any OpenAI-compatible `/v1` (OpenAI, OpenRouter, Groq, Together, vLLM) and Gemini, named `model@provider`. `auto` never picks one. See docs/providers.md.
- Hybrid routing: the first step and steps after a failure go to the frontier model, routine steps stay local.
- Cost meter in the HUD, the TUI status line and `/cost`, including what local tokens would have cost on a cloud model.
- Airplane mode (`--offline`, `/offline`, Settings → Privacy): lair makes no outbound request; your own machines stay reachable.

### Long sessions

- Compaction: older turns become one stored summary instead of being dropped, with your requests kept word for word. `/compact [focus]`, or click the context meter in the app. See docs/context.md.
- A repo map (types and functions with signatures, ranked by the request and recent edits) in agent turns, and a `search_code` tool over memory's existing index.

### Code mode in the app

- Open any folder (system dialog, typed path or recent projects); `lair app <path>` opens it directly. The folder is kept with the conversation.
- Agent edits show as diffs with Keep or Undo per hunk, and a changes panel lists every file the thread changed.
- The HUD shows model@machine, tok/s, context, cost and approval mode; an empty Code screen suggests three tasks from the project. See docs/code-mode.md.

### Editors, review and GitHub

- `lair acp`: lair as the agent in Zed, JetBrains, Neovim and other Agent Client Protocol editors, with approvals, diffs and the receipt's verdict in the editor.
- `lair review [BASE] [MODEL]` and `lair review --pr N`: findings ranked by severity with `file:line`, `--json` for machines.
- A GitHub Action (`.github/actions/lair`) that reviews pull requests and runs `/lair <task>` comments. See docs/github-action.md.

### Voice

- Talk to any model in the app: push-to-talk (hold Space) or hands-free with spoken answers and barge-in. Speech-to-text (Qwen3-ASR) and text-to-speech (Qwen3-TTS, or the system's voices without a GPU) run on this machine; audio is never stored.
- `/v1/audio/transcriptions` and `/v1/audio/speech`, OpenAI-compatible. Approvals by voice are off by default. See docs/voice.md.

### Security

- Settings that run commands or loosen confinement (`verify`, language servers, `sandbox`, cloud providers, `trustTailnet`, `acceptRemoteTasks`) change only from this machine; other callers get 403.
- Websites can't call lair any more: without a token, a request from a page of another site, or to lair at a public name (DNS rebinding), gets 403. Local apps, SDKs, your machines' names and token holders work as before.
- The agent's commands no longer see lair's token, GitHub and Hugging Face tokens or cloud provider keys. See docs/security.md.
- The audit log is readable by your user only.

### Autonomous agent

- **The agent builds instead of answering with code.** Agent mode knows it works on real files and a real shell, and gets the machine and project up front: OS, working folder, git state, installed toolchains, package.json scripts, top-level files, running processes, and `AGENTS.md` / `LAIR.md` / `CLAUDE.md`. It is sent back when it pastes code instead of writing files (stopped as soon as the paste starts, so a small model doesn't spend a whole file's tokens first), stops mid-reply, or ends on "Let me…" without doing it.
- **Answers rest on evidence, not on the model's word.**
  - When a test or check command fails (the model's own `pytest`, `npm test`, `cargo check`…), lair re-runs it after every code change and attaches the result to that change. The model sees at once whether its fix worked, and which failure it still has.
  - Before a turn that changed code ends, lair checks it with the project's own check (`--verify`, or what it detects: `npm test`, `tsc`, `cargo check`, `go test`, pytest or unittest), or else with the test command that failed. After a failure, an answer is checked again even with no new edits: a claim is not a fix.
  - A turn that runs out of fix rounds ends with lair's note that the check still fails, with its output, never with "the tests pass".
  - Code changed and never run since gets one request to run it, or to say plainly that it is untested. A server started and never contacted gets one request to curl it.
  - An answer after an edit that failed and was never redone is sent back: the file is as it was, so the change can't be described as made. A file left with a syntax error is held like a failing check.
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

### Two surfaces: desktop app and terminal

- Bare `lair` picks for you: the terminal chat (TUI) when it runs in a terminal, the desktop app when an app launcher starts it.
- `lair app` is a real window on macOS and Windows, drawn by the system webview (WKWebView, WebView2): no browser tab, no white flash while it loads, links to other sites open in your browser, and an Edit menu on macOS so copy and paste work. If lair is already running it only shows the window; if it started lair, closing the window stops it. On Linux it stays an app-mode window of Chrome, Chromium, Edge or Brave, so the binary still needs no GTK or WebKit and runs headless; without one of them it opens the default browser and says so.
- `install.ps1` and the Scoop manifest add **lair** to the Windows Start menu, opening `lair app`.
- New desktop layout: a sidebar with a **Chat / Code** switch, search, history grouped by day and the machine card, and the conversation in an inset panel. Chat opens on the orb with suggestions; Code shows `folder / thread`, folds each turn's steps under "Worked for Xs" and keeps a workspace card with the branch, `+/-` changes and the agent's edits to undo (`GET /lair/v1/workspace`).
- The TUI was redone in the same spirit: a welcome box that scrolls away, `● tool(args)` lines with `⎿` results (`ctrl+o` expands the latest), numbered approvals (`1` `2` `3`, arrows, Enter), a rounded input that collapses long pastes to `[Pasted N lines]`, a status line with mode, model, context and sandbox, and `?` for shortcuts. `NO_COLOR` is honoured, and `LAIR_THEME=light|dark` (or a light `COLORFGBG`) picks the palette.
- `lair serve --open` is gone, and so is the PWA: `lair serve` is the headless API server for integrations, and `lair app` is how you open the UI.

### Install anywhere

- Releases carry the Windows Vulkan build as a `.zip` too, which Winget needs: it refused v1.0.1 over its `.tar.gz`.

## 1.0.1

### Install anywhere

- `HF_ENDPOINT` / `--hf-endpoint` sends all Hugging Face traffic through a mirror (e.g. `https://hf-mirror.com`); `HF_TOKEN` goes only to that endpoint.
- Native CUDA builds for Linux and Windows x86_64. `install.sh` and `install.ps1` pick them when `nvidia-smi` is present (WSL included); `lair update` keeps the build you have; `LAIR_VARIANT=cuda|vulkan|cpu` chooses.
- Windows release binaries carry the C runtime and no longer use OpenMP, so they shouldn't need the Visual C++ Redistributable.
- The first run shows the model and its size before downloading and asks at a terminal (`--yes` skips the question). Machines with 8 GB of RAM or less and no GPU start with a model of up to 2 GB (fallback: Qwen3 1.7B).
- Files that come with a model but can't chat (`imatrix` calibration data, draft heads such as `mtp-`, `dflash-` and `dspark-`, adapters) are never picked as the model; a first run could download one and end with nothing to chat with.
- Releases commit a Scoop bucket (`scoop bucket add lair https://github.com/bernardofernandezz/lair`) and can submit to Winget and the AUR once `WINGET_TOKEN` and `AUR_SSH_PRIVATE_KEY` are set.

### Mesh without Tailscale

- `lair serve --lan` finds other lair nodes on the local network over mDNS. `lair pair` pairs two nodes with a one-time code; their models then show up as `model@machine` and in `auto`. Nothing found on the LAN is trusted until paired, and with `--lan` other machines need the token, a pairing or tailnet trust. `lair pair --forget <node>` revokes a node. **Settings → Machines** does the same from the web UI: it shows the nodes seen on the LAN, issues a code with its countdown, pairs with a seen or typed node and forgets one; `GET /lair/v1/pair` lists the state without ever returning a secret.
- Tailnet discovery on Windows: lair talks to tailscaled's named pipe, so peers and `whois` trust work like on Linux and macOS.

### Web UI

- Parity with the TUI: set the verify command in Settings and see each verify run as a step; undo the agent's file edits from a tool card or the edit timeline; retry the last prompt on the biggest model available, here or on a peer.
- Live HUD under the composer: where the model runs, VRAM/RAM, GPU layers, tok/s, peers online and the egress meter.
- Privacy tab in Settings: what left this machine by destination, the command sandbox status, and the agent's audit log.
- Easier to use on phones: 44px touch targets, no zoom on iOS when tapping a field, settings fit a 360px screen, sidebar as a drawer.
- The web UI speaks 13 languages — English, Portuguese, Spanish, French, German, Chinese, Japanese, Korean, Hindi, Arabic (right to left), Russian, Indonesian and Turkish — picked in Settings → General or from the browser and switched without a reload. Each catalog is tested against English for keys, placeholders, plural forms and the spaces messages are joined with.
- New API routes: `GET /lair/v1/status`, `/lair/v1/audit`, `/lair/v1/escalate`, `/lair/v1/conversations/{id}/checkpoints`, `POST /lair/v1/conversations/{id}/undo`.

### One product

- Web UI, TUI and landing page share one brand: graphite neutrals, one indigo accent and the same emblem (tokens in `docs/brand.md`). The TUI header shows the emblem instead of the pearl mascot.
- `lair chat` is the single terminal command; `run` and `tui` still work as aliases.
- Skills can be standard `SKILL.md` folders (Agent Skills format); a skill without `when` activates on its name when the name is specific (two words, or one of 6+ letters). `skill.json` + `prompt.md` still load.
- Removed the unmaintained macOS, Windows and Linux tray helpers; `lair app`, the PWA and `lair service` are the desktop story.
- The landing page is published to GitHub Pages at https://bernardofernandezz.github.io/lair/ in the same 13 languages, each at its own URL with hreflang, canonical links and right-to-left Arabic, plus a hint when the browser prefers another language.

### Thinking budget

- A `medium` reasoning level (~2048 thinking tokens) between `low` and `high`, in `--reasoning`, `reasoning_effort`, Ollama's `think`, the TUI's `/effort` and the web UI. Older peers read `medium` as `high`.
- Thinking never takes more than 3/4 of `max_tokens`, so a reasoning model always leaves room for an answer instead of ending mid-thought.
- Anthropic `/v1/messages` honors `thinking.budget_tokens`; `adaptive` thinking follows `output_config.effort`, else `--reasoning`.
- A prompt too long for the context is fitted instead of refused: old tool results are shortened, then old messages dropped (with a note to the model), then the middle of the longest message cut; the system prompt stays whole. Up to `max_tokens` (at most a quarter of the context) is kept for the answer. The cut moves in quarter-context steps, so clients that resend the whole history keep reusing the cached prefix.
- Anthropic usage no longer counts cache reads twice: `input_tokens` leaves out `cache_read_input_tokens`.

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
