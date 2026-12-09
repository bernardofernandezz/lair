# Reproducible Benchmarks

`lair bench` measures real inference throughput on your own machine, calibrates `lair`'s speed estimates for other models, and can benchmark `lair` side-by-side against a local Ollama server on the exact same GGUF weights.

## Methodology

Every comparison is designed so differences reflect runtime configuration and overhead rather than mismatched weights or sampling noise:

1. **Same GGUF file on disk.** `lair` reads Ollama's local store (`~/.ollama/models` or `OLLAMA_MODELS`) directly with no second copy. Naming an Ollama model such as `qwen3:8b` runs both runtimes on the exact same quantized blob.
2. **Deterministic decoding.** Both `lair` and Ollama run the same fixed prompt (`Write a long, detailed essay about the history of computing.`), `temperature = 0.0` (greedy sampling), `reasoning = none` on `lair`, and identical `max_tokens` / `num_predict`.
3. **Warmup + median of 3 runs.** Run 1 captures cold model load (`Load (s)`) when the model is not yet resident; runs 2 and 3 measure warm steady-state throughput. Reported `Prompt (tok/s)` and `Gen (tok/s)` are the **median** across runs so OS page-cache jitter, GPU boost ramp-up, and background spikes do not skew the result.
   - To compare cold load fairly on both sides, unload the model from Ollama first (`ollama stop <model>` or `UNLOAD=1` in `scripts/bench-vs-ollama.sh`).
   - To isolate pure runtime overhead instead of out-of-the-box defaults, lock both runtimes to the same context size (`--ctx`) and GPU layer count (`--gpu-layers`).

## Commands

### Calibrate local speed estimates

```bash
lair bench
lair bench qwen3:8b
```

Measures the model as `lair` fits it (and again on CPU alone when a GPU participated) and saves the result to `lair.db` so `lair` can estimate tokens/s for models before you download them.

### Compare against Ollama

```bash
lair bench qwen3:8b \
  --runs 3 \
  --tokens 128 \
  --compare-ollama http://127.0.0.1:11434
```

If the model has a different name in Ollama than in `lair`, pass `--ollama-model <name>`.

### Machine-readable JSON output

```bash
lair bench qwen3:8b \
  --runs 3 \
  --tokens 128 \
  --compare-ollama http://127.0.0.1:11434 \
  --json > bench.json
```

Emits detected hardware (`cpu`, `cores`, `ram`, `gpus`, `vram`, `backend`), prompt/token settings, every individual run (`load_ms`, `prompt_tps`, `gen_tps`, `ttft_ms`, `prompt_tokens`, `completion_tokens`), and the computed medians.

### One-command Markdown report

```bash
./scripts/bench-vs-ollama.sh qwen3:8b
# Optional overrides:
RUNS=3 TOKENS=128 UNLOAD=1 OLLAMA_URL=http://127.0.0.1:11434 ./scripts/bench-vs-ollama.sh qwen3:8b
```

Prints hardware details, `lair` and Ollama versions, benchmark settings, and the Markdown comparison table ready to paste into an issue or pull request.

### Illustrative output format

> **Note:** The table below uses placeholders only to show the column layout—no numbers are published until measured on real hardware with the commands above.

```markdown
| Model | Backend/Config | Load (s) | Prompt (tok/s) | Gen (tok/s) | Speedup |
| --- | --- | ---: | ---: | ---: | ---: |
| <model> | lair · <backend> (<gpu>/<total> GPU, ctx <n>) | <load> | <prompt> | <gen> | <ratio>× |
| <model> | ollama (http://127.0.0.1:11434) | <load> | <prompt> | <gen> | 1.00× |
```

## Why `lair` can beat out-of-the-box defaults

Both `lair` and Ollama wrap `llama.cpp`, so on identical weights, identical context, and identical GPU offload, steady-state decode speed should stay close. Where `lair` often pulls ahead in practice is **how models are fitted and scheduled by default**:

