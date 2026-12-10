//! Speech in and out, in-process through libmtmd: no other native library, nothing leaves the machine.
//!
//! **Hearing** is a speech model (Qwen3-ASR, Voxtral…) with an audio projector, run like a vision model:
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
    /// Speech to text: an audio projector and no image one.
    Stt,
    /// Text to speech.
    Tts,
}

/// GGUF architectures that generate audio instead of text.
pub(super) fn speaks(arch: &str) -> bool {
    matches!(arch, "qwen3tts" | "pockettts")
}

/// What kind of speech model `arch` with projector `mmproj` is, if any. A projector that hears and
/// sees (Gemma 4) belongs to a chat model.
pub(super) fn speech_of(arch: &str, mmproj: Option<&Path>) -> Option<Speech> {
    if speaks(arch) {
        return Some(Speech::Tts);
    }
    let path = CString::new(mmproj?.to_string_lossy().as_bytes()).ok()?;
    // SAFETY: `path` is a NUL-terminated string that outlives the call, which only reads the file's metadata.
    let caps = unsafe { sys::mtmd_get_cap_from_file(path.as_ptr()) };
    (caps.inp_audio && !caps.inp_vision).then_some(Speech::Stt)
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
/// Codec frames per spoken chunk at most: a minute at Qwen3-TTS's 12.5 frames a second.
const MAX_FRAMES: usize = 750;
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

impl Voice {
    fn open(path: &Path, mmproj: &Path) -> Result<Self> {
        let gpu = !crate::hw::now().gpus.is_empty();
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

    /// Speaks `text` in `lang`, handing out PCM about once a second; `on_pcm` returning false stops.
    fn say(&mut self, text: &str, lang: &str, on_pcm: &mut dyn FnMut(&[f32]) -> bool) -> Result<()> {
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
                let all = std::slice::from_raw_parts(data.cast::<f32>(), len / 4);
                let fresh = &all[sent.min(all.len())..];
                sent = all.len();
                Ok(fresh.is_empty() || on_pcm(fresh))
            };
            let mut token = sys::llama_sampler_sample(self.sampler, self.ctx, -1);
            let mut h: *const f32 = sys::llama_get_embeddings_ith(self.ctx, -1);
            for frame in 1..=MAX_FRAMES {
                let (mut next, mut stop) = (null::<f32>(), false);
                if sys::mtmd_helper_gen_audio_step_gen(self.audio, token, h, &mut next, &mut stop) != 0 {
                    bail!("the speech model failed at frame {frame}");
                }
                if stop || next.is_null() {
                    break;
                }
                h = next;
                token = sys::llama_sampler_sample(self.sampler, self.ctx, -1);
                if frame % FRAMES_PER_CHUNK == 0 && !flush(self.audio)? {
                    return Ok(());
                }
            }
            flush(self.audio)?;
        }
        Ok(())
    }
}

impl Engine {
    /// The words spoken in `audio`, written by speech model `id`. `hint` is context that helps with names
    /// (see [`voice::hint`]); `lang` (a tag like `pt-BR`) forces the language when the model allows it.
    pub fn transcribe(&self, id: &str, audio: Audio, hint: &str, lang: Option<&str>) -> Result<String> {
        let info = self.info(id)?;
        if info.speech != Some(Speech::Stt) {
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
            chat.push(LlamaChatMessage::new("user".into(), mtmd_default_marker().into())?);
            let tmpl = model.chat_template(None).context("this speech model has no chat template")?;
            let mut prompt = model.apply_chat_template(&tmpl, &chat, true)?;
            let vocab = model.vocab();
            // Qwen3-ASR writes "language X<asr_text>" before the words; writing it for the model fixes the language.
            if let Some(name) = lang.and_then(voice::asr_language)
                && vocab.tokenize(b"<asr_text>", false, true).len() == 1
            {
                prompt.push_str(&format!("language {name}<asr_text>"));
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
            *voice = Some(Voice::open(&info.path, mmproj)?);
        }
        let v = voice.as_mut().expect("loaded above");
        let rate = v.rate;
        let said = v.say(text, voice::tts_language(lang), &mut |pcm| on_pcm(rate, pcm));
        v.last_used = Instant::now();
        said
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

    #[test]
    fn audio_generating_architectures_are_speakers_whatever_their_projector() {
        assert_eq!(speech_of("qwen3tts", None), Some(Speech::Tts));
        assert_eq!(speech_of("pockettts", None), Some(Speech::Tts));
        assert_eq!(speech_of("qwen3", None), None);
        assert_eq!(speech_of("qwen3", Some(Path::new("/nonexistent/mmproj.gguf"))), None);
    }

    /// Speaks a sentence, then hears it back: both models checked against each other.
    #[test]
    #[ignore = "needs LAIR_TEST_ASR_MODEL and LAIR_TEST_TTS_MODEL (folders with each GGUF and its mmproj)"]
    fn a_spoken_sentence_is_heard_back() {
        let _one = super::super::tests::REAL_MODEL.blocking_lock();
        let engine = super::super::tests::test_engine();
        let find = |s| engine.models().into_iter().find(|m| m.speech == Some(s)).expect("a speech model").id;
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
