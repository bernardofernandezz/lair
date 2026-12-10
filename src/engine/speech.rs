//! Speech in and out, in-process through libmtmd: no other native library, nothing leaves the machine.
//!
//! **Hearing** is a model (Qwen3-ASR, Voxtral…) with an audio projector, run like a vision model:
//! the audio goes through the projector into an empty context, and the model writes the transcript.
//! It loads into an engine slot like any model, so memory fitting and eviction cover it.
//!
//! **Speaking** is a TTS model (Qwen3-TTS, Pocket-TTS) driven by llama.cpp's audio generation helper,
//! which llama-cpp-2 doesn't wrap, so it runs on the raw bindings: the backbone samples one codec frame
//! at a time, the helper turns frames into PCM. That helper is marked experimental upstream; it stays
//! behind [`Engine::speak`] alone.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaChatMessage;
use llama_cpp_2::mtmd::{MtmdBitmap, MtmdInputText, mtmd_default_marker};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_sys_2 as sys;
use serde::{Deserialize, Serialize};

use super::{Engine, NOT_A_TOKEN, lock, threads};
use crate::voice;

/// What a speech model does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Speech {
    /// Speech to text: made to transcribe, not to chat.
    Stt,
    /// Text to speech.
    Tts,
}

/// GGUF architectures that generate audio instead of text.
pub(super) fn speaks(arch: &str) -> bool {
    matches!(arch, "qwen3tts" | "pockettts")
}

/// The token Qwen3-ASR writes before the words. Only a model made to transcribe has it, which tells it
/// from a chat model that hears too (Ultravox, Qwen2-Audio, Voxtral).
pub(super) const ASR_TAG: &str = "<asr_text>";

/// Whether projector `mmproj` takes audio and nothing else. One that hears and sees (Gemma 4) belongs to
/// a chat model used for its eyes.
pub(super) fn hears(mmproj: &Path) -> bool {
    let Ok(path) = CString::new(mmproj.to_string_lossy().as_bytes()) else { return false };
    // SAFETY: `path` is a NUL-terminated string that outlives the call, which only reads the file's metadata.
    let caps = unsafe { sys::mtmd_get_cap_from_file(path.as_ptr()) };
    caps.inp_audio && !caps.inp_vision
}

