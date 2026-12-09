# Launch Kit (v1.0.0)

Draft posts and a launch-day checklist for v1.0.0. Edit any benchmark numbers or URLs to match the published release before posting.

---

## Show HN

**Title:**
```text
Show HN: Lair – Single-binary local AI server with hardware auto-fit and Tailscale mesh
```

**Link:** `https://github.com/bernardofernandezz/lair`

**First comment:**

```text
Hi HN, I built lair — a single Rust binary on top of llama.cpp for running GGUF models across your own machines.

Why I built it: every time I set up local models on a new laptop, desktop, or Linux box, I spent an hour doing the same manual math — checking free VRAM, guessing which quant fits, setting GPU layers and context length, copying models I already had in Ollama, and wiring up separate endpoints for chat UIs, editors, and Claude Code. I wanted one binary with zero accounts and zero telemetry that figures out the hardware itself and speaks the APIs existing tools already use.

What it does:

- Single binary, built on llama.cpp: embedded React UI, terminal chat (`lair chat`), agent mode with explicit approval cards, MCP servers (`mcp.json` hot-reloaded), local SQLite memory (FTS5 + local embeddings via bge-m3), and three HTTP APIs on port 8080.
- Hardware auto-pick and MoE speed estimation: on startup it reads CPU, RAM, and GPU memory (Metal, Vulkan, CUDA, or CPU), checks trending + curated GGUF repos on Hugging Face, and ranks what actually fits. Once any model runs, it measures memory bandwidth (`s/tok = bytes_read * (f / K_gpu + (1 - f) / K_cpu)`) and estimates tokens/s for models you haven't downloaded yet — scaling MoE models like Qwen3-30B-A3B by their active expert share rather than total file size.
- Per-model tuning and multi-model pool: each model gets its own GPU layer offload and context size (8k–32k) fitted to free memory at load time. Multiple models stay resident concurrently and evict LRU when memory gets tight.
- Tailscale multi-machine mesh: nodes on the same tailnet discover each other via the local `tailscaled` socket and trust requests via `tailscale whois` (no cloud coordinator). Remote models appear as `model@machine`, and `model: "auto"` routes each request to the biggest model that is fast right now across your machines, accounting for active load. History, files, and agent tools stay on the local node.
- 30-second Ollama drop-in: reads `~/.ollama/models` in place without duplicating blobs, supports Ollama names (`lair pull qwen3`, `llama3.2:3b`, etc.), and implements `/api/chat`, `/api/generate`, `/api/embed`, `/api/tags`, `/api/ps`, `/api/pull`, etc. Start with `--port 11434` to swap it straight in.
- Local Claude Code and editor support: speaks OpenAI (`/v1/*`), Ollama (`/api/*`), and Anthropic (`/v1/messages`, `/v1/messages/count_tokens`) with streaming, tool calling, structured JSON output, vision, and thinking blocks. `ANTHROPIC_BASE_URL=http://localhost:8080 ANTHROPIC_API_KEY=local claude` works out of the box.

Nothing leaves the machine unless you ask for it (downloading from Hugging Face, or optional SearXNG web search in agent mode). Zero telemetry. MIT licensed.

Reproducible benchmarks and methodology: https://github.com/bernardofernandezz/lair/blob/main/docs/benchmarks.md

Happy to answer questions about the llama.cpp integration, the speed estimator, tool-call parsing, or the Tailscale peering design.
```

---

## r/LocalLLaMA

**Title:**
```text
lair v1.0: Single Rust binary on llama.cpp – auto VRAM/ctx fitting, MoE tok/s estimation before download, Tailscale multi-machine `auto` routing, and OpenAI + Ollama + Anthropic APIs
```

**Body:**

```markdown
I just tagged **v1.0.0** of [lair](https://github.com/bernardofernandezz/lair), a single-binary local AI server and UI written in Rust on top of `llama.cpp` (MIT, zero telemetry, no Electron).

I built it because I got tired of babysitting `n_gpu_layers`, context sizes, and quant picks across a desktop GPU, an Apple Silicon laptop, and an ARM Linux box — and tired of duplicating multi-GB GGUF files just to try another tool.

### What's different about it

- **Any GGUF, plus your existing Ollama store in place:** Point it at any `.gguf` folder (`-m`), pull straight from Hugging Face (`lair pull Qwen/Qwen3-8B-GGUF` or `owner/repo:Q5_K_M`, split GGUFs + `mmproj` handled automatically, SHA-256 verified, resumable), or let it read `~/.ollama/models` directly without copying blobs.
- **Per-model VRAM & context fitting + multi-model pool:** Instead of one global `--ngl` and `--ctx`, lair runs `llama.cpp`'s fit per model against currently free memory (8,192 up to 32,768 ctx), keeps multiple models loaded side by side, serves different models concurrently, and evicts the longest-idle model when a new one needs room.
- **Speed estimation before you download (MoE-aware):** After any model runs (or via `lair bench`), lair records GPU and CPU bandwidth constants and predicts `~tok/s` for models on Hugging Face before you pull them. For MoE models (`Qwen3-30B-A3B`, `gpt-oss`, Mixtral, etc.) it estimates by active weights per token instead of total file size.
- **`auto` routing across your Tailscale machines:** Run `lair serve` on multiple boxes on your tailnet; they discover each other through `tailscaled` and authenticate with `tailscale whois`. Remote models show up as `model@machine` (and you can manage/pull models on another node via `lair pull ... --node box` or the UI). Sending `"model": "auto"` picks the biggest model that is fast right now across your machines, accounting for what's already loaded and active queue depth.
- **OpenAI + Ollama + Anthropic API parity on one port (`:8080`):**
  - OpenAI: `/v1/chat/completions`, `/v1/completions`, `/v1/embeddings`, `/v1/models`, `response_format` (`json_object` / `json_schema` grammar-constrained), `reasoning_effort`, `tools`, `stream_options.include_usage`, `timings`.
  - Ollama: `/api/chat`, `/api/generate`, `/api/embed`, `/api/embeddings`, `/api/tags`, `/api/show`, `/api/ps`, `/api/pull`, `/api/delete`. Run `lair serve --port 11434` to drop it into existing Ollama setups.
  - Anthropic: `/v1/messages` and `/v1/messages/count_tokens` so Claude Code runs locally (`ANTHROPIC_BASE_URL=http://localhost:8080 ANTHROPIC_API_KEY=local claude`, `--ctx 32768` recommended).
- **Desktop app + terminal chat + local memory + agent mode:** the desktop UI is embedded in the binary and opens in a native window (`lair app`); SQLite stores chats + workspace chunks with FTS5 and optional local `bge-m3` embeddings; agent mode supports workspace tools, approval cards, and hot-reloaded `mcp.json` servers.

### Backends & install

- **macOS (Apple Silicon):** Metal (`install.sh` or Homebrew)
- **Linux (x86_64 & arm64):** Vulkan (NVIDIA/AMD/Intel, no CUDA install needed) or CPU, plus CUDA Docker image (`ghcr.io/bernardofernandezz/lair:cuda`, RTX 20xx–50xx)
- **Windows (x86_64):** Native Vulkan or CPU (`install.ps1`)

Repo: https://github.com/bernardofernandezz/lair  
Integrations (Continue, Zed, Open WebUI, Claude Code, Aider, Cline): https://github.com/bernardofernandezz/lair/blob/main/docs/integrations.md  
Benchmarks: https://github.com/bernardofernandezz/lair/blob/main/docs/benchmarks.md

Would love feedback from folks running mixed GPU/CPU rigs, MoE models, or multi-machine setups.
```

---

## Launch Day Checklist

### 1. Cut and verify `v1.0.0`
- [ ] Confirm `Cargo.toml` version is `1.0.0` and `CHANGELOG.md` has the `1.0.0` release notes.
- [ ] Verify `docs/benchmarks.md` and `docs/claude-code.md` links match the exact paths on `main`.
- [ ] Push tag `v1.0.0` (`git tag v1.0.0 && git push origin v1.0.0`) and wait for `.github/workflows/release.yml` to finish all binary builds, upload `SHA256SUMS`, undraft the release, publish Docker images (`cpu` and `cuda`), and update `Formula/lair.rb`.

### 2. Smoke-test installers on clean targets
- [ ] Linux x86_64 (Vulkan + CPU fallback): run `install.sh`, verify `lair --version`, `lair serve`, and first-run download.
- [ ] macOS arm64: verify `install.sh` and `brew tap bernardofernandezz/lair https://github.com/bernardofernandezz/lair && brew install bernardofernandezz/lair/lair`.
- [ ] Windows x86_64: verify `install.ps1` and `lair --version` in PowerShell.
- [ ] Docker: verify `docker compose up` (CUDA) and `docker compose --profile cpu up lair-cpu`.

### 3. Generate and submit package manager manifests
Download `SHA256SUMS` from the `v1.0.0` release, then run the generators:
- [ ] **Homebrew:** verify the `homebrew` job in `release.yml` committed `Formula/lair.rb` with matching checksums.
- [ ] **Scoop:** generate `lair.json` (`scripts/scoop-manifest.sh v1.0.0 SHA256SUMS`) and `lair-cpu.json` (`scripts/scoop-manifest.sh v1.0.0 SHA256SUMS cpu`) and publish to your Scoop bucket (or submit to `ScoopInstaller/Main` once eligible).
- [ ] **Winget:** generate manifests with `scripts/winget-manifests.sh v1.0.0 SHA256SUMS /tmp/winget/1.0.0`, validate with `winget validate`, and open a PR to `microsoft/winget-pkgs`.
- [ ] **AUR:** generate `PKGBUILD` with `scripts/aur-pkgbuild.sh v1.0.0 SHA256SUMS`, generate `.SRCINFO` (`makepkg --printsrcinfo > .SRCINFO`), test with `makepkg -si`, and push `lair-bin` to `ssh://aur@aur.archlinux.org/lair-bin.git`.
- [ ] **Nix:** test `nix develop` and `nix build` against `flake.nix`.

### 4. Open community channels
- [ ] Enable **GitHub Discussions** in repo Settings (confirm Categories: Q&A, Ideas, Show and tell).
- [ ] Run `scripts/seed-good-first-issues.sh` (dry run first, then `--apply`) to create labels and seed the starter `good first issue` backlog.
- [ ] Pin a welcome thread in Discussions linking `ROADMAP.md` and `CONTRIBUTING.md`.

### 5. Publish launch posts
- [ ] Post **Show HN** (Tuesday–Thursday morning US Eastern tends to get the best technical discussion; stay around for 2–3 hours to answer technical questions).
- [ ] Post **r/LocalLLaMA** with real local benchmark numbers from your own hardware.
- [ ] Watch incoming issues and Discussions; triage install/GPU edge cases quickly on day 1.

### 6. Follow-up ecosystem PRs (week 1)
- [ ] Open docs PRs for Continue, Zed, and Open WebUI using the snippets in `docs/integrations.md#upstream-ecosystem-pr-guide`.
