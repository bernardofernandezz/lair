# Integrations

lair exposes three HTTP APIs on the same port (`http://localhost:8080` by default):

| Format | Base URL | Endpoints | Auth header (when `LAIR_TOKEN` is set) |
| --- | --- | --- | --- |
| **OpenAI** | `http://localhost:8080/v1` | `/v1/chat/completions`, `/v1/completions`, `/v1/embeddings`, `/v1/models`, `/v1/models/{id}` | `Authorization: Bearer <token>` |
| **Ollama** | `http://localhost:8080` | `/api/chat`, `/api/generate`, `/api/embed`, `/api/embeddings`, `/api/tags`, `/api/show`, `/api/ps`, `/api/pull`, `/api/delete`, `/api/version` | `Authorization: Bearer <token>` |
| **Anthropic** | `http://localhost:8080` | `/v1/messages`, `/v1/messages/count_tokens` | `x-api-key: <token>` or `Authorization: Bearer <token>` |

When `LAIR_TOKEN` is unset, any non-empty placeholder API key (such as `local`) works for tools that require one.

### Model IDs

- **Installed model:** use the ID shown by `lair list` or `GET /v1/models` (for example `Qwen3-8B-Q4_K_M`, or an Ollama name like `qwen3:8b` read from `~/.ollama/models`).
- **`auto`:** picks per request the biggest model that is fast right now across this machine and your Tailscale peers. Requests with images always route to a local vision model.
- **`model@machine`:** pins a specific model on a Tailscale peer (for example `Qwen3-32B-Q4_K_M@workstation`).
- **Embeddings:** install an embedding model once (`lair pull bge-m3` or `lair pull nomic-embed-text`, or download `bge-m3` in **Settings → General**). Both `/v1/embeddings` and `/api/embed` accept its ID or fall back to the installed embedding model when `model` is omitted.

To drop lair onto Ollama's default port so Ollama-native tools need no URL change, stop Ollama and run:

```bash
lair serve --port 11434
```

---

## Continue

Add lair to `~/.continue/config.yaml`. The OpenAI provider works with `model: auto` and `model@machine` routing; the Ollama provider lets Continue auto-discover models via `/api/tags`.

```yaml
name: Local lair
version: 1.0.0
schema: v1

models:
  # OpenAI-compatible provider: supports `auto` and `model@machine`
  - name: lair (auto)
    provider: openai
    model: auto
    apiBase: http://localhost:8080/v1
    apiKey: local
    roles:
      - chat
      - edit
      - apply

  # Pin a specific model (local or on a Tailscale peer)
  - name: Qwen3 8B (lair)
    provider: openai
    model: Qwen3-8B-Q4_K_M
    apiBase: http://localhost:8080/v1
    apiKey: local
    roles:
      - chat
      - edit

  # Ollama-compatible provider (uses /api/chat and /api/tags)
  - name: lair (Ollama API)
    provider: ollama
    model: AUTODETECT
    apiBase: http://localhost:8080
    roles:
      - chat
      - autocomplete

  # Local embeddings (requires `lair pull bge-m3` or `lair pull nomic-embed-text`)
  - name: bge-m3 (lair)
    provider: openai
    model: bge-m3-Q4_K_M
    apiBase: http://localhost:8080/v1
    apiKey: local
    roles:
      - embed
```

If you set `LAIR_TOKEN`, replace `apiKey: local` with your token (or `${{ secrets.LAIR_TOKEN }}`).

---

## Zed, JetBrains and other ACP editors: `lair acp`

`lair acp` runs lair as the editor's agent over the [Agent Client Protocol](https://agentclientprotocol.com)
on stdin and stdout. This is the whole agent, not only the model: lair's tools, sandbox, approvals, hooks, repo
map and memory. The editor shows answers, thinking and each tool call (edits as diffs) as they happen, and asks
you before anything changes. Each editor thread is a lair conversation working in the editor's project folder,
so it also shows up in `lair app`.

In Zed, open **Agent Settings → External Agents → Add Custom Agent**, or put this in `settings.json`:

```json
{
  "agent_servers": {
    "lair": {
      "type": "custom",
      "command": "lair",
      "args": ["acp"],
      "env": {}
    }
  }
}
```

Choose the model by adding its name to `args` (`["acp", "qwen3"]`, `["acp", "auto"]`,
`["acp", "claude-sonnet-5-5@anthropic"]` for a [cloud provider](providers.md) you added). With no name, lair uses
the first local chat model. The other `lair chat` flags work too, for example `"--sandbox", "strict"` or
`"--verify", "cargo check"`.

Three session modes come with it. Zed shows them in the thread's mode picker, and `default_mode` in the entry
above sets the one a thread starts in:

| Mode | What it does |
| --- | --- |
| `agent` (default) | Uses tools and asks before changing files, running commands or going online: **Allow**, **Allow for this chat** or **Deny**. |
| `auto` | Uses tools without asking. Commands still run in the sandbox, and file tools stay inside the project. |
| `chat` | Answers without tools. |

PreToolUse hooks decide before the editor is asked. A hook that blocks a call blocks it, and a hook that approves
one runs it without a prompt. **Stop** in the editor cancels the turn, along with the command it was running, and
whatever it produced so far is saved.

Other ACP clients start it the same way: the command `lair`, the argument `acp`. That covers JetBrains AI
Assistant's custom agents, Neovim's CodeCompanion and avante.nvim, and Emacs agent-shell.

What it doesn't do yet:

- Load an earlier thread back into the editor (`session/load`). Earlier threads stay in `lair app` and
  `lair chat --resume`.
- Use MCP servers the editor passes in. lair starts the servers in its own `mcp.json`.
- Read unsaved editor buffers. lair's file tools read and write the files on disk, so checkpoints and the
  sandbox still apply. Save before you ask.
- Accept images in prompts.

---

## Zed

Open `~/.config/zed/settings.json` (`zed: open settings`) and configure either the Ollama provider or an OpenAI-compatible provider.

### Using the Ollama provider

```json
{
  "language_models": {
    "ollama": {
      "api_url": "http://localhost:8080",
      "available_models": [
        {
          "name": "auto",
          "display_name": "lair (auto)",
          "max_tokens": 32768,
          "supports_tools": true
        },
        {
          "name": "Qwen3-8B-Q4_K_M",
          "display_name": "Qwen3 8B (lair)",
          "max_tokens": 32768,
          "supports_tools": true,
          "supports_thinking": true
        }
      ]
    }
  }
}
```

### Using the OpenAI-compatible provider

```json
{
  "language_models": {
    "openai_compatible": {
      "lair": {
        "api_url": "http://localhost:8080/v1",
        "available_models": [
          {
            "name": "auto",
            "display_name": "lair (auto)",
            "max_tokens": 32768,
            "capabilities": {
              "tools": true,
              "images": false,
              "parallel_tool_calls": true,
              "prompt_cache_key": false
            }
          }
        ]
      }
    }
  }
}
```

When Zed asks for an API key for the `lair` provider, enter `local` (or your `LAIR_TOKEN`).

---

## Open WebUI

Point Open WebUI at lair through either the OpenAI or Ollama backend (or both).

If Open WebUI runs in Docker while lair runs on the host:

1. Start lair bound to the host interface with a token:

   ```bash
   LAIR_TOKEN=change-me lair serve --host 0.0.0.0 --port 8080
   ```

2. Run Open WebUI with `host.docker.internal`:

   ```bash
   docker run -d -p 3000:8080 \
     --add-host=host.docker.internal:host-gateway \
     -e OPENAI_API_BASE_URL=http://host.docker.internal:8080/v1 \
     -e OPENAI_API_KEY=change-me \
     -e OLLAMA_BASE_URL=http://host.docker.internal:8080 \
     -v open-webui:/app/backend/data \
     --name open-webui \
     ghcr.io/open-webui/open-webui:main
   ```

Or in `compose.yaml`:

```yaml
services:
  open-webui:
    image: ghcr.io/open-webui/open-webui:main
    ports:
      - "3000:8080"
    extra_hosts:
      - "host.docker.internal:host-gateway"
    environment:
      OPENAI_API_BASE_URL: http://host.docker.internal:8080/v1
      OPENAI_API_KEY: change-me
      # Or use the Ollama API instead (avoid setting both if you don't want duplicate model entries):
      # OLLAMA_BASE_URL: http://host.docker.internal:8080
    volumes:
      - open-webui:/app/backend/data

volumes:
  open-webui:
```

> Setting only `OPENAI_API_BASE_URL` (or only `OLLAMA_BASE_URL`) avoids listing every model twice in Open WebUI's model picker. If `LAIR_TOKEN` is set, prefer `OPENAI_API_BASE_URL` with `OPENAI_API_KEY`, as Open WebUI's Ollama client does not send a Bearer token by default.

---

## Claude Code

lair speaks Anthropic's `/v1/messages` and `/v1/messages/count_tokens` directly. Start lair with at least 32k context on a GPU, then point Claude Code at it:

```bash
lair serve --ctx 32768
```

```bash
ANTHROPIC_BASE_URL=http://localhost:8080 \
ANTHROPIC_API_KEY=local \
ANTHROPIC_MODEL=Qwen3-8B-Q4_K_M \
claude
```