/// Audio as a request brings it.
pub enum Audio<'a> {
    /// Mono float samples at the model's rate (16 kHz for every speech projector llama.cpp has).
    Pcm(&'a [f32]),
    /// A wav, mp3 or flac file, decoded and resampled by llama.cpp.
    File(&'a [u8]),
}

/// Tokens a transcript may take: about 15 minutes of fast speech, more than the 16 MB body cap holds.
const MAX_TRANSCRIPT: usize = 4096;
/// What a chat model is told to do with the audio; a model made to transcribe needs no words.
const TRANSCRIBE: &str =
    "\nWrite down what is said, word for word, in the language spoken. Answer with the transcript only.";
/// Codec frames per piece of text at most: a minute at Qwen3-TTS's 12.5 frames a second.
const MAX_FRAMES: usize = 750;
/// Bytes of text spoken in one go, about half of [`MAX_FRAMES`]. Bytes and not characters: a Chinese
/// character takes three bytes, and about as long to say as three letters.
const MAX_SAY: usize = 400;
/// Frames between two chunks of PCM handed out while speaking: about a second of audio.
const FRAMES_PER_CHUNK: usize = 12;
/// The TTS context: a sentence's prompt plus every frame spoken for it.
const TTS_CTX: u32 = 4096;
/// How long the TTS model stays in memory unused: a conversation's pauses, not an evening.
const VOICE_IDLE: Duration = Duration::from_secs(300);

/// The loaded TTS model. Raw llama.cpp handles, freed in reverse order on drop.
struct Voice {
    path: PathBuf,
    model: *mut sys::llama_model,
    ctx: *mut sys::llama_context,
    mtmd: *mut sys::mtmd_context,
    audio: *mut sys::mtmd_helper_gen_audio,
    sampler: *mut sys::llama_sampler,
    rate: u32,
    last_used: Instant,
}

// SAFETY: the handles are only used by whoever holds the `VOICE` lock, one thread at a time; llama.cpp
// objects may move between threads as long as they aren't used from two at once.
unsafe impl Send for Voice {}

impl Drop for Voice {
    fn drop(&mut self) {
        // SAFETY: each handle was created once in `Voice::open`, is non-null or skipped, and is freed once,
        // dependents (helper, sampler, mtmd, context) before the model they borrow.
        unsafe {
            if !self.audio.is_null() {
                sys::mtmd_helper_gen_audio_free(self.audio);
            }
            if !self.sampler.is_null() {
                sys::llama_sampler_free(self.sampler);
            }
            if !self.mtmd.is_null() {
                sys::mtmd_free(self.mtmd);
            }
            if !self.ctx.is_null() {
                sys::llama_free(self.ctx);
            }
            if !self.model.is_null() {
                sys::llama_model_free(self.model);
            }
        }
    }
}

/// The one TTS model in memory, kept between sentences.
// shortcut: it lives outside the engine's slots, so it isn't counted when fitting chat models (~1.5 GB
// for the default); move it into a slot if machines start swapping with voice on.
static VOICE: Mutex<Option<Voice>> = Mutex::new(None);

/// Runs `open` on the GPU when there is one, and on the CPU when that fails: chat models are fitted to
/// leave less free than a TTS model needs, and a slow voice beats none. The chat model can't make room,
/// since it is usually still writing the answer being spoken.
fn gpu_or_cpu<T>(gpu: bool, open: impl Fn(bool) -> Result<T>) -> Result<T> {
    if gpu {
        match open(true) {
            Ok(v) => return Ok(v),
            Err(e) => eprintln!("the speech model doesn't fit on the GPU ({e:#}); using the CPU"),
        }
    }
    open(false)
}

/// `text` in pieces of at most [`MAX_SAY`] bytes, cut after a sentence, else at a space, else anywhere.
/// Together they are `text`.
fn pieces(text: &str) -> Vec<&str> {
    let (mut out, mut rest) = (Vec::new(), text);
    while rest.len() > MAX_SAY {
        let window = &rest[..rest.floor_char_boundary(MAX_SAY)];
        let after = |end: &dyn Fn(char, Option<char>) -> bool| {
            let next = |i: usize| rest[i..].chars().next();
            window.char_indices().map(|(i, c)| (i + c.len_utf8(), c)).filter(|&(i, c)| end(c, next(i))).last()
        };
        // A dot ends a sentence only before a space ("3.5" doesn't); the CJK marks need none.
        let sentence = |c: char, next: Option<char>| {
            matches!(c, '\n' | '。' | '！' | '？') || (".!?…".contains(c) && next.is_some_and(char::is_whitespace))
        };
        let cut = after(&sentence).or_else(|| after(&|c, _| c.is_whitespace())).map_or(window.len(), |(i, _)| i);
        let (piece, tail) = rest.split_at(cut);
        out.push(piece);
        rest = tail;
    }
    out.push(rest);
    out
}

/// `len` bytes at `data` as samples. A model that stops at its first token leaves `data` null, which no
/// slice may be made of.
///
/// # Safety
/// Unless null, `data` points at `len` bytes of aligned floats that stay unchanged while the slice lives.
unsafe fn pcm<'a>(data: *const std::os::raw::c_char, len: usize) -> &'a [f32] {
    if data.is_null() {
        return &[];
    }
    // SAFETY: the caller's promise.
    unsafe { std::slice::from_raw_parts(data.cast::<f32>(), len / 4) }
}

impl Voice {
    fn open(path: &Path, mmproj: &Path, gpu: bool) -> Result<Self> {
        let n_threads = threads(crate::hw::now().cores);
        let cpath = CString::new(path.to_string_lossy().as_bytes())?;
        let cproj = CString::new(mmproj.to_string_lossy().as_bytes())?;
        let mut v = Voice {
            path: path.to_owned(),
            model: null_mut(),
            ctx: null_mut(),
            mtmd: null_mut(),
            audio: null_mut(),
            sampler: null_mut(),
            rate: 0,
            last_used: Instant::now(),
        };
        // SAFETY: the C strings outlive the calls; every returned handle is checked for null before use and
        // stored in `v` at once, so `Drop` frees whatever was created if a later step fails.
        unsafe {
            let mut mp = sys::llama_model_default_params();
            // Without layers there llama.cpp still keeps buffers on the GPU, so it gets an empty device list.
            let mut no_devices = [null_mut()];
            if !gpu {
                mp.devices = no_devices.as_mut_ptr();
            }
            mp.n_gpu_layers = if gpu { 999 } else { 0 };
            v.model = sys::llama_model_load_from_file(cpath.as_ptr(), mp);
            if v.model.is_null() {
                bail!("loading speech model {}", path.display());
            }
            let mut cp = sys::llama_context_default_params();
            cp.n_ctx = TTS_CTX;
            cp.n_batch = 512;
            cp.n_ubatch = 512;
            cp.n_threads = n_threads;
            cp.n_threads_batch = n_threads;
            // The helper reads the backbone's hidden state after every frame.
            cp.embeddings = true;
            v.ctx = sys::llama_init_from_model(v.model, cp);
            if v.ctx.is_null() {
                bail!("making a context for speech model {}", path.display());
            }
            let mut mtp = sys::mtmd_context_params_default();
            mtp.use_gpu = gpu;
            mtp.n_threads = n_threads;
            mtp.print_timings = false;
            v.mtmd = sys::mtmd_init_from_file(cproj.as_ptr(), v.model, mtp);
            if v.mtmd.is_null() {
                bail!("loading speech projector {}", mmproj.display());
            }
            let info = sys::mtmd_gen_audio_get_info(v.mtmd);
            if info.type_ == sys::MTMD_GEN_AUDIO_TYPE_NONE || info.sample_rate <= 0 {
                bail!("{} can't generate audio with this version of llama.cpp", mmproj.display());
            }
            v.rate = info.sample_rate as u32;
            v.audio = sys::mtmd_helper_gen_audio_init(v.ctx, v.mtmd);
            // Qwen3-TTS's own sampling: top-k 50, temperature 0.9, a light repetition penalty.
            let chain = sys::llama_sampler_chain_init(sys::llama_sampler_chain_default_params());
            v.sampler = chain;
            let vocab = sys::llama_model_get_vocab(v.model);
            sys::llama_sampler_chain_add(
                chain,
                sys::llama_sampler_init_penalties(sys::llama_vocab_n_tokens(vocab), 64, 1.05, 0.0, 0.0),
            );
            sys::llama_sampler_chain_add(chain, sys::llama_sampler_init_top_k(50));
            sys::llama_sampler_chain_add(chain, sys::llama_sampler_init_temp(0.9));
            sys::llama_sampler_chain_add(chain, sys::llama_sampler_init_dist(u32::MAX));
        }
        Ok(v)
    }

    /// Speaks `text`, one of [`pieces`], in `lang`, handing out PCM about once a second. `on_pcm` returning
    /// false stops, and so does this.
    fn say(&mut self, text: &str, lang: &str, on_pcm: &mut dyn FnMut(&[f32]) -> bool) -> Result<bool> {
        let lang = CString::new(lang)?;
        // SAFETY: the handles are live (owned by `self`, which the caller holds locked); `text` and `lang`
        // outlive every helper call that reads them (set_input copies the prompt into embeddings); the PCM
        // pointer from get_output is read before the next helper call, which may move it.
        unsafe {
            sys::llama_memory_clear(sys::llama_get_memory(self.ctx), true);
            sys::llama_sampler_reset(self.sampler);
            let inp = sys::mtmd_helper_gen_audio_inp {
                seq_id: 0,
                prompt: text.as_ptr().cast(),
                prompt_len: text.len(),
                speaker_ref: null_mut(),
                lang: lang.as_ptr(),
                top_k: 0,
                top_p: 0.0,
                seed: u32::MAX,
                out_type: sys::MTMD_HELPER_GEN_AUDIO_OUTTYPE_PCM,
            };
            if sys::mtmd_helper_gen_audio_set_input(self.audio, &inp) != 0 {
                bail!("the speech model can't read this text");
            }
            loop {
                match sys::mtmd_helper_gen_audio_step_prompt(self.audio, sys::llama_n_batch(self.ctx) as i32) {
                    0 => break,
                    n if n < 0 => bail!("the speech model failed on the text"),
                    _ => {}
                }
            }
            let mut sent = 0usize;
            let mut flush = |audio: *mut sys::mtmd_helper_gen_audio| -> Result<bool> {
                let (mut rate, mut data, mut len, mut n) = (0i32, null::<std::os::raw::c_char>(), 0usize, 0i64);
                if sys::mtmd_helper_gen_audio_get_output(audio, &mut rate, &mut data, &mut len, &mut n) != 0 {
                    bail!("the speech model failed to make audio");
                }
                let all = pcm(data, len);
                let fresh = &all[sent.min(all.len())..];
                sent = all.len();
                Ok(fresh.is_empty() || on_pcm(fresh))
            };
            let mut token = sys::llama_sampler_sample(self.sampler, self.ctx, -1);
            let mut h: *const f32 = sys::llama_get_embeddings_ith(self.ctx, -1);
            let mut finished = false;
            for frame in 1..=MAX_FRAMES {
                let (mut next, mut stop) = (null::<f32>(), false);
                if sys::mtmd_helper_gen_audio_step_gen(self.audio, token, h, &mut next, &mut stop) != 0 {
                    bail!("the speech model failed at frame {frame}");
                }
                if stop || next.is_null() {
                    finished = true;
                    break;
                }
                h = next;
                token = sys::llama_sampler_sample(self.sampler, self.ctx, -1);
                if frame % FRAMES_PER_CHUNK == 0 && !flush(self.audio)? {
                    return Ok(false);
                }
            }
            let go_on = flush(self.audio)?;
            if go_on && !finished {
                bail!("the speech model was still talking after a minute; send the text in shorter parts");
            }
            Ok(go_on)
        }
    }
}

impl Engine {
    /// The words spoken in `audio`, written by speech model `id`. `hint` is context that helps with names
    /// (see [`voice::hint`]); `lang` (a tag like `pt-BR`) forces the language when the model allows it.
    pub fn transcribe(&self, id: &str, audio: Audio, hint: &str, lang: Option<&str>) -> Result<String> {
        let info = self.info(id)?;
        if !info.does(Speech::Stt) {
            bail!("{id} doesn't transcribe speech");
        }
        let (loaded, _) = self.acquire(id)?;
        let text = lock(&loaded).with_dependent_mut(|model, session| -> Result<String> {
            let mtmd = session.mtmd.as_mut().context("this speech model has no audio projector")?;
            let bitmap = match audio {
                Audio::Pcm(pcm) => MtmdBitmap::from_audio_data(pcm),
                Audio::File(bytes) => MtmdBitmap::from_buffer(mtmd, bytes, false),
            }
            .map_err(|e| anyhow!("can't read the audio: {e}"))?;
            if !bitmap.is_audio() {
                bail!("that isn't audio; send wav, mp3, flac or 16 kHz float PCM");
            }
            let mut chat = Vec::new();
            if !hint.is_empty() {
                chat.push(LlamaChatMessage::new("system".into(), hint.into())?);
            }
            let ask = if info.speech.is_none() { TRANSCRIBE } else { "" };
            chat.push(LlamaChatMessage::new("user".into(), format!("{}{ask}", mtmd_default_marker()))?);
            let tmpl = model.chat_template(None).context("this speech model has no chat template")?;
            let mut prompt = model.apply_chat_template(&tmpl, &chat, true)?;
            let vocab = model.vocab();
            // Qwen3-ASR writes "language X" and its tag before the words; writing it for the model fixes the language.
            if let Some(name) = lang.and_then(voice::asr_language)
                && info.speech.is_some()
            {
                prompt.push_str(&format!("language {name}{ASR_TAG}"));
            }
            let text = MtmdInputText { text: prompt, add_special: true, parse_special: true };
            let chunks = mtmd.tokenize(text, &[&bitmap])?;
            let n_ctx = session.ctx.n_ctx() as usize;
            if chunks.total_tokens() >= n_ctx {
                bail!("the audio is too long for this speech model's context ({n_ctx} tokens); send a shorter clip");
            }
            session.ctx.clear_kv_cache();
            session.cached.clear();
            let n_batch = session.ctx.n_batch() as i32;
            let n_past = chunks.eval_chunks(mtmd, &mut session.ctx, 0, 0, n_batch, true)?;
            session.cached = vec![NOT_A_TOKEN; n_past as usize];
            let mut sampler = LlamaSampler::greedy();
            let mut batch = LlamaBatch::new(1, 1);
            let (mut out, mut at) = (Vec::new(), -1);
            while out.len() < MAX_TRANSCRIPT && session.cached.len() < n_ctx {
                let tok = sampler.sample(&session.ctx, at);
                if vocab.is_eog(tok) {
                    break;
                }
                // Special pieces too: the language tag is one, and the cleanup looks for it.
                out.extend_from_slice(&vocab.token_to_piece(tok, true, None));
                session.feed(&mut batch, &[tok])?;
                at = batch.n_tokens() - 1;
            }
            Ok(String::from_utf8_lossy(&out).into_owned())
        })?;
        self.touch(id);
        Ok(voice::clean_transcript(&text))
    }

    /// Speaks `text` in `lang` (a tag like `pt-BR`) with TTS model `id`, handing `on_pcm` the sample rate
    /// and mono float samples as they are made; returning false stops.
    pub fn speak(&self, id: &str, text: &str, lang: &str, mut on_pcm: impl FnMut(u32, &[f32]) -> bool) -> Result<()> {
        let info = self.info(id)?;
        if info.speech != Some(Speech::Tts) {
            bail!("{id} doesn't speak");
        }
        let mmproj = info.mmproj.as_deref().with_context(|| format!("{id} has no audio projector next to it"))?;
        let mut voice = lock(&VOICE);
        if voice.as_ref().is_none_or(|v| v.path != info.path) {
            *voice = None; // the old one is freed before the new one loads
            *voice = Some(gpu_or_cpu(!crate::hw::now().gpus.is_empty(), |gpu| Voice::open(&info.path, mmproj, gpu))?);
        }
        let v = voice.as_mut().expect("loaded above");
        let rate = v.rate;
        let mut said = Ok(true);
        for piece in pieces(text).into_iter().filter(|p| !p.trim().is_empty()) {
            said = v.say(piece, voice::tts_language(lang), &mut |pcm| on_pcm(rate, pcm));
            if !matches!(said, Ok(true)) {
                break;
            }
        }
        v.last_used = Instant::now();
        said.map(drop)
    }
}

/// Frees the TTS model once it sat unused past [`VOICE_IDLE`]; one speaking right now is left alone.
pub(super) fn reap_voice() {
    if let Ok(mut voice) = VOICE.try_lock()
        && voice.as_ref().is_some_and(|v| v.last_used.elapsed() > VOICE_IDLE)
    {
        *voice = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GGUF of nothing but metadata, which is all that telling models apart reads.
    fn gguf(path: &Path, kv: &[(&str, Kv)]) {
        fn s(out: &mut Vec<u8>, v: &str) {
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        }
        let mut out = b"GGUF\x03\0\0\0".to_vec();
        out.extend(0u64.to_le_bytes());
        out.extend((kv.len() as u64).to_le_bytes());
        for (key, value) in kv {
            s(&mut out, key);
            match value {
                Kv::U32(v) => out.extend([4u32, *v].iter().flat_map(|v| v.to_le_bytes())),
                Kv::F32(v) => {
                    out.extend(6u32.to_le_bytes());
                    out.extend(v.to_le_bytes());
                }
                Kv::Bool(v) => {
                    out.extend(7u32.to_le_bytes());
                    out.push(u8::from(*v));
                }
                Kv::Str(v) => {
                    out.extend(8u32.to_le_bytes());
                    s(&mut out, v);
                }
                Kv::Strs(list) => {
                    out.extend([9u32, 8].iter().flat_map(|v| v.to_le_bytes()));
                    out.extend((list.len() as u64).to_le_bytes());
                    list.iter().for_each(|v| s(&mut out, v));
                }
                Kv::I32s(list) => {
                    out.extend([9u32, 5].iter().flat_map(|v| v.to_le_bytes()));
                    out.extend((list.len() as u64).to_le_bytes());
                    out.extend(list.iter().flat_map(|v| v.to_le_bytes()));
                }
            }
        }
        std::fs::write(path, out).unwrap();
    }

    enum Kv {
        U32(u32),
        F32(f32),
        Bool(bool),
        Str(&'static str),
        Strs(Vec<&'static str>),
        I32s(Vec<i32>),
    }

    /// A chat model with `words` added to its vocabulary, and its audio or image projector.
    fn pair(dir: &Path, name: &str, words: &[&'static str], audio: bool) {
        use Kv::*;
        let dir = dir.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        // The tag's letters too, so a model without the tag spells it out.
        let letters = ["a", "s", "r", "as", "<", "_", "t", "e", "x", ">"];
        let tokens: Vec<&str> = letters.iter().chain(words).copied().collect();
        let kinds = (0..tokens.len()).map(|i| if i < letters.len() { 1 } else { 4 }).collect(); // plain or user-defined
        gguf(
            &dir.join(format!("{name}.gguf")),
            &[
                ("general.architecture", Str("llama")),
                ("llama.context_length", U32(4096)),
                ("llama.embedding_length", U32(64)),
                ("llama.block_count", U32(1)),
                ("llama.feed_forward_length", U32(64)),
                ("llama.attention.head_count", U32(1)),
                ("llama.attention.layer_norm_rms_epsilon", F32(1e-5)),
                ("tokenizer.ggml.model", Str("gpt2")),
                ("tokenizer.ggml.pre", Str("default")),
                ("tokenizer.ggml.tokens", Strs(tokens)),
                ("tokenizer.ggml.token_type", I32s(kinds)),
                ("tokenizer.ggml.merges", Strs(vec!["a s"])),
                ("tokenizer.ggml.bos_token_id", U32(0)),
                ("tokenizer.ggml.eos_token_id", U32(0)),
                ("tokenizer.chat_template", Str("{{ messages[0].content }}")),
            ],
        );
        gguf(
            &dir.join(format!("mmproj-{name}.gguf")),
            &[
                ("general.architecture", Str("clip")),
                ("clip.has_audio_encoder", Bool(audio)),
                ("clip.has_vision_encoder", Bool(!audio)),
                ("clip.projector_type", Str(if audio { "ultravox" } else { "mlp" })),
            ],
        );
    }

    #[test]
    fn only_a_model_made_to_transcribe_stops_chatting() {
        let dir = std::env::temp_dir().join(format!("lair-speech-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        pair(&dir, "asr", &[ASR_TAG], true);
        pair(&dir, "ultravox", &[], true);
        pair(&dir, "llava", &[], false);
        let engine = super::super::tests::test_engine();
        let found = super::super::scan(&engine.backend, std::slice::from_ref(&dir), &[]);
        // Looked at again after a download, they are the same.
        let again = super::super::scan(&engine.backend, std::slice::from_ref(&dir), &found);
        for models in [found, again] {
            let what = |id: &str| {
                let m = models.iter().find(|m| m.id == id).unwrap_or_else(|| panic!("no {id} in {models:?}"));
                (m.chats(), m.sees(), m.does(Speech::Stt))
            };
            assert_eq!(what("asr"), (false, false, true));
            assert_eq!(what("ultravox"), (true, false, true), "it chatted before lair had a voice");
            assert_eq!(what("llava"), (true, true, false));
        }
        assert!(speaks("qwen3tts") && speaks("pockettts") && !speaks("qwen3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_long_text_is_spoken_in_pieces_that_lose_nothing() {
        let check = |text: &str| {
            let p = pieces(text);
            assert_eq!(p.concat(), text);
            assert!(p.iter().all(|p| p.len() <= MAX_SAY && !p.is_empty()), "{p:?}");
            p.into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(check("One sentence. And another."), ["One sentence. And another."], "short stays whole");
        let sentences = check(&"The build took 3.5 minutes on that machine. ".repeat(93));
        assert!(sentences.len() >= 10 && sentences.iter().all(|p| p.trim_end().ends_with("machine.")), "{sentences:?}");
        let words = check(&"word ".repeat(819));
        assert!(words.iter().all(|p| p.ends_with("word ")), "cut at spaces: {words:?}");
        check(&"x".repeat(voice::MAX_SPEECH_CHARS));
        check(&"é".repeat(2000));
        let chinese = check(&"今天的天气很好。".repeat(170));
        assert!(chinese.iter().all(|p| p.ends_with('。')));
    }

    #[test]
    fn a_voice_that_does_not_fit_on_the_gpu_speaks_on_the_cpu() {
        let tries = std::cell::RefCell::new(Vec::new());
        let open = |fits: bool| {
            let tries = &tries;
            move |gpu: bool| {
                tries.borrow_mut().push(gpu);
                if gpu && !fits { bail!("out of memory") } else { Ok(gpu) }
            }
        };
        assert!(!gpu_or_cpu(true, open(false)).unwrap());
        assert_eq!(tries.take(), [true, false]);
        assert!(gpu_or_cpu(true, open(true)).unwrap());
        assert!(!gpu_or_cpu(false, open(true)).unwrap());
        assert_eq!(tries.take(), [true, false]);
        assert!(gpu_or_cpu(true, |_| -> Result<()> { bail!("no such file") }).is_err());
    }

    #[test]
    fn a_model_that_made_no_audio_gives_no_samples() {
        // SAFETY: null is allowed, and the array outlives the slice.
        unsafe {
            assert!(pcm(null(), 0).is_empty());
            let made = [0.5f32, -0.5];
            assert_eq!(pcm(made.as_ptr().cast(), 8), made);
        }
    }

    /// Longer than the minute one piece may take.
    #[test]
    #[ignore = "needs LAIR_TEST_TTS_MODEL (a folder with the GGUF and its mmproj)"]
    fn a_long_text_is_spoken_to_its_end() {
        let _one = super::super::tests::REAL_MODEL.blocking_lock();
        let engine = super::super::tests::test_engine();
        let tts = engine.models().into_iter().find(|m| m.does(Speech::Tts)).expect("a speech model").id;
        let (mut samples, mut rate) = (0, 0);
        let text = "The tests passed and the change is ready to look at. ".repeat(38);
        engine
            .speak(&tts, &text, "en", |r, p| {
                rate = r as usize;
                samples += p.len();
                true
            })
            .unwrap();
        assert!(samples > 60 * rate, "only {}s of audio", samples / rate);
    }

    /// Speaks a sentence, then hears it back: both models checked against each other.
    #[test]
    #[ignore = "needs LAIR_TEST_ASR_MODEL and LAIR_TEST_TTS_MODEL (folders with each GGUF and its mmproj)"]
    fn a_spoken_sentence_is_heard_back() {
        let _one = super::super::tests::REAL_MODEL.blocking_lock();
        let engine = super::super::tests::test_engine();
        let find = |s| engine.models().into_iter().find(|m| m.does(s)).expect("a speech model").id;
        let (stt, tts) = (find(Speech::Stt), find(Speech::Tts));
        let mut pcm = Vec::new();
        let started = std::time::Instant::now();
        let mut rate = 0;
        engine
            .speak(&tts, "Please run the tests in the project folder.", "en", |r, p| {
                rate = r;
                pcm.extend_from_slice(p);
                true
            })
            .unwrap();
        let spoken = pcm.len() as f32 / rate as f32;
        eprintln!("tts, cold: {spoken:.1}s of audio in {:.1}s", started.elapsed().as_secs_f32());
        let (started, mut first) = (std::time::Instant::now(), None);
        engine
            .speak(&tts, "And now a second sentence, with the model warm.", "en", |_, _| {
                first.get_or_insert(started.elapsed());
                true
            })
            .unwrap();
        eprintln!("tts, warm: first audio after {:?}, done in {:?}", first.unwrap_or_default(), started.elapsed());
        assert!(spoken > 1.0, "only {spoken}s of audio");
        let wav = voice::wav(&pcm, rate);
        let started = std::time::Instant::now();
        let text = engine.transcribe(&stt, Audio::File(&wav), "", Some("en")).unwrap();
        eprintln!("stt, cold: {text:?} in {:.1}s", started.elapsed().as_secs_f32());
        let t = text.to_lowercase();
        assert!(t.contains("test") && t.contains("folder"), "heard {text:?}");
        let started = std::time::Instant::now();
        let again = engine.transcribe(&stt, Audio::File(&wav), "", None).unwrap();
        eprintln!("stt, warm and detecting the language: {again:?} in {:.1}s", started.elapsed().as_secs_f32());
        assert_eq!(again.to_lowercase(), t, "the detected language changed the words");
    }
}
