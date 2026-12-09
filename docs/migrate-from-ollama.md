# Switch from Ollama to lair in 30 seconds

**Zero re-downloads.** lair reads Ollama's existing model store in place—from `~/.ollama/models` (`%USERPROFILE%\.ollama\models` on Windows) or wherever `OLLAMA_MODELS` points—including vision projectors (`application/vnd.ollama.image.projector`). Your downloaded models show up immediately under the exact same names (like `qwen3:8b` or `gemma3:4b`), lair skips its first-run download when it finds them, and lair **never** modifies or deletes Ollama's blobs.

You can run lair alongside Ollama on port `8080`, or drop it straight onto port `11434` so every app already configured for Ollama works unchanged.

---

## 1. Install lair

### Linux and macOS

```bash
curl -fsSL https://raw.githubusercontent.com/bernardofernandezz/lair/main/install.sh | sh
```

Or with Homebrew (macOS and Linux):

```bash
brew tap bernardofernandezz/lair https://github.com/bernardofernandezz/lair
brew install bernardofernandezz/lair/lair
```

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/bernardofernandezz/lair/main/install.ps1 | iex
```

> On Linux and Windows, the installer picks the Vulkan build when a GPU driver is present (NVIDIA, AMD, and Intel all work without CUDA) and the CPU build otherwise. Macs use Metal.

---

## 2. Check that lair sees your Ollama models

```bash
lair list
```

Every model Ollama already pulled appears right away, tagged with `(ollama)` (and `(vision)` when its manifest includes a vision projector blob):

```text
gemma3:4b (ollama) (vision)                          3.3 GB
qwen3:8b (ollama)                                    5.2 GB
```

If you keep Ollama's store in a custom directory, make sure `OLLAMA_MODELS` is set in your environment—lair reads the exact same variable.

---

## 3. Run side-by-side or drop-in replace

### Option A: Run side-by-side on port `8080` (keep Ollama running)

Start lair on its default port:

```bash
lair serve
```

Point any Ollama-compatible app or SDK at `http://localhost:8080` (for example `OLLAMA_HOST=http://localhost:8080`). For lair's own chat, run `lair app` (the desktop window, which uses this server when it's already running) or `lair` in a terminal.

Verify it is serving your models:

```bash
curl http://localhost:8080/api/tags
```

### Option B: Drop-in replacement on port `11434` (zero client changes)

Stop Ollama first so port `11434` is free, then start lair on `11434`. Every tool expecting Ollama at `http://localhost:11434` will talk to lair automatically.

#### Linux (systemd)

```bash
sudo systemctl stop ollama
# Optional: prevent Ollama from starting again on boot
sudo systemctl disable ollama

lair serve --port 11434
```

#### macOS

```bash
# If you installed the Ollama macOS app (or quit it from the menu bar):
osascript -e 'quit app "Ollama"'
# If you installed Ollama via Homebrew:
brew services stop ollama

lair serve --port 11434
```

#### Windows (PowerShell)

```powershell
# Quit Ollama from the system tray, or stop its process:
Stop-Process -Name "ollama*" -Force -ErrorAction SilentlyContinue

lair serve --port 11434
```

#### Verify

```bash
lair list
curl http://localhost:11434/api/tags
```

On Windows PowerShell, use `curl.exe http://localhost:11434/api/tags` (or `Invoke-RestMethod http://localhost:11434/api/tags`).