Leave `ANTHROPIC_MODEL` unset (or set to any `claude-*` name) to let lair's `auto` picker choose the model per request. For recommended models, tool-calling behavior, and troubleshooting, see [docs/claude-code.md](claude-code.md).

---

## Aider

Pass lair's OpenAI endpoint on the command line:

```bash
OPENAI_API_KEY=local aider \
  --openai-api-base http://localhost:8080/v1 \
  --model openai/Qwen3-8B-Q4_K_M
```

Or save it in `~/.aider.conf.yml`:

```yaml
openai-api-base: http://localhost:8080/v1
openai-api-key: local
model: openai/auto
```

To use the Ollama API instead:

```bash
OLLAMA_API_BASE=http://localhost:8080 aider --model ollama_chat/Qwen3-8B-Q4_K_M
```

---

## Cline / Roo Code

In VS Code, open Cline or Roo Code settings and select **OpenAI Compatible**:

- **Base URL:** `http://localhost:8080/v1`
- **API Key:** `local` (or your `LAIR_TOKEN`)
- **Model ID:** `auto`, a local model ID (e.g. `Qwen3-8B-Q4_K_M`), or `model@machine`

Or select **Ollama** and set **Base URL** to `http://localhost:8080` so the extension lists installed models from `/api/tags`.

For VS Code `settings.json` (Cline):

```json
{
  "cline.apiProvider": "openai",
  "cline.openAiBaseUrl": "http://localhost:8080/v1",
  "cline.openAiModelId": "auto"
}
```

Cline and Roo Code send large system prompts with tool definitions; start lair with `--ctx 32768` if your model's automatic fit chose a smaller context.

---

## SDKs

### Python (`openai`)

```python
from openai import OpenAI

client = OpenAI(base_url="http://localhost:8080/v1", api_key="local")

# Chat completion (streaming, with `auto` or a specific model / `model@machine`)
stream = client.chat.completions.create(
    model="auto",
    messages=[{"role": "user", "content": "Is 221 prime?"}],
    stream=True,
    stream_options={"include_usage": True},
)
for chunk in stream:
    if chunk.choices and chunk.choices[0].delta.content:
        print(chunk.choices[0].delta.content, end="", flush=True)

# Local embeddings (after `lair pull bge-m3`)
emb = client.embeddings.create(
    model="bge-m3-Q4_K_M",
    input=["local inference", "GGUF quantization"],
)
print(len(emb.data[0].embedding))
```

### TypeScript / JavaScript (Vercel AI SDK)

```ts
import { createOpenAICompatible } from "@ai-sdk/openai-compatible";
import { streamText, embed } from "ai";

const lair = createOpenAICompatible({
  name: "lair",
  baseURL: "http://localhost:8080/v1",
  apiKey: process.env.LAIR_TOKEN ?? "local",
});

const result = streamText({
  model: lair("auto"),
  prompt: "Explain mixture-of-experts inference speed in three sentences.",
});

for await (const delta of result.textStream) {
  process.stdout.write(delta);
}

const { embedding } = await embed({
  model: lair.textEmbeddingModel("bge-m3-Q4_K_M"),
  value: "local inference",
});
console.log(embedding.length);
```

---

## Upstream Ecosystem PR Guide

If you want to help get lair documented as a local provider in upstream tools, keep PRs small, docs-only, and consistent with each project's style.

### Continue (`continuedev/continue`)

- **Where:** `docs/customize/model-providers/more/` (or the local OpenAI-compatible providers list).
- **What to propose:** A short provider page showing `provider: openai` with `apiBase: http://localhost:8080/v1`, `model: auto` (plus `model@machine` for Tailscale peers), and the `provider: ollama` autodetect snippet from above.
- **Keep it honest:** Note that lair runs any local GGUF via `llama.cpp`, requires no account or telemetry, and supports `/v1/embeddings` when an embedding GGUF is installed.

### Zed (`zed-industries/zed`)

- **Where:** `docs/src/ai/llm-providers.md` under OpenAI-compatible or Ollama-compatible local servers.
- **What to propose:** A concise subsection showing both the `ollama.api_url` (`http://localhost:8080`) and `openai_compatible` (`http://localhost:8080/v1`) snippets, noting `supports_tools: true` and `supports_thinking: true` for reasoning models.

### Open WebUI (`open-webui/docs`)

- **Where:** Local model server guides under `docs/getting-started/quick-start/starting-with-ollama.md` or the OpenAI-compatible servers section.
- **What to propose:** The `OPENAI_API_BASE_URL=http://host.docker.internal:8080/v1` and `OLLAMA_BASE_URL=http://host.docker.internal:8080` Docker examples, including the note on binding with `--host 0.0.0.0` and `LAIR_TOKEN` when Open WebUI runs inside a container.
