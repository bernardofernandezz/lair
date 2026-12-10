use std::cell::Cell;
use std::ffi::CString;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::{FitError, LlamaModelParams};
use llama_cpp_2::model::{LlamaChatMessage, LlamaModel};
use llama_cpp_2::mtmd::{MtmdBitmap, MtmdContext, MtmdContextParams, MtmdInputText, mtmd_default_marker};
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::token::LlamaToken;
use llama_cpp_2::token::data::LlamaTokenData;
use llama_cpp_2::token::data_array::LlamaTokenDataArray;
use serde::Serialize;

use crate::fit;
use crate::generation::{Done, Finish, Msg, Params, Part, Reasoning};
use crate::gguf::{self, Meta};
use crate::ollama_store;

mod speech;
mod text;
pub use speech::{Audio, Speech};
use text::{StopCut, ThinkSplit, Utf8Buf};

pub(crate) const OPEN: &str = "<think>";
pub(crate) const CLOSE: &str = "</think>";
/// What we feed the model to end its reasoning block for it.
const FORCED_CLOSE: &str = "\n\n</think>\n\n";
/// Thinking tokens allowed in `Reasoning::Light` before the block is closed for the model.
const LIGHT_BUDGET: usize = 512;
/// The same for `Reasoning::Medium`.
const MEDIUM_BUDGET: usize = 2048;

/// Thinking tokens allowed before the block is closed for the model: the asked budget, else the level's,
/// and never more than 3/4 of `max_tokens`, so the answer always has room.
fn think_budget(reasoning: Reasoning, asked: Option<usize>, max_tokens: usize) -> Option<usize> {
    let level = match reasoning {
        Reasoning::Off => return None,
        Reasoning::Light => Some(LIGHT_BUDGET),
        Reasoning::Medium => Some(MEDIUM_BUDGET),
        Reasoning::Deep => None,
    };
    let room = max_tokens / 4 * 3;
    Some(asked.or(level).map_or(room, |b| b.min(room)))
}

/// Context kept for the answer: `max_tokens`, but never more than a quarter of it all. shortcut: a raw prompt
/// is the client's exact text (maybe with fill-in-the-middle markers a cut would break), so it is not
/// fitted and gets no more room than before.
fn reserve(raw: bool, max_tokens: usize, n_ctx: usize) -> usize {
    if raw { 1 } else { max_tokens.min(n_ctx / 4).max(1) }
}

/// The context a model gets when nothing says otherwise and memory is not measured (no GPU); also the
/// least a GPU fit may shrink it to, so history trimmed for it always fits.
pub const CTX_FLOOR: u32 = 8192;
/// The most context picked automatically; `--ctx` goes past it.
const CTX_CAP: u32 = 32768;
/// Tokens decoded per call; a batch as big as a 32k context would waste memory.
const BATCH: u32 = 2048;
/// GPU memory left free on each device when fitting: the desktop, the driver and other apps use some.
const VRAM_MARGIN: usize = 1 << 30;

/// The regex that wakes a lazy grammar at the first trigger word (llama.cpp feeds the grammar from the
/// capture group on); `after_thought` skips words the model only muses about while reasoning.
fn trigger_pattern(words: &[String], after_thought: bool) -> String {
    let escape = |w: &str| {
        w.chars().fold(String::new(), |mut s, c| {
            if r".*+?^${}()|[]\".contains(c) {
                s.push('\\');
            }
            s.push(c);
            s
        })
    };
    let words: Vec<String> = words.iter().map(|w| escape(w)).collect();
    let skip = if after_thought { format!(r"[\s\S]*?{}", escape(CLOSE)) } else { String::new() };
    format!(r"^{skip}[\s\S]*?({})[\s\S]*$", words.join("|"))
}

/// The grammar that makes an answer match a JSON schema; `{}` accepts any JSON value.
pub fn schema_grammar(schema: &serde_json::Value) -> Result<String> {
    llama_cpp_2::json_schema_to_grammar(&schema.to_string()).map_err(|e| anyhow!("unusable JSON schema: {e}"))
}

#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    /// The file, or the first part of a split model.
    pub path: PathBuf,
    /// Emits a `<think>` block before answering.
    pub thinks: bool,
    /// The multimodal projector found next to the model or in its Ollama manifest; with it the model sees images.
    pub mmproj: Option<PathBuf>,
    pub meta: Meta,
    /// Bytes on disk, every part of a split model counted.
    pub size: u64,
    /// A speech model: hears or speaks instead of chatting.
    pub speech: Option<Speech>,
    /// Its projector takes audio and no images: a model made to transcribe, or a chat model that also hears.
    pub hears: bool,
}

impl ModelInfo {
    /// Can hold a conversation: not an embedding or a speech model.
    pub fn chats(&self) -> bool {
        !self.meta.embedding && self.speech.is_none()
    }

    /// Takes images: a projector that hears, or that makes a speech model's audio, doesn't see.
    pub fn sees(&self) -> bool {
        self.mmproj.is_some() && !self.hears && self.speech.is_none()
    }

    /// Can transcribe ([`Speech::Stt`]) or speak ([`Speech::Tts`]).
    pub fn does(&self, kind: Speech) -> bool {
        match kind {
            Speech::Stt => self.hears,
            Speech::Tts => self.speech == Some(kind),
        }
    }
}

/// What the command line fixes for every model; `None` lets lair pick per model.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tune {
    pub gpu_layers: Option<u32>,
    pub ctx: Option<u32>,
    pub threads: Option<i32>,
}

/// A model in memory, as `ps` shows it.
#[derive(Clone, Debug, Serialize)]
pub struct LoadedInfo {
    pub id: String,
    pub ctx: u32,
    /// Layers on the GPU, out of `layers`.
    pub gpu_layers: u32,
    pub layers: u32,
    pub size: u64,
    /// A generation is running on it or waiting for it.
    pub busy: bool,
    /// Seconds until it is unloaded for being idle; `None` keeps it until memory is needed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<u64>,
}

impl LoadedInfo {
    /// The share of its layers on the GPU.
    pub fn offload(&self) -> f32 {
        self.gpu_layers as f32 / self.layers.max(1) as f32
    }
}

/// A loaded model's one context, reused across generations instead of allocated for each.
struct Session<'m> {
    ctx: LlamaContext<'m>,
    /// Tokens whose state is in the context's memory, in order; the next prompt reuses the common prefix.
    cached: Vec<LlamaToken>,
    /// Image encoder of a vision model.
    mtmd: Option<MtmdContext>,
}

/// Stands in for image positions in `cached`; never matches a real token, so the next prompt starts over.
const NOT_A_TOKEN: LlamaToken = LlamaToken(-1);

self_cell::self_cell!(
    /// A model in memory together with the context that borrows it.
    struct Loaded {
        owner: LlamaModel,
        #[not_covariant]
        dependent: Session,
    }
);