You should see JSON listing all of your Ollama models (and any GGUF models in lair's own folder) with their sizes, architecture, parameter count, and quantization level.

---

## 4. Supported Ollama API endpoints

lair serves the Ollama API under `/api` on the same port as its OpenAI (`/v1`) and Anthropic (`/v1/messages`) APIs:

| Endpoint | Method | What lair supports |
| --- | --- | --- |
| `/api/chat` | `POST` | Chat completions (NDJSON streaming and non-streaming), `tools`, `images` (base64), `think` (`true`/`false`/`"low"`/`"medium"`/`"high"`), `format` (`"json"` or JSON Schema), `options`, `keep_alive`, and empty `messages` to preload/unload |
| `/api/generate` | `POST` | Text completions (NDJSON streaming and non-streaming), `system`, `images`, `raw`, `think`, `format`, `options`, `keep_alive`, and empty `prompt` to preload/unload |
| `/api/embed` | `POST` | Embeddings for one string or an array via `input` |
| `/api/embeddings` | `POST` | Legacy single-prompt embeddings via `prompt` |
| `/api/tags` | `GET` | Lists local models (including Ollama store models) and discovered Tailscale peer models |
| `/api/show` | `POST` | Model metadata (`details`, `model_info`, context length) and `capabilities` (`completion`, `tools`, `thinking`, `vision`, or `embedding`) |
| `/api/ps` | `GET` | Models currently in memory, with `size_vram`, `context_length`, and `expires_at` |
| `/api/pull` | `POST` | Downloads from Hugging Face (`owner/repo`, `hf.co/owner/repo:QUANT`) or known Ollama library names below, streaming progress NDJSON (verified against Hugging Face's SHA-256) |
| `/api/delete` | `DELETE` | Deletes a model from lair's own models folder; **refuses** to delete files outside it (so Ollama's blobs are never touched) |
| `/api/version` | `GET` | Returns an Ollama-compatible API version (`0.12.0`) |

---

## 5. Pulling models with Ollama names

Both `lair pull <name>` and `POST /api/pull` accept:

- Any Hugging Face GGUF repo (`Qwen/Qwen3-8B-GGUF`, `Qwen/Qwen3-8B-GGUF:Q5_K_M`, or `hf.co/owner/repo:QUANT`)—lair automatically selects the best quantization for your GPU/RAM (and downloads the smallest vision projector if the repo has one).
- Common Ollama library names (with or without `:latest`), mapped to a fixed list of trusted Hugging Face GGUF repositories so names cannot be squatted:

| Ollama name | Mapped Hugging Face repository |
| --- | --- |
| `qwen3`, `qwen3:8b` (also `:0.6b`, `:1.7b`, `:4b`, `:14b`, `:32b`) | `Qwen/Qwen3-8B-GGUF` (matching size repo) |
| `qwen3:30b` | `Qwen/Qwen3-30B-A3B-GGUF` |
| `qwen2.5-coder`, `qwen2.5-coder:7b` (also `:1.5b`, `:14b`, `:32b`) | `Qwen/Qwen2.5-Coder-7B-Instruct-GGUF` (matching size repo) |
| `qwen2.5vl`, `qwen2.5vl:7b` | `ggml-org/Qwen2.5-VL-7B-Instruct-GGUF` |
| `llama3.2`, `llama3.2:3b` (also `:1b`) | `bartowski/Llama-3.2-3B-Instruct-GGUF` (`1B` for `:1b`) |
| `llama3.1`, `llama3.1:8b` | `bartowski/Meta-Llama-3.1-8B-Instruct-GGUF` |
| `gemma3`, `gemma3:4b` (also `:1b`, `:12b`, `:27b`) | `ggml-org/gemma-3-4b-it-GGUF` (matching size repo) |
| `mistral`, `mistral:7b` | `bartowski/Mistral-7B-Instruct-v0.3-GGUF` |
| `phi4`, `phi4:14b` | `bartowski/phi-4-GGUF` |
| `deepseek-r1:1.5b`, `:7b`, `:14b`, `:32b` | `bartowski/DeepSeek-R1-Distill-Qwen-<size>-GGUF` |
| `gpt-oss`, `gpt-oss:20b` (also `:120b`) | `ggml-org/gpt-oss-20b-GGUF` (`120b` for `:120b`) |
| `nomic-embed-text` | `nomic-ai/nomic-embed-text-v1.5-GGUF` |
| `bge-m3` | `gpustack/bge-m3-GGUF` |

For models not in the table above, pass the Hugging Face repo directly (for example `lair pull owner/model-GGUF` or `POST /api/pull` with `"model": "hf.co/owner/model-GGUF:Q4_K_M"`).

---

## 6. What you gain by switching

| Capability | What lair does |
| --- | --- |
| **Automatic hardware tuning per model** | Measures free VRAM and RAM at load time and fits GPU offload layers and context length (`8,192` up to `32,768` tokens automatically, or higher with `--ctx`) per model. Keeps multiple models loaded concurrently and evicts the longest-idle one only when memory is needed. |
| **MoE-aware speed estimation before download** | Once any model has run (`lair bench` or normal chat), lair estimates tokens/sec for models you have not downloaded yet. For Mixture-of-Experts models like `Qwen3-30B-A3B` or `gpt-oss`, estimates follow active weights per token rather than full file size. |
| **`auto` multi-machine routing over Tailscale** | Run lair on multiple machines in your Tailscale tailnet and they discover each other automatically. Send `"model": "auto"` to route each request to the biggest fast model across your machines, or pick a node explicitly with `model@machine`. |
| **Three APIs on one port** | Speaks Ollama (`/api/*`), OpenAI (`/v1/*`), and Anthropic (`/v1/messages`, `/v1/messages/count_tokens`) simultaneously—so tools like [Claude Code](claude-code.md) work out of the box without a proxy. |
| **Desktop app, terminal chat, SQLite memory & agent mode** | A native desktop window (`lair app`) and a full-screen terminal chat (`lair`), persistent searchable conversations in SQLite, local full-text + embedding semantic memory across chats and workspace files, MCP server support, and an approval-gated agent mode—all in one binary. |
| **Tool calling for every chat model** | Translates client `tools` into a plain-text protocol and parses calls back out, so models work with tool-calling clients even without a native tool chat template. |
| **Zero telemetry** | Single Rust binary on `llama.cpp`. Prompts, files, embeddings, and models stay on hardware you own. |

---

## Keeping or removing Ollama afterwards

lair never writes to `~/.ollama/models`. If you later decide to remove Ollama and reclaim its disk space, pull the models you want into lair first (`lair pull <model>`—stored in `~/.local/share/lair/models` on Linux/macOS or `%LOCALAPPDATA%\lair\models` on Windows), then remove Ollama's folder when you are ready.
