# Voice

Talk to lair in the desktop app (`lair app`) with any chat model you have: local GGUFs, Ollama models, a model on a tailnet peer, or `auto`. Speech becomes text, and text becomes speech, on this machine, through llama.cpp's multimodal library (libmtmd) that lair already links. Audio is never written to disk, stored with the conversation or sent anywhere; only the transcript is kept, like typed text.

## Get the speech models

Open **Settings → General → Voice** and click **Download speech models**, or click the microphone once and take the offer. Two models are fetched, each a GGUF plus its audio projector:

| Role | Model | Size | Languages |
|---|---|---|---|
| Speech to text | [Qwen3-ASR 0.6B](https://huggingface.co/ggml-org/Qwen3-ASR-0.6B-GGUF) (Q8_0) | ~1.0 GB | 30, Portuguese and English included |
| Text to speech | [Qwen3-TTS 1.7B Base](https://huggingface.co/ggml-org/Qwen3-TTS-12Hz-1.7B-Base-GGUF) (Q4_K_M) | ~1.5 GB | en, pt, es, fr, de, it, zh, ja, ko, ru |

Both are Apache-2.0. Any GGUF whose projector hears and doesn't see can transcribe (Voxtral, Ultravox and others llama.cpp supports); any `qwen3tts` or `pockettts` GGUF speaks. If several are installed, a model made to transcribe (Qwen3-ASR) goes first, then the biggest. Those, and the ones that speak, are left out of the chat model picker, `auto` and `/escalate`; a chat model that also hears stays in them.

## Push-to-talk

Click the microphone button next to the composer, talk, click again. Or hold **Space** while no text field or button has focus. The transcript lands in the composer, after anything you already typed, for you to check; turn on **Send push-to-talk messages right away** to skip that.

## Voice mode

The waveform button turns on hands-free conversation:

- lair listens, and a pause of about 0.7 s ends what you said. 300 ms from before you started is kept, so the first word isn't cut.
- The reply is spoken sentence by sentence while the model is still writing. Code blocks, tables and links stay on screen and are not read aloud; turns ask the model for short spoken sentences.
- **Talk over it to interrupt.** Playback stops and the turn is cancelled (what was generated so far is kept, as with the stop button). While lair speaks, it takes louder sound to count as you, so its own voice leaking past echo cancellation doesn't interrupt it; headphones help.
- In Code mode, tool calls are narrated ("Read src/main.rs").

The language you are expected to speak, and the one lair answers in, is the app's language.

### Who speaks the answers

**Speak answers with** in Settings → Voice:

- **Auto** (default): the TTS model when the machine has a GPU, else the system's voices. On a CPU, Qwen3-TTS 1.7B is slower than speech (measured on a 6-core laptop CPU: about 2.8 s to make 1 s of audio, first sound after ~3 s), so a conversation would stall. When the GPU has no room left beside the chat model, the TTS model runs on the CPU; if it can't speak at all, the system's voices do.
- **The speech model**: always the TTS model.
- **The system's local voices**: the OS's built-in voices, only those that run on this machine (`localService`). Network voices would send the text away and are never used.

## Approvals by voice

Off by default. Turn on **Approve tool calls by voice** and, when the agent asks, lair says what it wants to do and listens for *yes*, *no* or *always* (also *sim/não/sempre*, *sí/siempre*, *oui/non/toujours* and the other app languages).

- Only an answer that says yes and nothing else approves ("Yes, please", "Ok, go ahead"). A refusal ("Do not run it"), a question or a yes among other words never does.
- An unclear answer is asked again once, then left to the card on screen. Silence never approves.
- `delete_file`, `run_command` and MCP tools can be allowed only once by voice; *always* needs a click.
- The card on screen keeps working the whole time.

## Microphone permission

The app asks for the microphone the first time you use it.

- **Linux** (Chromium-family `--app` window): the browser's own prompt. `localhost` counts as a secure page.
- **Windows** (WebView2): WebView2's prompt; the choice is remembered in lair's webview profile.
- **macOS** (WKWebView): macOS asks once for the app that started lair (your terminal when you run `lair app` from one). If you denied it, allow it in **System Settings → Privacy & Security → Microphone**.

The microphone needs a secure page. Opening lair from another machine over plain `http://` (a tailnet address) can't use it; serve it over HTTPS with `tailscale serve --bg 8080` and open the `https://` address it prints.

## API

The same models answer HTTP, with the same token as the rest of the API and a 16 MB body limit (about 4 minutes of 16 kHz audio).

**OpenAI-compatible**, so tools written for Whisper and OpenAI TTS work against lair:

```bash
# speech to text: wav, mp3 or flac; `language` and `prompt` (a hint) are optional
curl localhost:8080/v1/audio/transcriptions -F file=@question.wav -F model=whisper-1 -F language=pt
# {"text":"Pode abrir o arquivo de configuração?"}

# text to speech: wav (default) or pcm (16-bit); `language` is lair's own field
curl localhost:8080/v1/audio/speech -H 'content-type: application/json' \
  -d '{"model":"tts-1","input":"Olá!","language":"pt-BR"}' -o hello.wav
```

`model` may name an installed speech model; any other name (`whisper-1`, `tts-1`) means the installed one. A text may be up to 4096 bytes long; lair speaks it a few sentences at a time.

**lair's own**, used by the app:

| Route | Body | Answer |
|---|---|---|
| `GET /lair/v1/voice` | | `{stt, tts, gpu, suggested}`: the installed speech models and what to download |
| `POST /lair/v1/audio/transcriptions?lang=pt-BR&words=cargo,README&last=…` | `audio/pcm` (16 kHz mono f32 LE) or a wav/mp3/flac file | `{text, lang, ms}` |
| `POST /lair/v1/audio/speech` | `{text, lang}` | `audio/pcm` (mono f32 LE) streamed as it is made, rate in `x-sample-rate` |

`words` and `last` (the assistant's last reply) go into the speech model's context with the installed model names, which fixes names and code identifiers it would otherwise spell by ear. `lang` forces the language instead of detecting it.

## Not yet

- Voice in the terminal (`lair chat`): it needs a native audio library.
- A neural voice-activity detector and end-of-turn model; pauses are found by loudness.
- When you interrupt, the stored reply is what the model generated, which can be more than you heard.
- Speech models on a tailnet peer, and custom voices from a reference clip.
