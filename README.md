<div align="center">

# lair

**Reads your hardware, picks the best model, and turns all your machines into one AI.**

Single Rust binary on [llama.cpp](https://github.com/ggml-org/llama.cpp). Desktop app, terminal chat, agent, memory, and drop-in OpenAI, Ollama, and Anthropic APIs. Zero telemetry.

[![Release](https://img.shields.io/github/v/release/bernardofernandezz/lair?style=flat-square)](https://github.com/bernardofernandezz/lair/releases)
[![License](https://img.shields.io/github/license/bernardofernandezz/lair?style=flat-square)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-linux%20%7C%20macOS%20%7C%20windows-555?style=flat-square)

[Install](#install) · [From Ollama](#switch-from-ollama-in-30-seconds) · [Claude Code](#run-claude-code-locally) · [Benchmarks](docs/benchmarks.md) · [Security](#trust-security-and-zero-telemetry) · [Roadmap](ROADMAP.md)

<br>

![lair overview](docs/assets/demo.svg)

</div>

---

## Install

Linux (x86_64 and arm64) and macOS (Apple Silicon):

```bash
curl -fsSL https://raw.githubusercontent.com/bernardofernandezz/lair/main/install.sh | sh
lair
```

With [Homebrew](https://brew.sh) (macOS and Linux):

```bash
brew tap bernardofernandezz/lair https://github.com/bernardofernandezz/lair
brew install bernardofernandezz/lair/lair
```

Windows 10 or 11 (x86_64), in PowerShell:

```powershell
irm https://raw.githubusercontent.com/bernardofernandezz/lair/main/install.ps1 | iex
lair
```

Docker (NVIDIA CUDA or CPU):

```bash
curl -O https://raw.githubusercontent.com/bernardofernandezz/lair/main/compose.yaml
docker compose up                        # NVIDIA GPU via CUDA (RTX 20xx to 50xx)
docker compose --profile cpu up lair-cpu # CPU only
```

Then run `lair`. In a terminal it opens the full-screen terminal chat (TUI). From an app launcher it opens the desktop app, a native window that starts lair if it isn't running: the Windows installer adds **lair** to the Start menu, `lair service install` adds it to the Linux app menu, and `lair app` opens it from any terminal (macOS included). Docker runs the headless API server: point API clients at http://localhost:8080, or run `lair app` on the same machine to open the window on it.

On first run, if no models are found locally (including in `~/.ollama/models`), lair reads your hardware, picks the best model on Hugging Face that fits (up to 6 GB), and downloads it — falling back to Qwen3 4B (~2.5 GB) when Hugging Face can't be reached. Machines with 8 GB of RAM or less and no GPU get a small model instead (up to 2 GB, falling back to Qwen3 1.7B, ~1.1 GB). In a terminal it shows the model and its size and asks first (Enter or no answer in 30 seconds means yes; `--yes` skips the question); `--default-model ""` never downloads.

The installers verify `SHA256SUMS` before extracting, install into `~/.local/bin` (`%LOCALAPPDATA%\Programs\lair` on Windows) without root/admin, and on Linux and Windows automatically pick the CUDA build when an NVIDIA driver is present (`nvidia-smi`), the Vulkan build for other GPUs (AMD and Intel), or the CPU build otherwise; set `LAIR_VARIANT=cuda`, `vulkan`, or `cpu` to choose. `lair update` keeps the build you have unless `LAIR_VARIANT` says otherwise. The CUDA builds need only the NVIDIA driver, not the CUDA toolkit. Macs use Metal.

- **Desktop app & autostart:** `lair app` opens the desktop window (the system webview on macOS and Windows, an app window of Chrome, Edge, Chromium or Brave on Linux), and `lair service install` starts lair quietly at login — see [Desktop](docs/desktop.md).
- **Speaks your language:** the desktop app and landing page ship in 13 languages (English, Portuguese, Spanish, French, German, Chinese, Japanese, Korean, Hindi, Arabic, Russian, Indonesian and Turkish). The UI follows your browser or your pick in **Settings → General**, with right-to-left Arabic.
- **Hugging Face blocked?** Set `HF_ENDPOINT=https://hf-mirror.com` (or pass `--hf-endpoint`) and every model listing and download goes through that mirror.
- **Package managers:** build or run with Nix via [`flake.nix`](flake.nix) (`nix run` / `nix develop`), install with Scoop (`scoop bucket add lair https://github.com/bernardofernandezz/lair`, then `scoop install lair/lair`), or find the Winget and AUR (`lair-bin`) manifests attached to every release (`lair-packaging-manifests.tar.gz`).

### Windows

- **Native** is the way to use your GPU. Data lives in `%LOCALAPPDATA%\lair`, and agent commands run in PowerShell. Tailnet peers are discovered automatically, as on Linux and macOS.
- **WSL** works with the Linux installer: run `lair` there for the terminal chat; its API on localhost:8080 is reachable from Windows too. With an NVIDIA GPU it installs the CUDA build; otherwise the CPU build (Vulkan inside WSL is emulated and slower than CPU).
- lair needs the [Visual C++ Redistributable](https://aka.ms/vs/17/release/vc_redist.x64.exe) if Windows reports missing `VCRUNTIME140.dll`, `MSVCP140.dll`, or `VCOMP140.dll`.

## Switch from Ollama in 30 seconds

**Zero re-downloads.** lair reads `~/.ollama/models` (`%USERPROFILE%\.ollama\models` on Windows, or `OLLAMA_MODELS`) directly in place — including vision projectors — and never modifies or deletes Ollama's blobs. `lair list` shows your existing Ollama models right away:

```bash
lair list
lair serve --port 11434        # drop-in replacement (stop Ollama first), or omit --port to run side-by-side on :8080
curl http://localhost:11434/api/tags
```

lair implements `/api/chat`, `/api/generate`, `/api/embed`, `/api/embeddings`, `/api/tags`, `/api/show`, `/api/ps`, `/api/pull`, `/api/delete`, and `/api/version`. `lair pull` and `/api/pull` also accept common Ollama library names (`qwen3`, `llama3.2:3b`, `gemma3`, `deepseek-r1:7b`, `gpt-oss`…).

Full migration walkthrough: [docs/migrate-from-ollama.md](docs/migrate-from-ollama.md).

## Run Claude Code locally

lair speaks the Anthropic Messages API (`/v1/messages` and `/v1/messages/count_tokens`) natively with streaming, tools, thinking blocks, images, and KV-cache prefix reuse:

```bash
lair serve --ctx 32768
ANTHROPIC_BASE_URL=http://localhost:8080 ANTHROPIC_API_KEY=local claude
```

Any `claude-*` model name maps to `auto` (picking the biggest fast model across your machines), or set `ANTHROPIC_MODEL=Qwen3-8B-Q4_K_M` (or `model@machine`) to pin one. Claude Code's prompt is ~17k tokens, so keep `--ctx 32768` and run on a GPU.

VRAM model picks, laptop-to-desktop Tailscale setup, and troubleshooting: [docs/claude-code.md](docs/claude-code.md).

## Why lair

1. **Picks and tunes for your hardware** — Probes CPU, RAM, and every GPU (Metal, Vulkan, CUDA, CPU), ranks live trending and curated Hugging Face GGUF repos against your machine, estimates `~tok/s` before you download (scaling MoE models like `Qwen3-30B-A3B` by active weights per token), fits GPU layers and 8k–32k context per model, keeps multiple models loaded concurrently with LRU eviction, and verifies speed with reproducible `lair bench --compare-ollama` ([docs/benchmarks.md](docs/benchmarks.md)).
2. **All your machines, one AI** — Nodes on your [Tailscale](https://tailscale.com) network discover each other automatically and trust requests via `tailscale whois`. Pick any remote model as `model@machine`, download or manage models on another node (`lair pull <repo> --node <box>` or **Settings → Models**), or use `auto` to route each message to the biggest fast model across your machines while chat history, files, and agent tools stay local. No Tailscale? `lair serve --lan` finds lair nodes on the local network over mDNS, and `lair pair` (or **Settings → Machines**) pairs two of them with a one-time code; nothing found there is trusted until it is paired (see [docs/security.md](docs/security.md#3-network--authentication-trust-model)).
3. **Works with every tool you already use** — OpenAI (`/v1`), Ollama (`/api`), and Anthropic (`/v1/messages`) on one port with CORS, tool calling on any chat model (even without a native tool template), grammar-constrained JSON output (`response_format` / `format`), local embeddings (`/v1/embeddings`, `/api/embed`), inline base64 images, and controllable reasoning modes (`none` / `low` / `medium` / `high`). Ready-to-paste configs for Continue, Zed, Open WebUI, Aider, Cline, and SDKs in [docs/integrations.md](docs/integrations.md).
4. **Agent, memory & desktop UX** — Persistent SQLite chats searchable and citable with `@`, local hybrid semantic memory (FTS5 + local `bge-m3` embeddings over chats and workspace PDFs/code/Markdown), agent mode that builds, runs and checks its work (it re-runs failing tests after each edit and won't let an answer claim a check passes when it doesn't), `update_plan`, up to 100 tool steps, and hot-reloaded `mcp.json` servers, plus the desktop app (`lair app`) and background autostart (`lair service install`) ([docs/desktop.md](docs/desktop.md)).

## Usage

```bash
lair                                     # terminal chat in a terminal, the desktop app from an app launcher
lair app                                 # the desktop app: a native window, starting lair if it isn't running
lair chat [name]                         # terminal chat: full-screen TUI with agent tools and saved chats (--plain for line mode)
lair serve                               # headless API server for integrations on http://localhost:8080
lair chat --verify "cargo check"         # agent edits are checked before it answers; failures go back to it
lair chat -p "add a /health route and test it"  # one agent task without a screen: answer on stdout, steps on stderr
lair audit                               # what the agent did: every tool call, with status and sandbox mode
lair import claude-code                  # bring Claude Code's skills, commands, hooks and MCP servers (--yes applies)
lair task "fix the flaky test"           # a background task in its own worktree (list / show / apply / discard)
lair review --pr 42                      # findings on a diff or PR, ranked, with file:line
lair acp                                 # lair as the agent inside Zed, JetBrains or Neovim (Agent Client Protocol)
lair pull Qwen/Qwen3-8B-GGUF             # pick the best quant for this machine (or :Q5_K_M, qwen3, URL)
lair pull Qwen/Qwen3-8B-GGUF --node box  # download onto tailnet node `box`, fitted for its hardware
lair serve --lan                         # find lair nodes on the LAN (mDNS); only paired ones get in
lair pair                                # show a one-time code here; `lair pair <code> <node>` on the other
lair list                                # show local models (including Ollama models)
lair rm <name>                           # delete a model from lair's models folder
lair bench [name]                        # calibrate local speed estimates (add --compare-ollama for side-by-side)
lair service install                     # start lair automatically at login (`status` / `uninstall` too)
lair update                              # update to the latest verified release
```

Models live in `~/.local/share/lair/models` (`%LOCALAPPDATA%\lair\models` on Windows), or pass `-m <folder>`. **Settings → Models** in the desktop app lets you browse hardware-ranked Hugging Face models, search, download, unload, and manage remote nodes without restarting. Hugging Face downloads resume if interrupted, handle split GGUFs and vision projectors (`mmproj`) automatically, and check every file against Hugging Face's published SHA-256 hash. Set `HF_TOKEN` (or save it in **Settings → General**) for gated or private repos.

## Trust, security, and zero telemetry

**Zero telemetry. Prompts, replies, and models never leave hardware you own** — unless you add a cloud provider with your own key, which is off by default, counted by the egress meter, and blocked entirely in airplane mode (`--offline`).

- **No hidden network traffic:** all UI assets and fonts are embedded in the binary (no external CDNs), chats and memory stay in local SQLite, and every optional outbound request is documented in our network audit (including air-gapped startup).
- **Workspace path jail (`src/jail.rs`):** agent file tools only accept relative paths inside `<data>/workspace` and reject `..` traversal and symlinks pointing outside the root.
- **Explicit approvals:** read-only tools (`list_dir`, `read_file`, `search_memory`, `search_conversations`, `read_conversation`, `update_plan`) run seamlessly; anything that writes files, runs commands, accesses the network (`web_search`, `fetch_url`), saves skills, or calls an MCP server (`mcp__*`) shows the exact arguments and waits for **Allow once**, **Allow for this chat**, or **Deny**.
- **OS-level `run_command` sandboxing:** `--sandbox auto|strict|off` (`LAIR_SANDBOX`, default `auto`) wraps approved shell commands in `bwrap` (bubblewrap) on Linux and `/usr/bin/sandbox-exec` (Seatbelt) on macOS — restricting writes to the workspace, ephemeral `/tmp` and package-manager caches; `auto` keeps the network so the agent can install dependencies and test servers, `strict` also blocks it. On Windows or Linux hosts without `bwrap`, `auto` falls back to the shell and `strict` fails closed; review commands carefully or run lair in Docker.
- **Verified downloads & build provenance:** Hugging Face downloads check LFS SHA-256 hashes; `install.sh`, `install.ps1`, and `lair update` require matching `SHA256SUMS`; and GitHub Releases publish verifiable SLSA build provenance (`gh attestation verify <asset>.tar.gz --repo bernardofernandezz/lair`).

Read the full threat model and network audit in [docs/security.md](docs/security.md), and report vulnerabilities privately via [SECURITY.md](SECURITY.md).

---

<details>
<summary>Skills &amp; 3D scenes</summary>

A skill is a folder with a `SKILL.md`, the same [Agent Skills](https://docs.claude.com/en/docs/agents-and-tools/agent-skills/overview) format Claude Code and other tools use: frontmatter with `name` and `description`, then instructions in Markdown. It activates when one of its phrases matches whole words in your message (at most one runs per reply). The phrases come from lair's optional `when` list; a skill without one activates on its own name (`pdf-tools` matches "pdf-tools" or "pdf tools") when the name is specific enough: two or more words, or one of at least 6 letters, so a skill called `code` needs a `when` list:

```markdown
---
name: pirate
description: Talks like a pirate.
when: [pirate, arr]
---
Answer like an 18th-century pirate.
```

- Manage skills in **Settings → Skills**, or install from a `.zip`, GitHub folder (`github.com/owner/repo/tree/branch/folder`), or URL (only the `SKILL.md` is ever read; scripts and other files in the folder are ignored, never run). Older `skill.json` + `prompt.md` folders still load.
- lair ships with one built-in skill, **3D scenes**, which turns "3D" requests into an interactive Three.js scene (pass `--assets <folder>` to expose local `.glb`/`.gltf` models).
- Optional flags: `--skills-index <url>` to browse a JSON catalog (`{ "skills": [{ "id", "name", "description", "url" }] }`), `--skills-dir <folder>` for an extra read-only folder, `--no-skills` to disable all skills.
- In agent mode, `save_skill` can write skills into `<data>/skills` (with approval). Streamed API replies announce the active skill in a `lair.skill` SSE event.
- Skills are prompt instructions; only install them from sources you trust.

</details>

<details>
<summary>Tailscale networking details</summary>

- **Discovery:** every 60 seconds lair queries the local `tailscaled` Unix socket (`--tailscale-socket`) for online peers and probes each on the same port. Add non-tailnet machines with `--peer host:port`.
- **Trust:** requests from your tailnet are verified with `tailscale whois` and skip `LAIR_TOKEN` while `trustTailnet` is enabled (toggleable in Settings). All other callers follow `LAIR_TOKEN`.
- **Names:** nodes default to their Tailscale hostname, or whatever you pass to `--name` / `LAIR_NAME`.
- **Docker:** `docker compose -f compose.yaml -f compose.tailnet.yaml up` shares the host network and Tailscale socket — always set `LAIR_TOKEN` when binding on every interface.
- **Protocol:** peers communicate directly over your tailnet's encrypted links (`/lair/v1/node`, `/lair/v1/generate`) with no outside coordinator.

</details>

<details>
<summary>Configuration &amp; environment variables</summary>

Run `lair serve --help` for the full flag list. Common environment variables:

| Variable | Default | What it does |
| --- | --- | --- |
| `LAIR_TOKEN` | unset | Require this token on the UI and all APIs (`Authorization: Bearer` or `x-api-key`) |
| `LAIR_DATA` | `~/.local/share/lair`, `%LOCALAPPDATA%\lair` on Windows | Models, conversations, memory DB, skills, `mcp.json`, and agent workspace |
| `LAIR_DEFAULT_MODEL` | `auto` | First-run model when empty: `auto` picks the best fit, a `.gguf` URL pins one, `""` disables downloads |
| `HF_TOKEN` | unset | Hugging Face token for gated or private models (sent only to `huggingface.co`, or to `HF_ENDPOINT`) |
| `HF_ENDPOINT` | `https://huggingface.co` | Hugging Face mirror for listings and downloads, e.g. `https://hf-mirror.com` (`--hf-endpoint`) |
| `LAIR_SEARXNG` | unset | SearXNG base URL for the agent's `web_search` tool (JSON output enabled) |
| `LAIR_PEERS` | unset | Extra lair nodes as comma-separated `host:port` entries |
| `LAIR_MAX_STEPS` | `100` | Maximum agent tool steps per reply (`--max-steps`) |
| `LAIR_SPECULATE` | on | `0` turns off speculative decoding from the context (guessed tokens are verified, so output is unchanged) |
| `LAIR_TRACE` | unset | Print one JSON line per generation, tool call and engine pass to stderr (timings, tokens, cache use) |
| `LAIR_SANDBOX` | `auto` | OS sandbox for `run_command`: `auto`, `strict`, or `off` (`--sandbox`) |

Key flags: `--port` (`8080`), `--host` (`127.0.0.1`), `--reasoning` (`none` / `low` / `medium` / `high`), and per-model overrides `--ctx`, `--gpu-layers` (`0` for CPU only), and `--threads`.

lair binds to `127.0.0.1` by default. To expose it beyond localhost, set `LAIR_TOKEN`, pass `--host 0.0.0.0`, and put HTTPS in front.

</details>

<details>
<summary>Docker &amp; building from source</summary>

### Docker

Requires Docker plus the [NVIDIA Container Toolkit](https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/) for CUDA:

```bash
curl -O https://raw.githubusercontent.com/bernardofernandezz/lair/main/compose.yaml
docker compose up                          # NVIDIA GPU through CUDA (RTX 20xx to 50xx)
docker compose --profile cpu up lair-cpu   # no NVIDIA GPU
docker compose --profile web up            # also starts SearXNG (run from a repo clone)
```

Models go in `./models` (`LAIR_MODELS`), and the port stays on localhost (`LAIR_PORT`, default `8080`). Add `--build` from a clone to build locally; set `CUDA_ARCH` (`75` = RTX 20xx, `86` = 30xx, `89` = 40xx, `120` = 50xx) and `LAIR_BUILD_JOBS=2` on memory-constrained hosts.

### Build from source

You need Rust, [bun](https://bun.sh), `cmake`, and `clang`. With Nix, `nix develop` gives you a complete dev shell (including Vulkan headers on Linux), and `nix build` builds `lair` (or `nix build .#lair-vulkan` on Linux).

For Vulkan builds outside Nix, install the Vulkan headers, `glslc`, and SPIR-V headers:

```bash
sudo pacman -S vulkan-headers shaderc spirv-headers   # Arch
sudo apt install libvulkan-dev glslc spirv-headers    # Ubuntu 24.04
```

On Windows: Rust (MSVC), `bun`, `cmake`, and LLVM (`winget install Kitware.CMake LLVM.LLVM`), plus the [Vulkan SDK](https://vulkan.lunarg.com/sdk/home) for `--features vulkan`.

```bash
(cd web && bun install && bun run build)    # embeds the UI at compile time
cargo build --release --features vulkan     # or cuda, metal, or omit for CPU only
./target/release/lair
```

Run tests with `cargo test` and `(cd web && bun test)`. Model-loading tests are ignored by default; run them with `LAIR_TEST_MODEL=/path/to/model.gguf LAIR_TEST_EMBED_MODEL=/path/to/embed.gguf cargo test --release -- --include-ignored`.

```text
src/engine/          local GGUF pool, per-model VRAM/ctx fitting, KV prefix reuse, generation, embeddings
src/models.rs        unified local + Tailscale peer model runner and `auto` routing
src/hw.rs            CPU, RAM, GPU, and backend detection
src/hub.rs           Hugging Face trending/search ranking, quant selection, Ollama name mapping
src/ollama_store.rs  zero-copy reading of ~/.ollama/models (including vision projectors)
src/download.rs      resumable SHA-256 verified downloads, split GGUFs, model removal
src/speed.rs         measured GPU/CPU bandwidth, MoE-aware pre-download estimates, `auto` policy
src/bench.rs         `lair bench` local calibration and side-by-side Ollama comparison
src/memory.rs        hybrid SQLite FTS5 + embedding semantic memory over chats and workspace docs
src/peers.rs         Tailscale peer discovery, `tailscale whois` trust, remote generation
src/store/           SQLite persistence for conversations, settings, benchmarks, and chunks
src/turn.rs          conversation turn orchestration: history, `@` citations, skills, agent loop and its evidence rules
src/agent/           tool protocol/parser, workspace tools, background processes (`process.rs`), what runs prove
                     (`evidence.rs`), approvals, MCP client, OS sandbox (`sandbox.rs`)
src/skills/          skill catalog and URL/zip/GitHub installer
src/server/          HTTP adapters (OpenAI, Ollama, Anthropic, native UI), CORS, auth, settings
src/desktop.rs       `lair app` window (wry on macOS/Windows, app-mode browser on Linux) and `lair service` (systemd, LaunchAgent, Windows Startup)
src/tui/             full-screen interactive TUI (`lair chat`, alias `run`) with cached Markdown & agent tools
src/jail.rs          workspace and asset path confinement
web/                 React UI the desktop app shows (chat, sidebar, agent cards, model manager, skills, 3D scenes)
```

</details>

## Community & Roadmap

- See what shipped and what is next in [ROADMAP.md](ROADMAP.md).
- Share setups, ask questions, or propose ideas in [GitHub Discussions](https://github.com/bernardofernandezz/lair/discussions).
- Want to contribute? Read [CONTRIBUTING.md](CONTRIBUTING.md) and browse the [`good first issue`](https://github.com/bernardofernandezz/lair/labels/good%20first%20issue) label.
- Maintainers cutting releases: see [docs/releasing.md](docs/releasing.md).
- All community spaces follow our [Code of Conduct](CODE_OF_CONDUCT.md).
- Licensed under [MIT](LICENSE).
