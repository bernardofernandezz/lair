# Changelog

## Unreleased

### Two surfaces: desktop app and terminal

- Bare `lair` picks for you: the terminal chat (TUI) when it runs in a terminal, the desktop app when an app launcher starts it.
- `lair app` is a real window on macOS and Windows, drawn by the system webview (WKWebView, WebView2): no browser tab, no white flash while it loads, links to other sites open in your browser, and an Edit menu on macOS so copy and paste work. If lair is already running it only shows the window; if it started lair, closing the window stops it. On Linux it stays an app-mode window of Chrome, Chromium, Edge or Brave, so the binary still needs no GTK or WebKit and runs headless; without one of them it opens the default browser and says so.
- `install.ps1` and the Scoop manifest add **lair** to the Windows Start menu, opening `lair app`.
- New desktop layout: a sidebar with a **Chat / Code** switch, search, history grouped by day and the machine card, and the conversation in an inset panel. Chat opens on the orb with suggestions; Code shows `folder / thread`, folds each turn's steps under "Worked for Xs" and keeps a workspace card with the branch, `+/-` changes and the agent's edits to undo (`GET /lair/v1/workspace`).
- The TUI was redone in the same spirit: a welcome box that scrolls away, `● tool(args)` lines with `⎿` results (`ctrl+o` expands the latest), numbered approvals (`1` `2` `3`, arrows, Enter), a rounded input that collapses long pastes to `[Pasted N lines]`, a status line with mode, model, context and sandbox, and `?` for shortcuts. `NO_COLOR` is honoured, and `LAIR_THEME=light|dark` (or a light `COLORFGBG`) picks the palette.
- `lair serve --open` is gone, and so is the PWA: `lair serve` is the headless API server for integrations, and `lair app` is how you open the UI.

### Install anywhere

- `HF_ENDPOINT` / `--hf-endpoint` sends all Hugging Face traffic through a mirror (e.g. `https://hf-mirror.com`); `HF_TOKEN` goes only to that endpoint.
- Native CUDA builds for Linux and Windows x86_64. `install.sh` and `install.ps1` pick them when `nvidia-smi` is present (WSL included); `lair update` keeps the build you have; `LAIR_VARIANT=cuda|vulkan|cpu` chooses.
- Windows release binaries carry the C runtime and no longer use OpenMP, so they shouldn't need the Visual C++ Redistributable.
- The first run shows the model and its size before downloading and asks at a terminal (`--yes` skips the question). Machines with 8 GB of RAM or less and no GPU start with a model of up to 2 GB (fallback: Qwen3 1.7B).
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
- Removed the unmaintained macOS, Windows and Linux tray helpers; `lair app` and `lair service` are the desktop story.
- The landing page is published to GitHub Pages at https://bernardofernandezz.github.io/lair/ in the same 13 languages, each at its own URL with hreflang, canonical links and right-to-left Arabic, plus a hint when the browser prefers another language.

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