- **Per-model GPU-layer & context fitting (`8k–32k`).** When loading a model, `lair` reads live free VRAM (leaving a 1 GiB headroom margin for the desktop and driver) and fits GPU layers together with a context window between `8,192` and `32,768` tokens—avoiding unnecessary CPU spill or cramped default contexts.
- **MoE active-expert speed estimation.** `lair` inspects GGUF metadata (`read_per_token`) so Mixture-of-Experts models like `Qwen3-30B-A3B` are priced by their active weights per token rather than total file size, giving accurate pre-download speed estimates and smarter `model: "auto"` routing across local and Tailscale nodes.
- **Prefix KV-cache reuse across turns.** Each loaded model keeps its KV-cache token sequence in memory and reuses the longest matching prefix (`Session::reuse`), skipping redundant prompt evaluation during multi-turn chat and agent tool loops.
- **Direct in-process `llama.cpp`.** `lair` links `llama.cpp` directly into a single Rust binary without an extra client-to-runner hop on local runs.

## Community Results

No results have been added yet. Run `./scripts/bench-vs-ollama.sh <model>` on your hardware and open a pull request to append a verified row below.

| Date | Hardware (GPU / CPU / RAM) | OS & Backend | Model | lair (Load / Prompt / Gen) | Ollama (Load / Prompt / Gen) | Speedup | Notes |
| --- | --- | --- | --- | --- | --- | ---: | --- |
| *(pending community measurements)* | | | | | | | |

## TUI

`scripts/tui-bench.py <lair binary>` (Python stdlib, Linux) starts `lair --data <tmp> tui -m ~/.local/share/lair/models --gpu-layers 0` in a 120×40 `xterm-256color` pseudo-terminal and measures time to the first frame, key press to the end of the frame that shows it (50 keys), CPU over 3 s of idle once the model has warmed up, and resident memory (`VmRSS`).

Release build, 2026-12-07, i7-12700T (20 threads), 15 GB RAM, WSL2 (Linux 6.18), Qwen2.5-Coder-7B Q4_K_M on CPU. Median of 3 runs; the machine was compiling other work at the time, which accounts for the outliers in brackets.

| First frame | Key → frame (median / p95) | Idle CPU | Frames drawn while idle | RSS at first frame | RSS idle, model loaded |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 286 ms (190–2542) | 0.4 ms / 1.6 ms (p95 up to 140) | 0.0 % | 0 | 56 MB | 3.3–7.1 GB (the mapped model; varies with the page cache) |

The idle TUI redraws nothing and uses no measurable CPU: it only wakes for input, turn events, or while a spinner or toast is on screen.

## Agent

`scripts/agent-bench.py <lair binary> <model> [task ...] [--runs N] [--json out.json]` runs real agent tasks with `lair chat -p` in fresh temporary folders and checks the result itself (it never trusts the agent's word): **express** (build a Node/Express API, install it, start it; the bench curls both endpoints), **debug** (fix a Python project with five bugs without touching its tests), **wordfreq** (write a CLI and its unit tests from nothing; the bench runs the tool on its own sample and runs the tests). With `LAIR_TRACE=1` lair prints one JSON line per generation, tool call and engine pass, which the bench sums into time reading prompts, generating and running tools, thinking vs answer size, tokens, KV-cache reuse and speculative guesses kept.

2026-12-09, RTX 3050 8 GB, Qwen3-8B Q4_K_M, the same three tasks before and after the speed work. Single runs vary a lot (the same task can take 2–4× longer when the model takes a wrong turn), so these are several passes each.

| | Tasks held | Wall per pass | Thinking per pass | express (median) | wordfreq (median) | debug (median) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Before (3 passes) | 8/9 | 1337 s | 175k chars | 143 s | 315 s | 644 s |
| After (2 passes) | 5/6 | 1127 s | 129k chars | 116 s | 157 s | 854 s (1 of 2 held) |

After: 86% of prompt tokens come from the KV cache, time to first token after the first step is 60–130 ms, generation runs at 32 tok/s, and speculation keeps 53% of its guessed tokens. The failed debug run ended with lair's own note that the project's tests still fail, not with a claim that they pass.

What these numbers say: the time goes into generating tokens (95%), and most generated text is thinking. Cutting thinking where a step is routine and copying text the model repeats (speculation) make the routine tasks about 1.2–2× faster; a hard debugging task is bounded by how many attempts the model needs, which speed work doesn't change.