impl Session<'_> {
    /// Keeps the longest prefix of `tokens` already in memory and returns its length. The last token is
    /// always decoded again, since sampling needs its logits. Models whose memory can't drop a suffix
    /// (hybrid or recurrent ones) start over from an empty context.
    fn reuse(&mut self, tokens: &[LlamaToken]) -> usize {
        let common = self.cached.iter().zip(tokens).take_while(|(a, b)| a == b).count().min(tokens.len() - 1);
        if common < self.cached.len() {
            if !self.ctx.clear_kv_cache_seq(Some(0), Some(common as u32), None).unwrap_or(false) {
                self.ctx.clear_kv_cache();
                self.cached.clear();
                return 0;
            }
            self.cached.truncate(common);
        }
        common
    }

    /// Decodes `tok` and a guess of what follows it in one batch, with logits for every position, so
    /// each guessed token can be checked against what the model would sample there.
    fn feed_checked(&mut self, batch: &mut LlamaBatch, tok: LlamaToken, draft: &[LlamaToken]) -> Result<()> {
        batch.clear();
        let start = self.cached.len();
        for (k, t) in std::iter::once(&tok).chain(draft).enumerate() {
            batch.add(*t, (start + k) as i32, &[0], true)?;
        }
        if let Err(e) = self.ctx.decode(batch) {
            self.ctx.clear_kv_cache();
            self.cached.clear();
            return Err(e.into());
        }
        self.cached.push(tok);
        self.cached.extend_from_slice(draft);
        Ok(())
    }

    /// Drops what is cached after the first `keep` tokens (a rejected guess). A model whose memory can't
    /// drop a suffix is rebuilt from the tokens kept, and false says not to guess again.
    fn forget_after(&mut self, keep: usize, batch: &mut LlamaBatch) -> Result<bool> {
        if self.ctx.clear_kv_cache_seq(Some(0), Some(keep as u32), None).unwrap_or(false) {
            self.cached.truncate(keep);
            return Ok(true);
        }
        let kept = self.cached[..keep].to_vec();
        self.ctx.clear_kv_cache();
        self.cached.clear();
        self.feed(batch, &kept)?;
        Ok(false)
    }

    /// Decodes `toks` after what is cached, a batch at a time, keeping logits for the last one so it
    /// can be sampled from.
    fn feed(&mut self, batch: &mut LlamaBatch, toks: &[LlamaToken]) -> Result<()> {
        let last = toks.len() - 1;
        let size = self.ctx.n_batch().max(1) as usize;
        for (c, chunk) in toks.chunks(size).enumerate() {
            batch.clear();
            let start = self.cached.len();
            for (k, t) in chunk.iter().enumerate() {
                batch.add(*t, (start + k) as i32, &[0], c * size + k == last)?;
            }
            if let Err(e) = self.ctx.decode(batch) {
                self.ctx.clear_kv_cache();
                self.cached.clear();
                return Err(e.into());
            }
            self.cached.extend_from_slice(chunk);
        }
        Ok(())
    }
}

/// Tokens guessed at once: the first guess, the fewest, and the most (reached while guesses keep
/// being right, as when the model copies a file).
const DRAFT_START: usize = 4;
const DRAFT_MIN: usize = 2;
const DRAFT_MAX: usize = 16;
/// Tokens that must repeat for a guess: shorter matches guess wrong too often to pay off.
const DRAFT_MATCH: [usize; 2] = [4, 3];
/// How far back the context is searched for a match.
const DRAFT_WINDOW: usize = 16_384;

/// Speculative decoding from the context is on unless `LAIR_SPECULATE=0`.
fn speculation() -> bool {
    std::env::var("LAIR_SPECULATE").map_or(true, |v| v != "0")
}

/// Whether to guess at all. Not on a recurrent or hybrid model: its memory can't drop a rejected guess, so
/// each one would decode the whole context again. Not after images either, whose tokens aren't known.
fn may_speculate(on: bool, vision: bool, recurrent: bool, hybrid: bool) -> bool {
    on && !vision && !recurrent && !hybrid
}

/// A guess of the tokens after `tok`: where the context last had the same few tokens it now ends with,
/// what followed them there. Agents copy a lot (the call format, text read from a file into an edit,
/// a file rewritten whole), so this is often right, and checking it costs about one decode.
fn lookup(cached: &[LlamaToken], tok: LlamaToken, room: usize) -> Vec<LlamaToken> {
    let window = &cached[cached.len().saturating_sub(DRAFT_WINDOW)..];
    let end = window.len() + 1;
    let at = |i: usize| if i == window.len() { tok } else { window[i] };
    for n in DRAFT_MATCH {
        if end <= n {
            continue;
        }
        let key: Vec<LlamaToken> = (end - n..end).map(at).collect();
        // The latest earlier occurrence, so the guess follows the most recent use of that text.
        if let Some(i) = (0..end - n).rev().find(|&i| (0..n).all(|k| at(i + k) == key[k])) {
            let from = i + n;
            let len = room.min(end - from);
            return (from..from + len).map(at).collect();
        }
    }
    Vec::new()
}

/// The sampler chain plus an optional grammar, checked last: the chain picks a token, the grammar judges
/// only that one, and only a rejected token makes the grammar filter the whole vocabulary (llama.cpp's
/// own common sampler does the same). Filtering ~150k candidates on every token of a long tool call, a
/// whole file written as JSON, is what slowed constrained output down.
struct Sampling {
    chain: LlamaSampler,
    grammar: Option<LlamaSampler>,
}

impl Sampling {
    fn sample(&mut self, ctx: &LlamaContext, idx: i32) -> LlamaToken {
        let Some(grammar) = self.grammar.as_mut() else { return self.chain.sample(ctx, idx) };
        let mut cur = ctx.token_data_array_ith(idx);
        cur.apply_sampler(&mut self.chain);
        let picked = cur.selected_token().expect("the sampler chain ends in a selecting sampler");
        let mut one = LlamaTokenDataArray::new(vec![LlamaTokenData::new(picked, 1.0, 0.0)], false);
        grammar.apply(&mut one);
        let tok = if one.data[0].logit() > f32::NEG_INFINITY {
            picked
        } else {
            let mut cur = ctx.token_data_array_ith(idx);
            grammar.apply(&mut cur);
            cur.apply_sampler(&mut self.chain);
            cur.selected_token().expect("the grammar leaves at least one token")
        };
        self.accept_many(&[tok]);
        tok
    }

    fn accept_many(&mut self, tokens: &[LlamaToken]) {
        self.chain.accept_many(tokens);
        if let Some(g) = self.grammar.as_mut() {
            g.accept_many(tokens);
        }
    }
}

/// A model in memory. Whoever generates with it holds a clone of `loaded`, so a slot can be dropped
/// from the list at any time: its memory is freed when the last generation on it ends.
struct Slot {
    id: String,
    loaded: Arc<Mutex<Loaded>>,
    ctx: u32,
    gpu_layers: u32,
    layers: u32,
    size: u64,
    last_used: Instant,
    /// How long it may sit idle before [`Engine::reap`] unloads it.
    keep: Option<Duration>,
}

impl Slot {
    fn busy(&self) -> bool {
        Arc::strong_count(&self.loaded) > 1
    }
}

/// The idle slot used longest ago, given each slot's `(last_used, busy)`.
fn victim(slots: &[(Instant, bool)]) -> Option<usize> {
    slots.iter().enumerate().filter(|(_, (_, busy))| !busy).min_by_key(|(_, (at, _))| *at).map(|(i, _)| i)
}

/// Threads for a machine with `logical` cores: the physical ones, as hyperthreads slow llama.cpp down.
// shortcut: assumes two threads per core; read the topology if hybrid or SMT-less CPUs get a bad count.
fn threads(logical: usize) -> i32 {
    (logical / 2).clamp(1, 16) as i32
}

