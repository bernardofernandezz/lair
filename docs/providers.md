# Cloud models, routing, cost and airplane mode

lair runs local GGUF models, and models on your other machines as `model@machine`. You can also bring
your own API key for a cloud provider. This is off until you add one, local stays the default, and
`auto` never picks a cloud model. The meters show every cloud request.

## Providers

| Kind | What it covers | Key from (when Settings holds none, and no other base URL is set) |
|---|---|---|
| `anthropic` | Anthropic's Messages API | `ANTHROPIC_API_KEY` |
| `openai` | Any OpenAI-compatible `/v1`: OpenAI, OpenRouter, Groq, Together, a local vLLM… | `OPENAI_API_KEY`, for OpenAI itself |
| `gemini` | Google's OpenAI-compatible endpoint | `GEMINI_API_KEY` |

To add one, go to **Settings → Models → Cloud models** in the app. Pick the kind, an optional name, base URL
and key, and the model ids. Anthropic offers `claude-opus-5-5`, `claude-sonnet-5-5` and `claude-haiku-5-5`
when you list none. The other kinds need their model ids listed.

The settings API takes the same thing (`PATCH /lair/v1/settings`):

```json
{ "providers": [
  { "kind": "anthropic" },
  { "kind": "openai", "name": "openrouter", "base": "https://openrouter.ai/api/v1",
    "key": "sk-or-…", "models": ["deepseek/deepseek-chat"] }
] }
```

An environment variable only supplies the key for a provider you added. Having `ANTHROPIC_API_KEY` set
turns nothing on. It is also only for that company's own API: a provider with another base URL (Groq, a vLLM
on your network) never gets `OPENAI_API_KEY`, so save its key in Settings, or none if it needs none. Keys are
stored the way the Hugging Face token is: in lair's settings (`lair.db`, readable by your user only), sent only
to that provider's base URL, shown to the app as "saved", and never logged. lair doesn't follow a redirect to
another host, which would take the key and the prompt there; the error says where it points.

A provider's models are named `model@provider` (for example `claude-sonnet-5-5@anthropic`). They show up in the
app's picker under "*provider* · cloud", in the TUI's `/model`, and in the model lists of every API (OpenAI,
Ollama, Anthropic, `/lair/v1`).

Only this machine, and clients that present the server's token (`lair serve --token`), can use them. A tailnet
machine or paired node that lair lets in without the token doesn't see them and gets a 403 when it names one,
so another machine can't spend your key. Neither can a website open in your browser
([security.md](security.md#3-network--authentication-trust-model)). A proxy on this machine, such as `tailscale
serve`, counts as this machine: set a token if others can reach it.

**Agent mode works with them.** lair's tools map to the provider's native tool calling, and calls come back as
lair's own tool steps. Replies stream, and Anthropic models stream their (summarized) thinking. lair
assumes a 128k context for a cloud model, so long chats are trimmed before they get expensive.

A reply that breaks off, that the provider reports as failed, or that it declines to give (a refusal or a
content filter) ends with an error that says so. What arrived until then stays in the chat.

The first request to a provider in a session shows a note in the chat ("first request to api.anthropic.com
this session: the prompt leaves this machine"), and `/privacy` lists each host with the bytes sent and
received.

## Hybrid routing

```json
{ "router": "hybrid", "frontier": "claude-sonnet-5-5@anthropic" }
```

You can also set this under **Settings → Models → Routing**. In agent mode, hard steps go to the
frontier model: the first step, and any step after a failed tool, a failed check or reading code. Routine
steps, which come after a tool worked, stay on the chat's own model. Each switch shows in the chat
(`→ model (hybrid: a hard step)`). Hybrid routing does nothing in chat mode, when the chat's model is the
frontier model, or in airplane mode.

`/escalate` and the app's "Bigger model" button rank a cloud model above every local one, so escalating a
local chat moves it to the cloud. In airplane mode they leave cloud models out.

## Cost

lair counts each model's tokens for the session (since lair started). It prices cloud tokens from a
built-in table (Anthropic's rates; other providers have no built-in price) and shows what the local
tokens would have cost on a reference model. The reference is `claude-sonnet-5-5` unless you set another.

- In the TUI, the status line shows the cloud cost once there is one (or the cloud tokens, when the model has
  no price), and `/cost` breaks it down by model.
- The app's HUD shows the cloud cost; its tooltip compares it with the local tokens.
- `GET /lair/v1/status` returns the numbers under `cost`.

To price other models, or to change a built-in price, set USD per million input and output tokens. The
longest matching prefix of the model id wins:

```json
{ "prices": { "gpt-5": [1.25, 10], "deepseek/": [0.27, 1.1] }, "costReference": "gpt-5" }
```

Tokens read from a provider's prompt cache are priced at 10% of the input rate, or at Anthropic's lower rate for
the models that have one (5% for Claude Opus 5.5 and Sonnet 5.5, 2.5% for Fable 5.1 and 5.2). lair asks Anthropic
to cache the prompt, which is most of an agent turn's input, so the rest of a Claude prompt is priced as written to
the cache: 125% of the input rate. That is slightly high for a prompt too short to be cached. Claude Haiku 5.5 costs
5 times more when the prompt is over 100,000 tokens, and lair counts that too.

## Airplane mode

Airplane mode makes lair refuse every request it would send off the machine. That covers cloud models, the
agent's `web_search` and `fetch_url`, Hugging Face (search, listings, downloads), skill downloads, and `lair
update`. Your own tailnet and LAN machines stay reachable.

There are four ways to turn it on:

- the command line: `lair --offline …` or `LAIR_OFFLINE=1`. This holds until restart, and the app can't
  turn it off.
- the TUI: `/offline` toggles it, or use `/offline on|off`.
- the app: **Settings → Privacy → Airplane mode**.
- the settings API: `{ "offline": true }`.

Airplane mode, the providers and hybrid routing can be changed only from the machine lair runs on.

While it is on, the egress badge reads `✈ offline · …` in both the TUI and the app, and `/privacy` says so.
A refused request fails with "airplane mode is on…" and doesn't count as egress.

**What airplane mode can't block:** these requests come from other programs, not from lair:

- MCP servers (`<data>/mcp.json`) are their own processes, and they reach whatever they reach.
- Commands the agent runs with `run_command` (for example `curl` or `npm install`) can still use the
  network. Set the sandbox to `strict` to cut them off; lair's own egress meter never sees these either way.
