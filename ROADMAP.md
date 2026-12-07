# Roadmap

What lair ships today, what comes next, and what it intentionally leaves out. Plans change based on what people actually run into; open an issue or a [Discussion](https://github.com/bernardofernandezz/lair/discussions) if something here matters to your setup.

## Shipped in v1.0.0

- **Single binary on llama.cpp:** Linux (x86_64 Vulkan/CPU, arm64 CPU), macOS (Apple Silicon Metal), Windows (x86_64 Vulkan/CPU), and Docker images (CUDA and CPU). Embedded React web UI plus `lair run` terminal chat.
- **Hardware-aware model selection & tuning:** Reads CPU, RAM, and GPUs; ranks trending and curated Hugging Face GGUF repos for your machine; predicts tokens/s before download (with MoE active-weight scaling); fits GPU layers and context (8k–32k) per model; keeps multiple models resident concurrently with LRU eviction.
- **Three HTTP APIs on one port:** OpenAI (`/v1/*`), Ollama (`/api/*`, plus reading `~/.ollama/models` in place and mapping common Ollama library names in `lair pull`), and Anthropic (`/v1/messages`, `/v1/messages/count_tokens` for Claude Code), with streaming, tool calling, structured JSON output, vision, reasoning modes, and embeddings.
- **Conversations, memory, skills, and agent mode:** SQLite chat store with `@` references; local hybrid memory (FTS5 + local `bge-m3` embeddings) over chats and workspace docs; workspace tools with explicit approval cards, `update_plan`, and hot-reloaded `mcp.json` servers; trigger-based skills.
- **Tailscale multi-machine mesh:** Automatic peer discovery and `tailscale whois` trust over `tailscaled`, `model@machine` routing, `auto` model selection across machines, remote model management in Settings, and `lair pull --node`.

## Next (v1.1)

- **Local voice chat:** Talk to any downloaded model hands-free, with spoken answers, barge-in, and agent tasks approved by voice. Speech-to-text (Qwen3-ASR) and text-to-speech (Qwen3-TTS) run in-process through llama.cpp's mtmd, with no new native dependencies and no audio leaving the machine. Also adds OpenAI-compatible `/v1/audio/transcriptions` and `/v1/audio/speech`. Plan: [docs/voice-plan.md](docs/voice-plan.md).
- **Signed macOS and Windows releases:** Notarized macOS binaries and Authenticode-signed Windows binaries so Gatekeeper and SmartScreen don't get in the way on first run.
- **Native Windows tailnet auto-discovery:** Talk to `tailscaled`'s Windows named pipe in `src/peers.rs` so Windows nodes discover peers automatically without `--peer`.
- **Official package manager repos:** Submit and automate releases to Winget (`microsoft/winget-pkgs`), Scoop, AUR (`lair-bin`), and Nix/nixpkgs alongside the existing Homebrew tap.
- **Deeper GPU and CPU backend tuning:** Better VRAM accounting when Vulkan drivers don't expose `VK_EXT_memory_budget`, physical-core topology detection for default `--threads` (especially Apple Silicon, ARM, and hybrid CPUs), and tighter MoE/architecture speed estimates.

## Later

- **Multi-GPU tensor split controls:** Configure tensor split ratios and device selection directly from the UI and CLI instead of relying only on `llama.cpp`'s automatic split.
- **Richer MCP server management in the UI:** Inspect running MCP servers, see tool lists and errors, and add/toggle servers from Settings without hand-editing `mcp.json`.
- **Lightweight native desktop tray app:** Optional small native wrapper for start-on-login, quick open, and seeing loaded models / GPU usage — without shipping a browser engine.
- **Distributed inference & routing improvements:** Smarter multi-node load balancing for `auto`, prefix caching for vision prompts, and exploring speculative decoding / draft-model support where `llama.cpp` exposes it cleanly.

## Non-Goals

- **Cloud accounts or hosted sync:** No sign-in walls, no subscriptions, no required cloud coordinator.
- **Telemetry or analytics:** Nothing leaves your machine unless you explicitly ask (downloading models, optional SearXNG search, or talking to your own peers).
- **An Electron wrapper:** lair stays a single small binary serving a plain web app.
- **Proprietary model formats or custom registries:** Standard `.gguf` files on disk and Hugging Face stay first-class.

## How to help

- Read [CONTRIBUTING.md](CONTRIBUTING.md) for the build setup, coding style, and test workflow.
- Browse [`good first issue`](https://github.com/bernardofernandezz/lair/labels/good%20first%20issue) or [docs/good-first-issues.md](docs/good-first-issues.md) for concrete, self-contained tasks pulled directly from the codebase.
- Start a thread in [GitHub Discussions](https://github.com/bernardofernandezz/lair/discussions) to propose larger changes or share how you run lair.