/// Every model found on disk, and the ones in memory: as many as fit, different models generating at
/// the same time, the one idle longest making room when a new one doesn't fit.
pub struct Engine {
    backend: LlamaBackend,
    /// Where models were looked for, to look again after a download.
    paths: Vec<PathBuf>,
    tune: Tune,
    catalog: RwLock<Vec<ModelInfo>>,
    slots: Mutex<Vec<Slot>>,
    /// Held while a model loads: llama.cpp's fit and context creation must not run twice at once, and
    /// two loads deciding at the same time would both count the same free memory.
    loading: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // A panicked generation must not take the model (or the whole list) down with it.
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Engine {
    /// `paths` are .gguf files or directories searched recursively for them. Finding none is not an
    /// error here: a server can start empty and download its first model.
    pub fn new(paths: &[PathBuf], tune: Tune) -> Result<Self> {
        // llama.cpp allows one backend per process, so it lives here rather than per model.
        let mut backend = LlamaBackend::init()?;
        if std::env::var_os("LAIR_VERBOSE").is_none() {
            backend.void_logs();
        }
        let catalog = scan(&backend, paths, &[]);
        Ok(Self {
            backend,
            paths: paths.to_vec(),
            tune,
            catalog: RwLock::new(catalog),
            slots: Mutex::default(),
            loading: Mutex::default(),
        })
    }

    pub fn tune(&self) -> Tune {
        self.tune
    }

    /// Changes what is fixed for every model; the ones in memory are dropped so it takes effect.
    pub fn set_tune(&mut self, tune: Tune) {
        self.tune = tune;
        lock(&self.slots).clear();
    }

    /// Looks for models again, unloading the ones whose file is gone.
    pub fn rescan(&self) {
        let known = self.models();
        let found = scan(&self.backend, &self.paths, &known);
        lock(&self.slots).retain(|s| found.iter().any(|m| m.id == s.id));
        *self.catalog.write().unwrap() = found;
    }

    /// The first folder models are looked for in: where downloads go.
    pub fn models_dir(&self) -> Option<&Path> {
        self.paths.iter().find(|p| p.is_dir()).map(PathBuf::as_path)
    }

    pub fn models(&self) -> Vec<ModelInfo> {
        self.catalog.read().unwrap().clone()
    }

    pub fn info(&self, id: &str) -> Result<ModelInfo> {
        self.catalog.read().unwrap().iter().find(|m| m.id == id).cloned().ok_or_else(|| anyhow!("unknown model {id}"))
    }

    /// The context `m` runs with if nothing measures memory for it: what `--ctx` says, else the floor.
    fn default_ctx(&self, m: &Meta) -> u32 {
        let trained = if m.ctx_train == 0 { CTX_FLOOR } else { m.ctx_train };
        self.tune.ctx.unwrap_or(CTX_FLOOR.min(trained))
    }

    /// The context size `id` runs with: the real one once loaded, before that the least it will get.
    pub fn ctx_of(&self, id: &str) -> u32 {
        if let Some(s) = lock(&self.slots).iter().find(|s| s.id == id) {
            return s.ctx;
        }
        self.info(id).map_or(CTX_FLOOR, |m| self.default_ctx(&m.meta))
    }

    pub fn loaded(&self) -> Vec<LoadedInfo> {
        lock(&self.slots)
            .iter()
            .map(|s| LoadedInfo {
                id: s.id.clone(),
                ctx: s.ctx,
                gpu_layers: s.gpu_layers,
                layers: s.layers,
                size: s.size,
                busy: s.busy(),
                expires_in: s.keep.map(|k| k.saturating_sub(s.last_used.elapsed()).as_secs()),
            })
            .collect()
    }

    /// Brings `id` into memory without generating.
    pub fn load(&self, id: &str) -> Result<()> {
        self.acquire(id).map(drop)
    }

    /// Drops `id` from memory; a generation running on it finishes first.
    pub fn unload(&self, id: &str) -> bool {
        let mut slots = lock(&self.slots);
        let before = slots.len();
        slots.retain(|s| s.id != id);
        slots.len() < before
    }

    /// How long `id` may sit idle before it is unloaded; `None` keeps it until memory is needed.
    pub fn keep_alive(&self, id: &str, keep: Option<Duration>) {
        if let Some(s) = lock(&self.slots).iter_mut().find(|s| s.id == id) {
            s.keep = keep;
        }
    }

    /// Unloads the models that sat idle past their keep-alive.
    pub fn reap(&self) {
        speech::reap_voice();
        lock(&self.slots).retain(|s| s.busy() || s.keep.is_none_or(|k| s.last_used.elapsed() < k));
    }

    /// The model in memory, loading it if needed, and the microseconds that took.
    fn acquire(&self, id: &str) -> Result<(Arc<Mutex<Loaded>>, u64)> {
        let hit = || {
            lock(&self.slots).iter_mut().find(|s| s.id == id).map(|s| {
                s.last_used = Instant::now();
                s.loaded.clone()
            })
        };
        if let Some(loaded) = hit() {
            return Ok((loaded, 0));
        }
        let _one_at_a_time = lock(&self.loading);
        if let Some(loaded) = hit() {
            return Ok((loaded, 0));
        }
        let info = self.info(id)?;
        let start = Instant::now();
        let (loaded, gpu_layers) = loop {
            // Dropping the slot frees its memory before the next try; a busy one is never dropped.
            let evict = || {
                let mut slots = lock(&self.slots);
                let idle: Vec<_> = slots.iter().map(|s| (s.last_used, s.busy())).collect();
                victim(&idle).map(|i| slots.remove(i)).is_some()
            };
            let last_try = !lock(&self.slots).iter().any(|s| !s.busy());
            match self.open(&info, last_try) {
                Ok(Some(opened)) => break opened,
                Ok(None) => {
                    evict();
                }
                // shortcut: a backend that can't report free memory (Vulkan without the memory-budget
                // extension) fits as if nothing were loaded; the load then fails and lands here. One that
                // oversubscribes instead of failing just runs slow: keep a VRAM ledger if that shows up.
                Err(e) => {
                    if !evict() {
                        return Err(e);
                    }
                }
            }
        };
        let ctx = loaded.with_dependent(|_, s| s.ctx.n_ctx());
        let loaded = Arc::new(Mutex::new(loaded));
        lock(&self.slots).push(Slot {
            id: id.to_owned(),
            loaded: loaded.clone(),
            ctx,
            gpu_layers,
            layers: info.meta.layers + 1,
            size: info.size,
            last_used: Instant::now(),
            keep: None,
        });
        Ok((loaded, start.elapsed().as_micros() as u64))
    }

    /// Loads `info` with the GPU layers and context that fit this machine right now. `None` means it
    /// would run better with another model out of memory first; with `last_try` it loads regardless.
    fn open(&self, info: &ModelInfo, last_try: bool) -> Result<Option<(Loaded, u32)>> {
        let hw = crate::hw::now();
        let layers = info.meta.layers + 1;
        let fallback_ctx = self.default_ctx(&info.meta);
        let mut cparams = LlamaContextParams::default().with_n_ctx(self.tune.ctx.and_then(NonZeroU32::new));
        let mut mparams = pin!(LlamaModelParams::default());
        let (gpu_layers, ctx) = if let Some(n) = self.tune.gpu_layers {
            mparams.set(LlamaModelParams::default().with_n_gpu_layers(n));
            (n.min(layers), fallback_ctx)
        } else if hw.gpus.is_empty() {
            mparams.set(LlamaModelParams::default().with_n_gpu_layers(0));
            (0, fallback_ctx)
        } else {
            // llama.cpp measures what the weights and the context take on each device and picks how many
            // layers go to the GPU, shrinking an automatic context down to `fallback_ctx` to fit more.
            let path = CString::new(info.path.to_string_lossy().as_bytes())?;
            let projector = info.mmproj.as_ref().and_then(|p| p.metadata().ok()).map_or(0, |m| m.len() as usize);
            let mut margins = vec![VRAM_MARGIN + projector; llama_cpp_2::max_devices()];
            const LOG_ERRORS: u32 = 4; // GGML_LOG_LEVEL_ERROR
            match mparams.as_mut().fit_params(&path, &mut cparams, &mut margins, fallback_ctx, LOG_ERRORS as _) {
                Ok(fit) => {
                    let n = mparams.n_gpu_layers();
                    let n = if n < 0 { layers } else { (n as u32).min(layers) };
                    if n < layers && !last_try {
                        return Ok(None);
                    }
                    let ctx = if fit.n_ctx == 0 { fallback_ctx } else { fit.n_ctx };
                    (n, self.tune.ctx.unwrap_or(ctx.min(CTX_CAP)))
                }
                Err(FitError::Failure) if !last_try => return Ok(None),
                Err(e) => {
                    // No fit: run on the CPU if nothing fits, as before lair fitted if fitting itself broke.
                    let n = if e == FitError::Failure { 0 } else { 99 };
                    eprintln!("fitting {} to this machine failed ({e}); using {n} GPU layers", info.id);
                    mparams.set(LlamaModelParams::default().with_n_gpu_layers(n));
                    (n.min(layers), fallback_ctx)
                }
            }
        };
        // The fit only looks at GPUs; what stays on the CPU has to fit in free RAM.
        let on_cpu = info.size / u64::from(layers) * u64::from(layers - gpu_layers);
        if !last_try && hw.ram_free > 0 && on_cpu + on_cpu / 10 > hw.ram_free {
            return Ok(None);
        }

        let model = LlamaModel::load_from_file(&self.backend, &info.path, &mparams)
            .with_context(|| format!("loading model {}", info.path.display()))?;
        let n_threads = self.tune.threads.unwrap_or_else(|| threads(hw.cores));
        // An embedding model reads a whole text in one batch.
        let batch = if info.meta.embedding { ctx } else { ctx.min(BATCH) };
        let cparams = cparams
            .with_n_ctx(NonZeroU32::new(ctx))
            .with_n_batch(batch)
            .with_n_ubatch(if info.meta.embedding { batch } else { batch.min(512) })
            .with_n_threads(n_threads)
            .with_n_threads_batch(n_threads)
            .with_embeddings(info.meta.embedding);
        let (backend, mmproj) = (&self.backend, info.mmproj.clone());
        let loaded = Loaded::try_new(model, |m| -> Result<Session> {
            let mtmd = match mmproj {
                Some(p) => {
                    let params = MtmdContextParams { use_gpu: gpu_layers > 0, n_threads, ..Default::default() };
                    Some(
                        MtmdContext::init_from_file(&p.to_string_lossy(), m, &params)
                            .with_context(|| format!("loading vision projector {}", p.display()))?,
                    )
                }
                None => None,
            };
            Ok(Session { ctx: m.new_context(backend, cparams)?, cached: Vec::new(), mtmd })
        })?;
        Ok(Some((loaded, gpu_layers)))
    }

    /// Runs one completion with `model_id`, loading it first if needed.
    /// `on_part` gets each decoded piece; return `false` to stop early.
    pub fn generate(
        &self,
        model_id: &str,
        msgs: &[Msg],
        p: &Params,
        mut on_part: impl for<'a> FnMut(Part<'a>) -> bool,
    ) -> Result<Done> {
        let info = self.info(model_id)?;
        if info.meta.embedding {
            bail!("{model_id} is an embedding model; it doesn't chat");
        }
        if info.speech.is_some() {
            bail!("{model_id} is a speech model; it doesn't chat");
        }
        let vision = msgs.iter().any(|m| !m.images.is_empty());
        let (loaded, load_us) = self.acquire(model_id)?;
        // Raw completion has no reasoning block to sort out, and a grammar leaves no room for one (a lazy one does).
        let thinks = info.thinks && !p.raw;
        let reasoning = if p.grammar.is_some() && p.grammar_triggers.is_empty() { Reasoning::Off } else { p.reasoning };
        let done = lock(&loaded).with_dependent_mut(|model, session| {
            let n_ctx = session.ctx.n_ctx() as usize;
            let reserve = reserve(p.raw, p.max_tokens, n_ctx);
            let room = n_ctx - reserve;
            let started = Instant::now();
            let vocab = model.vocab();
            // Templates usually emit BOS themselves; avoid a double BOS.
            let bos = vocab.text(vocab.bos()).and_then(|s| s.to_str().ok()).unwrap_or("");
            // The prompt for `msgs`, whether its template opened the reasoning block, and whether it needs a BOS.
            let render = |msgs: &[Msg]| -> Result<(String, bool, bool)> {
                let mut prompt = if p.raw {
                    msgs.iter().map(|m| m.content.as_str()).collect::<String>()
                } else {
                    render_prompt(model, msgs, vision)?
                };
                // Some templates open the block themselves, so the output starts mid-thought.
                let opened = thinks && prompt.trim_end().ends_with(OPEN);
                if thinks && reasoning == Reasoning::Off {
                    if !opened {
                        prompt.push_str(OPEN);
                    }
                    prompt.push_str(FORCED_CLOSE);
                }
                let add_bos = bos.is_empty() || !prompt.starts_with(bos);
                Ok((prompt, opened, add_bos))
            };
            let mut batch = LlamaBatch::new(session.ctx.n_batch() as usize, 1);
            let mut cached_tokens = 0;
            let (prompt_tokens, opened) = if !vision {
                let measure = |m: &[Msg]| -> Result<_> {
                    let (prompt, opened, add_bos) = render(m)?;
                    let tokens = vocab.tokenize(prompt.as_bytes(), add_bos, true);
                    let n = tokens.len();
                    Ok(((tokens, opened), n))
                };
                let ((tokens, opened), n) = if p.raw { measure(msgs)? } else { fit::to_tokens(msgs, room, measure)? };
                if n == 0 || n > room {
                    bail!("prompt is {n} tokens, context is {n_ctx} with {reserve} kept for the answer");
                }
                cached_tokens = session.reuse(&tokens);
                session.feed(&mut batch, &tokens[cached_tokens..])?;
                (n, opened)
            } else {
                // shortcut: a prompt with images starts from an empty context instead of reusing a prefix; cache it if it gets slow.
                let mtmd = session.mtmd.as_mut().context("this model has no vision projector")?;
                // shortcut: fitting drops old messages with their images; the last message always stays.
                let measure = |m: &[Msg]| -> Result<_> {
                    let (text, opened, add_special) = render(m)?;
                    let bitmaps = m
                        .iter()
                        .flat_map(|m| &m.images)
                        .map(|p| {
                            MtmdBitmap::from_file(mtmd, &p.to_string_lossy(), false)
                                .with_context(|| format!("reading image {}", p.display()))
                        })
                        .collect::<Result<Vec<_>>>()?;
                    let text = MtmdInputText { text, add_special, parse_special: true };
                    let chunks = mtmd.tokenize(text, &bitmaps.iter().collect::<Vec<_>>())?;
                    let n = chunks.total_tokens();
                    Ok(((chunks, opened), n))
                };
                let ((chunks, opened), n) = if p.raw { measure(msgs)? } else { fit::to_tokens(msgs, room, measure)? };
                if n > room {
                    bail!(
                        "prompt is {n} tokens with the images, context is {n_ctx} with {reserve} kept for the answer"
                    );
                }
                session.ctx.clear_kv_cache();
                session.cached.clear();
                let n_batch = session.ctx.n_batch() as i32;
                let n_past = chunks.eval_chunks(mtmd, &mut session.ctx, 0, 0, n_batch, true)?;
                // Positions, not tokens, decide where the answer goes; `feed` counts them from `cached`.
                session.cached = vec![NOT_A_TOKEN; n_past as usize];
                // The image chunks were decoded outside `batch`; the sampler reads the last logits.
                batch.clear();
                (n, opened)
            };
            let mut split = ThinkSplit::new(opened && reasoning != Reasoning::Off);
            let budget = think_budget(reasoning, p.think_budget, p.max_tokens).filter(|_| thinks);
            let prompt_us = started.elapsed().as_micros() as u64;
            let started = Instant::now();

            let mut chain = Vec::new();
            let grammar = match &p.grammar {
                Some(g) => {
                    let grammar = if p.grammar_triggers.is_empty() {
                        LlamaSampler::grammar(model, g, "root")
                    } else {
                        let pattern = trigger_pattern(&p.grammar_triggers, thinks && reasoning != Reasoning::Off);
                        LlamaSampler::grammar_lazy_patterns(model, g, "root", &[pattern], &[])
                    };
                    Some(grammar.map_err(|e| anyhow!("unusable grammar: {e}"))?)
                }
                None => None,
            };
            if p.repeat_penalty > 0.0 && p.repeat_penalty != 1.0 {
                chain.push(LlamaSampler::penalties(model.n_vocab(), 64, p.repeat_penalty, 0.0, 0.0));
            }
            if p.temperature <= 0.0 {
                chain.push(LlamaSampler::greedy());
            } else {
                if p.top_k > 0 {
                    chain.push(LlamaSampler::top_k(p.top_k));
                }
                chain.push(LlamaSampler::top_p(p.top_p, 1));
                if p.min_p > 0.0 {
                    chain.push(LlamaSampler::min_p(p.min_p, 1));
                }
                chain.push(LlamaSampler::temp(p.temperature));
                chain.push(LlamaSampler::dist(p.seed.unwrap_or(u32::MAX))); // u32::MAX is llama.cpp's "seed randomly"
            }
            let mut sampler = Sampling { chain: LlamaSampler::chain_simple(chain), grammar };

            let mut produced = 0;
            let mut thought = 0;
            let mut utf8 = Utf8Buf::default();
            let mut stops = StopCut::new(&p.stop);
            let stopped = Cell::new(false);
            let mut emit = |part: Part| {
                if stopped.get() {
                    return;
                }
                let go_on = match part {
                    Part::Thinking(_) => on_part(part),
                    Part::Answer(text) => {
                        let (text, hit) = stops.push(text);
                        (text.is_empty() || on_part(Part::Answer(&text))) && !hit
                    }
                };
                stopped.set(!go_on);
            };
            // After images the logits to sample from are the context's last, not a slot of `batch`.
            let last_logits = |batch: &LlamaBatch| if batch.n_tokens() > 0 { batch.n_tokens() - 1 } else { -1 };
            let mut logits_at = last_logits(&batch);
            // Tokens guessed from the context and decoded after the last sampled one, still to be checked.
            let mut drafted: std::collections::VecDeque<LlamaToken> = Default::default();
            let mut speculate = may_speculate(speculation(), vision, model.is_recurrent(), model.is_hybrid());
            let (mut n_drafted, mut n_accepted) = (0, 0);
            // Guesses grow while they are taken and shrink when they are not, so text that isn't a copy
            // costs little and text that is goes fast.
            let mut draft_len = DRAFT_START;
            let mut round_kept = 0;
            let finish_reason = loop {
                if produced >= p.max_tokens || session.cached.len() >= n_ctx {
                    break Finish::Length;
                }
                let tok = sampler.sample(&session.ctx, logits_at);
                // The model would have written the guessed token: it is already decoded, so go on from it.
                let accepted = drafted.front() == Some(&tok);
                if accepted {
                    drafted.pop_front();
                    n_accepted += 1;
                    round_kept += 1;
                    logits_at += 1;
                    if drafted.is_empty() {
                        draft_len = (draft_len * 2).min(DRAFT_MAX);
                    }
                } else if !drafted.is_empty() {
                    draft_len = (round_kept + 1).max(DRAFT_MIN);
                    let keep = session.cached.len() - drafted.len();
                    drafted.clear();
                    if !session.forget_after(keep, &mut batch)? {
                        speculate = false;
                    }
                }
                if vocab.is_eog(tok) {
                    break Finish::Stop;
                }
                produced += 1;
                split.push(&utf8.push(&vocab.token_to_piece(tok, false, None)), &mut emit);
                if stopped.get() {
                    break Finish::Stop;
                }
                if accepted {
                    continue;
                }
                let room = n_ctx.saturating_sub(session.cached.len() + 2);
                let draft = if speculate && !split.thinking() {
                    lookup(&session.cached, tok, room.min(draft_len))
                } else {
                    Vec::new()
                };
                if draft.is_empty() {
                    session.feed(&mut batch, &[tok])?;
                    logits_at = last_logits(&batch);
                } else {
                    n_drafted += draft.len();
                    round_kept = 0;
                    session.feed_checked(&mut batch, tok, &draft)?;
                    drafted.extend(draft);
                    logits_at = 0;
                }
                if split.thinking() {
                    thought += 1;
                    if budget.is_some_and(|b| thought >= b) {
                        let close = vocab.tokenize(FORCED_CLOSE.as_bytes(), false, true);
                        if session.cached.len() + close.len() >= n_ctx {
                            break Finish::Length;
                        }
                        session.feed(&mut batch, &close)?;
                        logits_at = last_logits(&batch);
                        // A lazy grammar waits for the thought to end, and sees only what the sampler accepts.
                        sampler.accept_many(&close);
                        split.close(&mut emit);
                    }
                }
            };
            split.finish(&mut emit);
            if !stopped.get() {
                let rest = stops.finish();
                if !rest.is_empty() {
                    on_part(Part::Answer(&rest));
                }
            }
            if std::env::var_os("LAIR_TRACE").is_some() {
                let line = serde_json::json!({
                    "trace": "engine", "prompt_tokens": prompt_tokens, "cached_tokens": cached_tokens,
                    "prompt_ms": prompt_us / 1000, "gen_ms": started.elapsed().as_millis(), "tokens": produced,
                    "drafted": n_drafted, "accepted": n_accepted,
                });
                eprintln!("{line}");
            }
            Ok(Done {
                prompt_tokens,
                completion_tokens: produced,
                finish_reason,
                cached_tokens,
                load_us,
                prompt_us,
                gen_us: started.elapsed().as_micros() as u64,
            })
        });
        self.touch(model_id);
        done
    }

