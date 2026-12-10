# Voice chat: implementation plan

Status: **phases 0–5 built** (see [voice.md](voice.md) for what it does). Target: v1.1.

What changed from this plan while building it:
- **TTS model:** ggml-org publishes Qwen3-TTS only as the 1.7B Base GGUF; there is no 0.6B GGUF there. The Phase 0 measurement (1.7B Q4_K_M, 6-core CPU, no GPU): first audio ~2.9 s after the request, ~2.8 s of compute per second of speech. That misses the CPU target, so per the Phase 0 exit the app speaks with the system's local voices on CPU-only machines and with the model on GPU machines. STT met its target: 0.9 s warm for a 2.5 s clip (RTF ~0.36 including prompt), pt and en both transcribed exactly.
- **Engine layout:** the engine-bound code is `src/engine/speech.rs` (a child module, so it reuses the slot and session internals); the text-side helpers are `src/voice.rs`. TTS runs on `llama-cpp-sys-2` directly (already in the tree) because `llama-cpp-2` exposes no raw context pointers; it keeps one TTS model loaded outside the engine slots, freed after 5 idle minutes (no `pin` flag was needed).
- **Speech models are a `speech` kind** (`stt`/`tts`) on the model entry, from the projector's capabilities (`mtmd_get_cap_from_file`: audio and no vision) or the `qwen3tts`/`pockettts` architecture, instead of `meta.audio_in`.
- **The `language X<asr_text>` prefix** is stripped in code; when a language is given, lair writes the prefix itself so the model doesn't detect it.
- **VAD:** a loudness endpointer with an adaptive noise floor (the plan's fallback), not Silero: no 12 MB of wasm and model in `web/dist`.
- **Settings:** voice preferences (who speaks, auto-send, voice approvals) are per browser in `storage.ts`, not in `Config`; the TTS language follows the app's language.
- **Not done:** trimming an interrupted reply to what was heard, showing the Orb inside an active conversation (it is fed mic and playback levels on the empty screen), Smart Turn, and Phase 6.

Goal: talk to lair out loud with **any downloaded chat model**, have it **hear accurately** (Portuguese and English first), answer by voice, and **run agent tasks** (tools, approvals) by voice. Fully offline after the speech models are downloaded, with zero telemetry and the single binary unchanged.

## Decision: a cascade on the ggml stack lair already ships

```
mic ─► browser capture (AEC, 16 kHz f32) ─► VAD / push-to-talk
        ─► POST /lair/v1/audio/transcriptions ─► speech model via mtmd (STT)
        ─► transcript ─► existing turn pipeline (any chat model, local or tailnet, agent mode)
        ─► answer deltas ─► sentence chunker ─► POST /lair/v1/audio/speech (TTS via mtmd)
        ─► playback queue ─► speaker          (barge-in aborts both ends)
```

The voice layer only produces and consumes **text**, so it works with every chat model lair can run: local GGUFs, Ollama blobs, `model@machine` peers and `auto`. No model has to understand audio.

STT and TTS run in-process through **libmtmd**, which lair already links (`llama-cpp-2` with the `mtmd` feature). The `llama.cpp` vendored by `llama-cpp-sys-2 0.1.161` already contains:

| Need | What's in the vendored llama.cpp | Rust access today |
|---|---|---|
| Audio in | projectors `qwen3a` (Qwen3-ASR), `parakeet`, `voxtral`, `ultravox`, `gemma4a`, `granite-speech`, `mimo-audio` (`tools/mtmd/models/`) | `MtmdBitmap::from_audio_data(&[f32])`, `from_file` (wav/mp3/flac via miniaudio), `MtmdContext::support_audio()`, `get_audio_sample_rate()` |
| Audio out | `qwen3tts-gen`, `pockettts-gen` + speaker encoders, `mtmd_helper_gen_audio_*` (`tools/mtmd/mtmd-helper.h:199-260`) | raw FFI only: the bindings exist in `llama-cpp-sys-2` (`allowlist_item("mtmd_.*")`), but `llama-cpp-2` has no safe wrapper |

**Rejected:**
- **whisper-rs:** it vendors and statically links a second ggml. That causes duplicate `ggml_*` symbols next to `llama-cpp-sys-2` (known, unresolved), and fixing it means shared libraries, which breaks the single-binary install. A whisper sidecar process stays a fallback only.
- **sherpa-onnx / ONNX Runtime on the server:** it adds a prebuilt native runtime to every release artifact for something ggml already does.
- **Piper, and Kokoro for Portuguese:** both need espeak-ng (GPL-3), and lair is MIT.
- **Web Speech `SpeechRecognition`:** Chrome sends audio to Google by default, which breaks zero telemetry.
- **Web Speech `speechSynthesis`:** allowed **only** as a TTS fallback, limited to voices with `localService === true`.

## Models

| Role | Default | Bigger/better | Small machines | License |
|---|---|---|---|---|
| STT | Qwen3-ASR-0.6B (`ggml-org/Qwen3-ASR-0.6B-GGUF`, Q8_0 ≈ 805 MB, 52 languages incl. pt) | Qwen3-ASR-1.7B (multilingual CV WER 9.18 vs 10.77 for whisper-large-v3) | the same 0.6B at Q4 | Apache-2.0 |
| STT alt | Parakeet-TDT-0.6B-v3 (`parakeet` projector; pt FLEURS WER 4.76, but trained on European Portuguese) | — | — | CC-BY-4.0 |
| TTS | Qwen3-TTS 0.6B (10 languages incl. pt, no espeak) | Qwen3-TTS 1.7B | browser `speechSynthesis` (local voices) | Apache-2.0 |
| TTS alt | Pocket-TTS (English) | — | — | check in the spike |

The defaults are picked the same way as the first-run model: hardware-aware, through `hub` and `hw`. Machines with less than about 8 GB free get the small STT model and the browser TTS fallback.

## Phases

Each phase ships on its own and leaves lair working.

### Phase 0: spike (go/no-go, ~2 days)

1. `#[ignore]` engine tests behind `LAIR_TEST_ASR_MODEL` / `LAIR_TEST_TTS_MODEL`, following the existing `LAIR_TEST_MODEL` pattern (`src/engine/mod.rs` `test_engine`):
   - transcribe a pt and an en wav fixture with Qwen3-ASR through `MtmdBitmap::from_audio_data`;
   - synthesize one sentence with Qwen3-TTS through the raw `mtmd_helper_gen_audio_*` FFI.
2. Measure the real-time factor on a CPU-only laptop, Vulkan and Metal. Thresholds: STT RTF < 0.3; TTS first audio < 600 ms after the first sentence.
3. Check the `language X<asr_text>` prefix bug. The upstream fix (llama.cpp PR #32571) postdates 0.1.161, so strip the prefix in code until the crate catches up.
4. Decide the TTS voice: CustomVoice presets vs the Base model with a bundled reference clip.

**Exit:** if TTS misses the speed target on CPU, Phase 3 ships the browser `speechSynthesis` fallback as the default on CPU-only machines and mtmd TTS on GPU machines. STT is not blocked either way.

### Phase 1: speech-to-text on the server

- **`src/voice/mod.rs` + `src/voice/stt.rs`:** a `transcribe(pcm: &[f32], lang: Option<&str>, hint: &str) -> String` function on `Engine`. It reuses the mtmd path the vision code already uses (`src/engine/mod.rs:492-516`: tokenize → `eval_chunks` from an empty KV cache), with a fixed ASR prompt and greedy sampling.
- **Catalog:** `probe` (`src/engine/mod.rs:727-738`) gains a capability flag, `meta.audio_in`, read from the mmproj (`support_audio()`). `Models::transcriber()` mirrors `Models::embedder()` (`src/models.rs:266`), so the speech model is found by capability, not by name. Speech-only models are hidden from the chat model picker.
- **Residency:** today a `Slot` with `keep: None` is evictable (`src/engine/mod.rs:157-178`). Add `pin: bool` so that, while voice mode is open, the speech models are never the LRU victim. A pinned slot still counts toward the memory fit.
- **Routes** (`src/server/native.rs`, plus OpenAI compatibility in `src/server/openai.rs`):
  - `POST /lair/v1/audio/transcriptions`: raw `audio/pcm;rate=16000` f32 body, or multipart wav/webm. Returns `{text, lang, ms}`.
  - `POST /v1/audio/transcriptions`: the OpenAI-shaped equivalent, which makes lair a drop-in local Whisper API for other tools.
- **Accuracy levers**, in order of payoff:
  1. Pass the UI language as the language hint (pt-BR / en). Wrong-language decoding is the most common ASR failure.
  2. Put a short context hint in the ASR prompt: installed model names, workspace file names under `@`, and the last assistant sentence. This fixes proper nouns and code identifiers such as `cargo`, `README` and `qwen3`.
  3. Offer the 1.7B model in Settings when it fits the hardware.
  4. Never cut speech mid-word: capture 300 ms of pre-roll before VAD onset (see Phase 4).
- **Downloads:** Qwen3-ASR is a GGUF plus an mmproj, which is exactly what `hub::Plan::new` (`src/hub.rs:422`) already queues. No `.bin`/ONNX relaxation is needed. `GET /lair/v1/voice` returns `suggested{stt,tts}` the way `/lair/v1/memory` suggests bge-m3.
- **Tests:** the prefix strip, the hint builder and the wav/pcm body parsing are unit tests. The routes go in `src/server/tests.rs` with a stub transcriber.

### Phase 2: push-to-talk in the web UI

- **Capture:** `web/src/voice/capture.ts`. `getUserMedia({audio:{echoCancellation:true, noiseSuppression:true, autoGainControl:true}})`, then an `AudioWorklet` that downmixes and resamples to 16 kHz mono f32. Hold Space or the mic button to talk.
- **Mic button:** in the `Composer.tsx` `.tools` row next to attach (`:277-287`). The transcript lands in the composer for review and is sent on release. Auto-send is a setting.
- **Secure context:** `getUserMedia` needs one. `localhost` works. For tailnet access, document `tailscale serve --https`, and show a clear message instead of a dead button.
- **Tests:** pure helpers (resampler, f32 → bytes) under `bun test`. No DOM.

### Phase 3: spoken answers

- **`src/voice/tts.rs`:** a small safe wrapper over `mtmd_helper_gen_audio_{init,set_input,step_prompt,step_gen,get_output,free}`. It returns PCM frames as they are generated. Mark every `unsafe` block with the invariant it relies on.
- **Routes:**
  - `POST /lair/v1/audio/speech` `{text, voice, lang}` streams `audio/pcm` chunks.
  - `POST /v1/audio/speech` is the OpenAI-compatible equivalent.
- **Web:**
  - `web/src/voice/speak.ts`: a **sentence chunker** (pure, tested). It buffers `answer` deltas until `[.!?…:]` plus whitespace, or about 160 characters. It drops code blocks, tables and URLs ("code on screen") and strips Markdown.
  - The first chunk goes to TTS while the model is still generating. Chunks play gaplessly through one `AudioContext`.
  - The fallback is `speechSynthesis` with local voices only.
- **Voice style:** while voice mode is on, the turn gets a voice system addendum through the existing `turn::Input.system` (`src/turn.rs:24-38`): "answer in short spoken sentences, no Markdown, put code and long output on screen". Any model follows this, because it is plain text.

### Phase 4: hands-free conversation and barge-in

- **Voice mode toggle:** a chip next to the Agent toggle in `Chat.tsx:309-318`. It is per conversation and remembered through `storage.ts` (new `Key` `"voice"`).
- **VAD:** Silero via `@ricky0123/vad-web` (onnxruntime-web). Its assets (~10 MB wasm + 2 MB model) are **bundled into `web/dist`** with `baseAssetPath` / `onnxWASMBasePath`, never loaded from a CDN. Confirm the license before adding it.
  - End of turn: about 500 ms of silence, adaptive. Optional later: Smart Turn v3 (BSD-2, 8 MB, pt supported) to avoid cutting people off mid-thought.
  - Fallback without the wasm: an RMS + silence endpointer.
- **Barge-in:**
  - VAD onset while TTS is playing stops playback, calls the existing `abort.current?.abort()` (`Chat.tsx:186,306`) and cancels pending TTS requests.
  - The assistant message is trimmed to the text actually spoken, so history matches what the user heard. The server already keeps partial output on abort.
  - Raise the VAD threshold while playing, to tolerate imperfect AEC.
- **Orb:**
  - The `OrbSignal` ref (`Orb.tsx:182`) is fed mic RMS into `listen` and playback RMS into `pulse`. No shader changes are needed for v1.
  - The Orb is shown in the active conversation while voice mode is on, not only on the empty screen.
- **State machine:** `idle → listening → transcribing → thinking → speaking → listening`, with `awaiting-approval` as a branch. It is a pure reducer in `web/src/voice/loop.ts`, unit-tested.

### Phase 5: running tasks by voice

- **Agent mode:** voice turns use the same agent loop and tools (`src/agent/tools.rs`). There is no separate voice agent.
- **Tool calls are narrated:** when `tool_call` arrives, speak its `label`/`subject` ("reading `src/main.rs`", "running `cargo test`"). The full card stays on screen.
- **Voice approvals:**
  - When `needs_approval`, TTS asks "Run `cargo test`? Say yes, no, or always".
  - The transcript goes through `parseDecision(text, lang)` (pure, tested; sim/não/sempre/yes/no/always and common variants) to `api.approve(id, {allow, always})` (`POST /lair/v1/approvals/{id}`, `src/agent/mod.rs:314-345`).
  - **Safety rules:**
    - An ambiguous answer is re-asked once, then left to the on-screen card. Silence never approves.
    - `delete_file`, `run_command` outside the sandbox, and MCP tools require an explicit "yes". "Always" is refused by voice for them, so it can only be granted with a click.
    - Voice approval is a setting, **off by default**.
- **Long results:** speak a one-line summary and leave details on screen. This uses the voice system addendum, with no extra model call.

### Phase 6 (later, not v1.1)

- **Speech-native shortcut:** when the chosen chat model itself has audio input (Gemma 4 E2B/E4B, Qwen3-Omni, Voxtral), send audio straight to it and skip STT. It is faster, but the cascade remains the default because it works with any model.
- **STT/TTS on a tailnet peer:** a phone or laptop with a weak CPU borrows the desktop GPU, following the `Models::generate` peer routing.
- **Terminal voice:** `lair chat` push-to-talk would need `cpal`, a new native dependency. Revisit when someone asks.
- **Custom voices:** a reference clip for Qwen3-TTS Base.

## Settings → Voice

The server-side fields live in `Config` (`GET/PATCH /lair/v1/settings`):

| Setting | Values |
|---|---|
| STT model | default: auto |
| TTS engine | `mtmd` or `browser` |
| Voice | |
| Language | default: UI language |
| Voice approvals | off by default |

Per-browser preferences live in `storage.ts`: push-to-talk vs hands-free, auto-send, and mic device.

The panel also has:
- a "Download speech models" button, wired like the bge-m3 button;
- a mic test showing a live level meter and the transcript.

## Privacy and security

- Audio never leaves the machine. It is not written to disk by default and not stored in the conversation; only the transcript is stored, like typed text. If a future feature needs to keep recordings, it must be an explicit opt-in.
- The audio routes use the same `LAIR_TOKEN` auth as the rest of `/lair/v1`, and the same 16 MB body cap as attachments (`src/attach.rs:30`), which is about 4 min of 16 kHz f32.
- Voice approvals follow the safety rules in Phase 5. A misheard "yes" can never authorize a destructive tool on its own.

## Risks

| Risk | Mitigation |
|---|---|
| mtmd TTS is marked EXPERIMENTAL and its API may change across crate bumps | Keep it isolated in `src/voice/tts.rs` behind one function; the browser fallback always works |
| TTS too slow on CPU-only machines | Phase 0 measures it; the browser fallback becomes the default on CPU-only machines |
| pt-BR accuracy of quantized ASR is unverified | Phase 0 fixtures in pt and en; offer the 1.7B model; use the context hints |
| Speech models squeeze RAM/VRAM next to the chat model | Hardware-aware defaults, pinned slots counted in the fit, small-machine fallback |
| No HTTPS on tailnet, so no mic | `tailscale serve --https` guide and a clear in-UI message |
| Echo makes the assistant interrupt itself | Browser AEC, a raised VAD threshold while speaking, and headphones advice |

## Definition of done (v1.1)

- With any installed chat model, hands-free voice conversation works in pt-BR and en on a CPU-only laptop and on a GPU desktop.
- Latency from the end of speech to the first audio is under 1.5 s on a GPU machine.
- Agent tasks can be started and approved by voice within the safety rules.
- OpenAI-compatible `/v1/audio/transcriptions` and `/v1/audio/speech` exist.
- New logic has unit tests, and real-model tests are `#[ignore]`.
- README, ROADMAP and CHANGELOG are updated.
