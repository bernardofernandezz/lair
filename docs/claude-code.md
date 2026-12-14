# Run Claude Code locally with lair

lair implements the Anthropic Messages API natively (`/v1/messages` and `/v1/messages/count_tokens`), so [Claude Code](https://docs.anthropic.com/en/docs/claude-code) connects directly to your local GGUF models—or to a bigger GPU on another machine in your Tailscale network—with no proxy or adapter in between.

---

## Quickstart

### 1. Make sure you have a coding-capable model

If you already have models in lair or Ollama, check their exact names with `lair list`. Otherwise pull one suited to your GPU (see [Model recommendations by VRAM](#model-recommendations-by-vram) below):

```bash
lair pull Qwen/Qwen3-8B-GGUF
```

### 2. Start lair with a 32k context window

Claude Code's system prompt and built-in tool definitions use roughly 17,000 tokens before your first message. Start lair with `--ctx 32768` so the model does not shrink its context window below what Claude Code needs:

```bash
lair serve --ctx 32768
```

### 3. Launch Claude Code against lair

```bash
ANTHROPIC_BASE_URL=http://localhost:8080 \
ANTHROPIC_API_KEY=local \
ANTHROPIC_MODEL=Qwen3-8B-Q4_K_M \
claude
```

Or omit `ANTHROPIC_MODEL` to let lair pick automatically (`claude-*` model names map to `auto`):

```bash
ANTHROPIC_BASE_URL=http://localhost:8080 \
ANTHROPIC_API_KEY=local \
claude
```

> **Authentication:** When `lair serve` runs without `--token` / `LAIR_TOKEN`, any non-empty `ANTHROPIC_API_KEY` (such as `local`) works. If you start lair with `--token <secret>` or `LAIR_TOKEN=<secret>`, set `ANTHROPIC_API_KEY=<secret>`—lair validates Anthropic's `x-api-key` header (as well as `Authorization: Bearer`) against that token.

To avoid typing the variables every time, add a shell function or alias:

```bash
claude-local() {
  ANTHROPIC_BASE_URL=http://localhost:8080 \
  ANTHROPIC_API_KEY=local \
  ANTHROPIC_MODEL="${1:-auto}" \
  claude "${@:2}"
}
```

---

## How lair handles the Anthropic API

Everything Claude Code sends goes through lair's native Anthropic handler (`src/server/anthropic.rs`):

- **Endpoints:** `POST /v1/messages` (both SSE streaming and non-streaming JSON) and `POST /v1/messages/count_tokens` (returns an approximate token count at ~4 characters per token across `system`, `messages`, and `tools`).
- **Model routing (`claude-*` → `auto`):** Whenever a request names a `claude-*` model (including background or sub-agent requests Claude Code makes to Haiku/Sonnet), lair maps it to `auto`—picking the largest fast chat model available across your local machine and Tailscale peers. Naming any lair or Ollama model directly (for example `Qwen3-8B-Q4_K_M`, `qwen3:8b`, or `Qwen3-30B-A3B-Q4_K_M@desktop`) routes to that exact model.
- **Tool calling (`tools` & `tool_choice`):** Supports `input_schema`, multiple `tool_use` blocks per reply, `tool_result` (including `is_error`), and `tool_choice` (`auto`, `none`, `any`, and named `tool`). Because lair translates tools into a plain-text protocol and parses calls back out, **any** chat model can call Claude Code's tools, even if its chat template has no built-in tool format.
- **Extended thinking:** `thinking.type` `"enabled"` turns on deep reasoning, capped at `budget_tokens` when given, and streams `thinking` / `thinking_delta` blocks; `"adaptive"` reads `output_config.effort` (`low` / `medium` / `high` / `max`), else keeps lair's `--reasoning`; `"disabled"` turns reasoning off. Thinking never takes more than 3/4 of `max_tokens`, so an answer always has room. (Earlier turns' thinking blocks are omitted when replaying history.)
- **Images:** Inline `base64` `image` blocks work with any local vision model that has a projector (`mmproj`, including Ollama vision models). URL image links are refused so the server never fetches external URLs on a client's behalf.
- **Prompt caching metrics:** lair reuses llama.cpp's KV cache for matching prompt prefixes across turns and reports reused tokens in `usage.cache_read_input_tokens`, which keeps follow-up turns fast after Claude Code's initial ~17k-token system prompt is evaluated.
- **Sampling & stop sequences:** Forwards `temperature`, `top_p`, `top_k`, `max_tokens`, and `stop_sequences`.

---

## Model recommendations by VRAM

Claude Code relies heavily on long context (32k+ tokens) and structured multi-step tool calling, so leave headroom in VRAM for the KV cache alongside model weights. `lair pull <repo>` automatically picks the best quant for your hardware, or append `:QUANT` (such as `:Q4_K_M`) to leave extra room for `--ctx 32768`.

| Hardware / VRAM | Recommended models | Pull command | Notes |
| --- | --- | --- | --- |
| **8 GB VRAM** | `Qwen3-8B` (Q4_K_M, ~5 GB)<br>`Qwen2.5-Coder-7B-Instruct` (Q4_K_M, ~4.7 GB) | `lair pull Qwen/Qwen3-8B-GGUF:Q4_K_M`<br>`lair pull Qwen/Qwen2.5-Coder-7B-Instruct-GGUF:Q4_K_M` | Fits cleanly in 8 GB with `--ctx 32768`. `Qwen2.5-Coder-7B` avoids thinking overhead for faster direct edits. |
| **12–16 GB VRAM** | `Qwen3-14B` (Q4_K_M, ~9 GB)<br>`Qwen2.5-Coder-14B-Instruct` (Q4_K_M, ~9 GB) | `lair pull Qwen/Qwen3-14B-GGUF:Q4_K_M`<br>`lair pull Qwen/Qwen2.5-Coder-14B-Instruct-GGUF:Q4_K_M` | Noticeable jump in multi-file edits and tool-call reliability over 7B–8B models while keeping full GPU offload at 32k context. |
| **24 GB VRAM** | `Qwen3-30B-A3B` (Q4_K_M, ~18.6 GB) *(MoE)*<br>`Qwen3-32B` (Q4_K_M, ~19.8 GB)<br>`Qwen2.5-Coder-32B-Instruct` (Q4_K_M, ~19.8 GB) | `lair pull Qwen/Qwen3-30B-A3B-GGUF:Q4_K_M`<br>`lair pull Qwen/Qwen3-32B-GGUF:Q4_K_M`<br>`lair pull Qwen/Qwen2.5-Coder-32B-Instruct-GGUF:Q4_K_M` | **`Qwen3-30B-A3B`** is a Mixture-of-Experts model with only ~3B active parameters per token—it responds at 3B-class speed with 30B capability and leaves comfortable KV-cache headroom in 24 GB. |
| **32+ GB VRAM / Apple Silicon Unified Memory (36–64+ GB)** | `Qwen3-30B-A3B` (Q8_0, ~32.5 GB) *(MoE)*<br>`Qwen3-32B` (Q6_K or Q8_0)<br>`Qwen2.5-Coder-32B-Instruct` (Q6_K or Q8_0)<br>`gpt-oss-20b` *(MoE)* | `lair pull Qwen/Qwen3-30B-A3B-GGUF:Q8_0`<br>`lair pull Qwen/Qwen3-32B-GGUF`<br>`lair pull Qwen/Qwen2.5-Coder-32B-Instruct-GGUF`<br>`lair pull ggml-org/gpt-oss-20b-GGUF` | Plenty of room for higher quantizations and larger contexts (`--ctx 65536`) during long refactoring sessions. |

---

## Multi-machine setup: code on your laptop, run the model on a desktop GPU

If you have a desktop with a big GPU on your [Tailscale](https://tailscale.com) network, you can run `claude` on your laptop while your desktop does all the inference:

1. **On your desktop** (say its Tailscale hostname is `desktop`), start lair with a 32k context window:

   ```bash
   lair serve --ctx 32768
   ```

2. **On your laptop**, start lair normally:

   ```bash
   lair serve
   ```

   Within a minute, lair discovers `desktop` over `tailscaled` (verified with `tailscale whois`, no token needed between tailnet peers; on Windows or without Tailscale, pass `--peer <desktop-ip>:8080` instead).

3. **Run Claude Code on your laptop**, targeting the desktop model explicitly or via `auto`:

   ```bash
   # Target a specific model on your desktop:
   ANTHROPIC_BASE_URL=http://localhost:8080 \
   ANTHROPIC_API_KEY=local \
   ANTHROPIC_MODEL=Qwen3-30B-A3B-Q4_K_M@desktop \
   claude

   # Or let `auto` pick the biggest fast model across your tailnet:
   ANTHROPIC_BASE_URL=http://localhost:8080 \
   ANTHROPIC_API_KEY=local \
   claude
   ```

Your codebase, git repository, and shell commands stay on your laptop—only the model prompts and generated tokens travel over your encrypted Tailscale link.

---

## Troubleshooting

### `prompt is ... tokens, context is 8192`

Claude Code's initial prompt (system instructions + tool schemas) is around 17,000 tokens. By default, lair fits context between `8,192` and `32,768` tokens depending on free VRAM (and defaults to `8,192` on CPU-only machines). When a long session outgrows the context, lair shortens old tool results and leaves out old messages instead of failing; this error means the system prompt alone doesn't fit.

- Restart lair with `--ctx 32768` (or `--ctx 65536` if you have 24+ GB VRAM and run long sessions).
- If VRAM is tight at 32k context and layers spill to CPU, switch to a smaller quant such as `:Q4_K_M` or `:IQ4_XS` so both weights and KV cache stay on the GPU.

### The first reply takes minutes (CPU slowness)

Evaluating ~17,000 prompt tokens on a CPU takes several minutes per fresh prompt, whereas a GPU evaluates it in a few seconds (and subsequent turns reuse the KV cache prefix).

- Check `curl http://localhost:8080/api/ps` (or **Settings → Models** in the desktop app) and confirm `size_vram` is non-zero and layers are offloaded to your GPU.
- On Windows, use the **native** Windows build for Vulkan GPU support; WSL uses the CPU build unless you run lair's CUDA Docker image.
- Use a MoE model like `Qwen3-30B-A3B` if you want high speed without dropping to a tiny dense model.

### Small models loop, skip edits, or produce broken tool calls

Tool calling inside Claude Code requires following complex JSON schemas across many turns. Models below ~7B–8B parameters frequently miss required parameters, invent tool results, or stall in long thinking loops.

- Step up to at least an 8B–14B model (`Qwen3-8B`, `Qwen3-14B`, `Qwen2.5-Coder-14B`) or `Qwen3-30B-A3B` on 24 GB VRAM.
- If a small reasoning model spends too many tokens thinking before calling a tool, start lair with `--reasoning none` (or `--reasoning low`, which caps thinking at ~512 tokens) or switch to a non-thinking coding model like `Qwen2.5-Coder`.

### Pasting images fails when using a remote peer

lair only sends images to **local** vision models (remote peers cannot read temporary image files saved on your laptop). If you paste screenshots into Claude Code, pick a local model that has a vision projector (`lair list` marks Ollama vision models with `(vision)`).

### `authentication_error` on startup

If `lair serve` was started with `--token` or `LAIR_TOKEN`, Claude Code must send that exact value in `ANTHROPIC_API_KEY`.