    /// One vector per input, each of length 1, and the tokens read. Inputs longer than the model's
    /// context are cut to it.
    pub fn embed(&self, model_id: &str, inputs: &[String]) -> Result<(Vec<Vec<f32>>, usize)> {
        if !self.info(model_id)?.meta.embedding {
            bail!("{model_id} is not an embedding model");
        }
        let (loaded, _) = self.acquire(model_id)?;
        let out = lock(&loaded).with_dependent_mut(|model, session| {
            let n_ctx = session.ctx.n_ctx() as usize;
            let vocab = model.vocab();
            let mut batch = LlamaBatch::new(n_ctx, 1);
            let (mut vectors, mut read) = (Vec::with_capacity(inputs.len()), 0);
            for text in inputs {
                let mut tokens = vocab.tokenize(text.as_bytes(), true, false);
                tokens.truncate(n_ctx);
                if tokens.is_empty() {
                    bail!("an input to embed is empty");
                }
                read += tokens.len();
                session.ctx.clear_kv_cache();
                batch.clear();
                batch.add_sequence(&tokens, 0, false)?;
                session.ctx.decode(&mut batch)?;
                let v = session.ctx.embeddings_seq_ith(0).map_err(|_| anyhow!("{model_id} produced no embedding"))?;
                vectors.push(normalized(v));
            }
            Ok((vectors, read))
        });
        self.touch(model_id);
        out
    }

    /// Marks `id` as just used, so idle time counts from the end of a generation.
    fn touch(&self, id: &str) {
        if let Some(s) = lock(&self.slots).iter_mut().find(|s| s.id == id) {
            s.last_used = Instant::now();
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |s| s.to_string_lossy().into_owned())
}

/// `v` scaled to length 1, so a dot product of two is their cosine.
fn normalized(v: &[f32]) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm == 0.0 { v.to_vec() } else { v.iter().map(|x| x / norm).collect() }
}

/// Pairs non-Ollama models with `.gguf` projectors in their folder; Ollama models keep whatever
/// projector their manifest named and never pick up unrelated `.gguf` projectors.
fn assign_projectors(catalog: &mut [ModelInfo], from_ollama: &[bool], projectors: &[PathBuf]) {
    let gguf_paths: Vec<PathBuf> =
        catalog.iter().zip(from_ollama).filter(|(_, ollama)| !**ollama).map(|(m, _)| m.path.clone()).collect();
    for (m, &ollama) in catalog.iter_mut().zip(from_ollama) {
        if !ollama {
            m.mmproj = gguf::projector_for(&m.path, &gguf_paths, projectors);
        }
    }
}

/// Every usable model under `paths`. Files already in `known` are not probed again.
fn scan(backend: &LlamaBackend, paths: &[PathBuf], known: &[ModelInfo]) -> Vec<ModelInfo> {
    struct Candidate {
        path: PathBuf,
        id: Option<String>,
        mmproj: Option<PathBuf>,
        from_ollama: bool,
    }

    let mut files = Vec::new();
    for p in paths {
        if let Err(e) = gguf::collect_gguf(p, &mut files) {
            eprintln!("reading {}: {e}", p.display());
        }
    }
    // An earlier lair could download one as the model; hidden, the next start picks a real one.
    files.retain(|p| !gguf::is_side_file(&file_name(p)));
    files.sort();
    let (projectors, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|p| gguf::is_mmproj(&file_name(p)));
    let gguf_models = files.into_iter().map(|path| Candidate { path, id: None, mmproj: None, from_ollama: false });
    let ollama = paths.iter().flat_map(|p| ollama_store::models(p)).map(|m| Candidate {
        path: m.path,
        id: Some(m.name),
        mmproj: m.mmproj,
        from_ollama: true,
    });
    let mut catalog: Vec<ModelInfo> = Vec::new();
    let mut from_ollama: Vec<bool> = Vec::new();
    for c in gguf_models.chain(ollama) {
        let Some(id) = c.id.or_else(|| gguf::model_id(&file_name(&c.path)).map(str::to_owned)) else { continue };
        let Ok(size) = gguf::parts(&c.path).iter().map(|p| p.metadata().map(|m| m.len())).sum::<std::io::Result<u64>>()
        else {
            eprintln!("skipping {}: some of its parts are missing", c.path.display());
            continue;
        };
        if catalog.iter().any(|m| m.id == id) {
            eprintln!("skipping {}: another model is already called {id}", c.path.display());
            continue;
        }
        if let Some(m) = known.iter().find(|m| m.path == c.path) {
            catalog.push(ModelInfo { id, mmproj: c.mmproj, size, ..m.clone() });
            from_ollama.push(c.from_ollama);
            continue;
        }
        match probe(backend, &c.path) {
            Ok((thinks, meta, speech)) => {
                let (path, mmproj) = (c.path, c.mmproj);
                catalog.push(ModelInfo { id, path, thinks, mmproj, meta, size, speech, hears: false });
                from_ollama.push(c.from_ollama);
            }
            Err(e) => eprintln!("skipping {}: {e:#}", c.path.display()),
        }
    }
    assign_projectors(&mut catalog, &from_ollama, &projectors);
    for m in &mut catalog {
        m.hears = m.speech != Some(Speech::Tts) && m.mmproj.as_deref().is_some_and(speech::hears);
    }
    catalog
}

/// Reads only metadata and vocabulary: does this model think, and is it a speech model? A file that
/// neither chats (no chat template) nor embeds is not a model lair can use.
fn probe(backend: &LlamaBackend, path: &Path) -> Result<(bool, Meta, Option<Speech>)> {
    let params = LlamaModelParams::default().with_vocab_only(true);
    let model = LlamaModel::load_from_file(backend, path, &params)?;
    let meta = gguf::meta_from(|key| model.meta_val_str(key).ok(), model.n_params());
    // A TTS model has no chat template: it reads text and makes audio.
    if meta.embedding || speech::speaks(&meta.arch) {
        let speech = speech::speaks(&meta.arch).then_some(Speech::Tts);
        return Ok((false, meta, speech));
    }
    let template = model.chat_template(None).context("no built-in chat template")?;
    let in_template = template.to_str().is_ok_and(|t| t.contains(OPEN));
    let has_token = |t: &str| model.vocab().tokenize(t.as_bytes(), false, true).len() == 1;
    Ok((in_template || has_token(OPEN), meta, has_token(speech::ASR_TAG).then_some(Speech::Stt)))
}

fn render_prompt(model: &LlamaModel, msgs: &[Msg], vision: bool) -> Result<String> {
    let tmpl = model.chat_template(None).context("model has no built-in chat template")?;
    let chat = msgs
        .iter()
        .map(|m| {
            // The image encoder replaces each marker with that image's embedding, in order.
            let marks = if vision { mtmd_default_marker().repeat(m.images.len()) } else { String::new() };
            LlamaChatMessage::new(m.role.clone(), format!("{marks}{}", m.content))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(model.apply_chat_template(&tmpl, &chat, true)?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn the_idle_model_used_longest_ago_makes_room() {
        let now = Instant::now();
        let ago = |s| now - Duration::from_secs(s);
        assert_eq!(victim(&[(ago(5), false), (ago(90), true), (ago(30), false)]), Some(2), "never a busy one");
        assert_eq!(victim(&[(ago(5), true)]), None);
        assert_eq!((threads(1), threads(16), threads(128)), (1, 8, 16));
    }

    #[test]
    fn vectors_are_scaled_to_length_one() {
        let v = normalized(&[3.0, 4.0]);
        assert!((v[0] - 0.6).abs() < 1e-6 && (v[1] - 0.8).abs() < 1e-6);
        assert_eq!(normalized(&[0.0, 0.0]), [0.0, 0.0]);
    }

    #[test]
    fn ollama_projectors_are_preserved_and_isolated_from_gguf_projectors() {
        let model = |id: &str, path: &str, mmproj: Option<&str>| ModelInfo {
            id: id.into(),
            path: PathBuf::from(path),
            thinks: false,
            mmproj: mmproj.map(PathBuf::from),
            meta: Meta::default(),
            size: 100,
            speech: None,
            hears: false,
        };
        let mut catalog = vec![
            model("gemma", "/gguf/gemma-Q4_K_M.gguf", None),
            model("gemma3:4b", "/ollama/blobs/sha256-aaaa", Some("/ollama/blobs/sha256-bbbb")),
            model("qwen3:8b", "/ollama/blobs/sha256-cccc", None),
        ];
        let from_ollama = [false, true, true];
        let projectors =
            vec![PathBuf::from("/gguf/mmproj-model-f16.gguf"), PathBuf::from("/ollama/blobs/mmproj-stray-f16.gguf")];
        assign_projectors(&mut catalog, &from_ollama, &projectors);

        assert_eq!(catalog[0].mmproj, Some(PathBuf::from("/gguf/mmproj-model-f16.gguf")));
        assert_eq!(
            catalog[1].mmproj,
            Some(PathBuf::from("/ollama/blobs/sha256-bbbb")),
            "Ollama vision model keeps its manifest projector"
        );
        assert_eq!(catalog[2].mmproj, None, "Ollama text model never picks up a stray .gguf projector");
    }

    /// The one engine a test process may have (llama.cpp allows a single backend), with the models
    /// the environment names, if any.
    pub(crate) fn test_engine() -> Arc<Engine> {
        static ENGINE: std::sync::OnceLock<Arc<Engine>> = std::sync::OnceLock::new();
        ENGINE
            .get_or_init(|| {
                let paths: Vec<PathBuf> =
                    ["LAIR_TEST_MODEL", "LAIR_TEST_EMBED_MODEL", "LAIR_TEST_ASR_MODEL", "LAIR_TEST_TTS_MODEL"]
                        .iter()
                        .filter_map(std::env::var_os)
                        .map(Into::into)
                        .collect();
                Arc::new(Engine::new(&paths, Tune { ctx: Some(4096), ..Default::default() }).unwrap())
            })
            .clone()
    }

    /// Held by each test that runs a real model: they share the engine and assert on what is loaded.
    pub(crate) static REAL_MODEL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    fn test_params() -> Params {
        Params {
            temperature: 0.0,
            top_p: 1.0,
            max_tokens: 600,
            seed: None,
            reasoning: Reasoning::Off,
            top_k: 0,
            min_p: 0.0,
            repeat_penalty: 0.0,
            stop: vec![],
            grammar: None,
            grammar_triggers: vec![],
            raw: false,
            think_budget: None,
            tools: vec![],
        }
    }

    fn run(engine: &Engine, id: &str, msgs: &[Msg], p: &Params) -> (String, String, Done) {
        let (mut thought, mut answer) = (String::new(), String::new());
        let done = engine
            .generate(id, msgs, p, |part| {
                match part {
                    Part::Thinking(t) => thought.push_str(t),
                    Part::Answer(t) => answer.push_str(t),
                }
                true
            })
            .unwrap();
        (thought, answer, done)
    }

    fn chat_model(engine: &Engine) -> ModelInfo {
        engine.models().into_iter().find(|m| m.chats()).expect("LAIR_TEST_MODEL must be a chat model")
    }

    #[test]
    fn guesses_come_from_the_latest_earlier_use_of_the_same_tokens() {
        let t = |v: &[i32]| v.iter().map(|&i| LlamaToken(i)).collect::<Vec<_>>();
        // ... 1 2 3 4 [5 6 7] ... 1 2 3 + 4: the context last had 1 2 3 4 before 5 6 7.
        let cached = t(&[9, 1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3]);
        assert_eq!(lookup(&cached, LlamaToken(4), 100), t(&[5, 6, 7, 8, 1, 2, 3, 4]), "up to the end of the context");
        assert_eq!(lookup(&cached, LlamaToken(4), 2), t(&[5, 6]), "never past the room left in the context");
        assert!(lookup(&cached, LlamaToken(42), 100).is_empty(), "no repeat, no guess");
        let later = t(&[1, 2, 3, 4, 50, 0, 1, 2, 3, 4, 60, 0, 1, 2, 3]);
        assert_eq!(lookup(&later, LlamaToken(4), 1), t(&[60]), "the most recent continuation wins");
    }

    #[test]
    fn nothing_is_guessed_where_a_wrong_guess_costs_the_whole_context() {
        assert!(may_speculate(true, false, false, false));
        assert!(!may_speculate(false, false, false, false), "LAIR_SPECULATE=0");
        assert!(!may_speculate(true, true, false, false));
        assert!(!may_speculate(true, false, true, false), "Mamba, RWKV");
        assert!(!may_speculate(true, false, false, true), "Qwen3-Next, LFM2, Granite 4");
    }

    /// Lines alike but for a number invite guesses that are wrong at the number.
    #[test]
    #[ignore = "needs LAIR_TEST_MODEL=/path/to/a-hybrid-model.gguf (LFM2, Qwen3-Next…)"]
    fn a_hybrid_model_reads_its_prompt_once_however_the_reply_goes() {
        let _alone = REAL_MODEL.blocking_lock();
        let engine = &*test_engine();
        let id = chat_model(engine).id;
        let prompt: String = (1..80).map(|i| format!("step {i}: the count is now {}\n", i * i + 7)).collect();
        let ask = |content: String| [Msg { role: "user".into(), content, ..Default::default() }];
        let p = Params { raw: true, max_tokens: 24, ..test_params() };
        engine.load(&id).unwrap();
        let (_, answer, first) = run(engine, &id, &ask(prompt.clone()), &p);
        eprintln!("{answer:?} {first:?}");
        assert!(first.gen_us < first.prompt_us / 2, "24 tokens took as long as reading the prompt again: {first:?}");
        let (_, _, next) = run(engine, &id, &ask(format!("{prompt}{answer} and so on")), &p);
        assert!(next.cached_tokens > first.prompt_tokens, "the next prompt starts over: {next:?}");
    }

    #[test]
    fn thinking_stops_where_asked_and_leaves_room_for_the_answer() {
        assert_eq!(think_budget(Reasoning::Off, Some(100), 4096), None);
        assert_eq!(think_budget(Reasoning::Light, None, 4096), Some(LIGHT_BUDGET));
        assert_eq!(think_budget(Reasoning::Medium, None, 4096), Some(MEDIUM_BUDGET));
        assert_eq!(think_budget(Reasoning::Deep, None, 4096), Some(3072), "deep is bounded by max_tokens only");
        assert_eq!(think_budget(Reasoning::Deep, Some(100), 4096), Some(100), "an asked budget wins");
        assert_eq!(think_budget(Reasoning::Light, Some(1000), 4096), Some(1000));
        assert_eq!(think_budget(Reasoning::Medium, None, 1000), Some(750));
        assert_eq!(think_budget(Reasoning::Deep, Some(9000), 1000), Some(750));
        assert_eq!(think_budget(Reasoning::Deep, None, usize::MAX), Some(usize::MAX / 4 * 3), "no overflow");
    }

    #[test]
    fn the_answer_keeps_its_room_but_never_most_of_the_context() {
        assert_eq!(reserve(false, 512, 4096), 512);
        assert_eq!(reserve(false, 100_000, 4096), 1024);
        assert_eq!(reserve(false, 0, 4096), 1);
        assert_eq!(reserve(true, 512, 4096), 1, "a raw prompt keeps its old room");
    }

    #[test]
    #[ignore = "needs LAIR_TEST_MODEL=/path/to/a-chat-model.gguf"]
    fn a_prompt_too_long_is_fitted_and_its_start_reused() {
        let _alone = REAL_MODEL.blocking_lock();
        let engine = &*test_engine();
        let id = chat_model(engine).id;
        let say = |role: &str, content: String| Msg { role: role.into(), content, ..Default::default() };
        let mut msgs = vec![say("system", "Answer in one word.".into())];
        for i in 0..40 {
            msgs.push(say("user", format!("Note {i}: {}", "the quick brown fox jumps over the lazy dog. ".repeat(40))));
            msgs.push(say("assistant", "Noted.".into()));
        }
        msgs.push(say("user", "What colour is the sky?".into()));
        let p = Params { max_tokens: 8, ..test_params() };
        let (_, _, done) = run(engine, &id, &msgs, &p);
        assert!(done.prompt_tokens + 8 <= 4096 && done.completion_tokens > 0, "{done:?}");
        msgs.push(say("assistant", "Blue.".into()));
        msgs.push(say("user", "And grass?".into()));
        let (_, _, again) = run(engine, &id, &msgs, &p);
        assert!(again.cached_tokens > done.prompt_tokens / 2, "the fitted start is reused: {again:?}");
    }

    #[test]
    #[ignore = "needs LAIR_TEST_MODEL=/path/to/thinking-model.gguf"]
    fn reasoning_modes_with_a_real_model() {
        let _alone = REAL_MODEL.blocking_lock();
        let engine = &*test_engine();
        let model = chat_model(engine);
        let id = model.id.as_str();
        assert!(model.thinks, "test needs a model that thinks");
        assert!(model.meta.layers > 0 && model.meta.params > 0 && model.meta.ctx_train > 0, "{:?}", model.meta);
        let msgs = [Msg { role: "user".into(), content: "What is 2+2?".into(), ..Default::default() }];
        let base = test_params();

        let (thought, answer, done) = run(engine, id, &msgs, &base);
        assert!(thought.is_empty() && answer.contains('4'), "off: {thought:?} / {answer:?}");
        assert!(done.load_us > 0 && done.prompt_us > 0 && done.tps() > 0.0, "{done:?}");
        let (_, again, done) = run(engine, id, &msgs, &base);
        assert_eq!(again, answer, "a reused context answers like a fresh one");
        assert!(done.load_us == 0 && done.cached_tokens > 0, "{done:?}");

        let light = Params { reasoning: Reasoning::Light, max_tokens: LIGHT_BUDGET + 200, ..base.clone() };
        let (_, answer, done) = run(engine, id, &msgs, &light);
        assert!(!answer.is_empty(), "light must reach an answer within its budget");
        assert!(done.completion_tokens <= LIGHT_BUDGET + 200);

        // Even unbounded thinking leaves a quarter of max_tokens for the answer.
        let deep = Params { reasoning: Reasoning::Deep, max_tokens: 16, ..base.clone() };
        let (_, answer, done) = run(engine, id, &msgs, &deep);
        assert!(!answer.is_empty() && done.completion_tokens <= 16, "{answer:?} {done:?}");
        // Other models (an embedding one, say) may be in memory beside it.
        let loaded = engine.loaded();
        assert_eq!(loaded.iter().find(|l| l.id == id).map(|l| l.ctx), Some(4096), "{loaded:?}");
    }

    #[test]
    #[ignore = "needs LAIR_TEST_MODEL=/path/to/model.gguf"]
    fn grammar_stop_and_raw_with_a_real_model() {
        let _alone = REAL_MODEL.blocking_lock();
        let engine = &*test_engine();
        let id = chat_model(engine).id;
        let ask = |text: &str| [Msg { role: "user".into(), content: text.into(), ..Default::default() }];
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "city": { "type": "string" }, "population": { "type": "integer" } },
            "required": ["city", "population"]
        });
        let json = Params { grammar: Some(schema_grammar(&schema).unwrap()), max_tokens: 200, ..test_params() };
        let (thought, answer, _) = run(engine, &id, &ask("Describe Paris as JSON."), &json);
        let v: serde_json::Value = serde_json::from_str(&answer).unwrap_or_else(|e| panic!("{e}: {answer:?}"));
        assert!(thought.is_empty() && v["city"].is_string() && v["population"].is_i64(), "{answer}");

        let stop = Params { stop: vec!["3".into()], max_tokens: 60, ..test_params() };
        let (_, answer, done) = run(engine, &id, &ask("Count from 1 to 9, digits separated by spaces."), &stop);
        assert!(answer.contains('2') && !answer.contains('3'), "{answer:?}");
        assert_eq!(done.finish_reason, Finish::Stop);

        let raw = Params { raw: true, max_tokens: 8, ..test_params() };
        let (thought, answer, _) = run(engine, &id, &ask("The capital of France is"), &raw);
        assert!(thought.is_empty() && answer.contains("Paris"), "{answer:?}");
    }

    #[test]
    #[ignore = "needs LAIR_TEST_MODEL=/path/to/model.gguf"]
    fn the_tool_grammar_leaves_text_free_and_makes_calls_name_an_offered_tool() {
        let _alone = REAL_MODEL.blocking_lock();
        let engine = &*test_engine();
        let id = chat_model(engine).id;
        let ask = |text: &str| [Msg { role: "user".into(), content: text.into(), ..Default::default() }];
        let lazy = Params {
            grammar: Some(crate::agent::call_grammar(["list_dir"]).unwrap()),
            grammar_triggers: vec![crate::agent::OPEN.into()],
            max_tokens: 12,
            ..test_params()
        };
        let (_, answer, _) = run(engine, &id, &ask("Just say hello."), &lazy);
        assert!(answer.to_lowercase().contains("hello"), "untriggered, the answer is free: {answer:?}");
        // This model never writes the tag itself, so a word it does write shows the trigger waking a grammar.
        let wake = Params {
            grammar: Some(r#"root ::= "Paris" " is in TEXAS.""#.into()),
            grammar_triggers: vec!["Paris".into()],
            ..lazy.clone()
        };
        let (_, answer, _) = run(engine, &id, &ask("In one short sentence: where is Paris?"), &wake);
        assert!(answer.ends_with("Paris is in TEXAS."), "{answer:?}");

        // Eager, so the call comes out whatever the model's habits; it asks for `ls`, the grammar offers `list_dir`.
        let eager = Params { grammar_triggers: vec![], max_tokens: 40, ..lazy };
        let (_, answer, _) = run(engine, &id, &ask("Call the tool ls on the current folder."), &eager);
        let mut split = crate::agent::CallSplit::new([]);
        let call = split.push(&answer).into_iter().chain(split.finish()).find_map(|p| match p {
            crate::agent::Piece::Call { parsed, .. } => Some(parsed),
            crate::agent::Piece::Text(_) => None,
        });
        assert!(matches!(&call, Some(Ok(c)) if c.name == "list_dir" && c.arguments.is_object()), "{answer:?}");
    }

    #[test]
    #[ignore = "needs LAIR_TEST_MODEL=/path/to/model.gguf"]
    fn one_model_serves_two_generations_at_once() {
        let _alone = REAL_MODEL.blocking_lock();
        let engine = &*test_engine();
        let id = chat_model(engine).id;
        let msgs = [Msg { role: "user".into(), content: "Say hi.".into(), ..Default::default() }];
        let p = Params { max_tokens: 12, ..test_params() };
        std::thread::scope(|s| {
            let a = s.spawn(|| run(engine, &id, &msgs, &p).2);
            let b = s.spawn(|| run(engine, &id, &msgs, &p).2);
            assert!(a.join().unwrap().completion_tokens > 0 && b.join().unwrap().completion_tokens > 0);
        });
        let copies = |engine: &Engine| engine.loaded().iter().filter(|l| l.id == id).count();
        assert_eq!(copies(engine), 1, "they queued on one copy of the model");
        assert!(engine.unload(&id) && copies(engine) == 0);
    }

    #[test]
    #[ignore = "needs LAIR_TEST_EMBED_MODEL=/path/to/embedding-model.gguf"]
    fn embeddings_put_similar_texts_together() {
        let _alone = REAL_MODEL.blocking_lock();
        let engine = &*test_engine();
        let id = engine.models().into_iter().find(|m| m.meta.embedding).expect("an embedding model").id;
        let texts = ["How do I bake sourdough bread?", "Sourdough baking instructions", "The GPU has 12 GB of VRAM"];
        let (v, read) = engine.embed(&id, &texts.map(String::from)).unwrap();
        let cos = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        assert!(read > 10 && (cos(&v[0], &v[0]) - 1.0).abs() < 1e-3);
        assert!(cos(&v[0], &v[1]) > cos(&v[0], &v[2]) + 0.1, "{} vs {}", cos(&v[0], &v[1]), cos(&v[0], &v[2]));
    }
}
