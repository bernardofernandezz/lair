//! Cloud models with the user's own key: Anthropic's Messages API, and any OpenAI-compatible `/v1`
//! (OpenAI, OpenRouter, Groq, Together, vLLM, and Gemini's compatible endpoint). Off until the user adds
//! a provider. A provider is another kind of node: its models are named `model@provider` and run behind
//! the same streaming `generate` as local and peer models. Every request passes the egress meter, which
//! counts what was sent and received, and refuses it in airplane mode.
//!
//! The agent speaks the text tool protocol (see [`crate::agent`]); here it maps to the provider's native
//! tools and back. Tools are declared from `Params::tools`, a native call streams back as the
//! `<tool_call>` text the agent reads, and an exchange the provider itself wrote replays as its own
//! blocks (thinking signatures included). History it didn't write (a local step under hybrid routing,
//! another provider's) stays text, which every model reads.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::generation::{Done, Event, Finish, Msg, Params, Reasoning, ToolDef};
use crate::models::ModelEntry;

/// The context lair assumes a cloud model has: bigger costs more on every step, so not the 1M some offer.
pub const CTX: u32 = 131_072;
/// Exchanges remembered for replay; past it they are forgotten and replay as text.
const REPLAY_MAX: usize = 256;
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// What a failed request's body may add to its error.
const ERROR_CHARS: usize = 600;
/// What a reply that stopped halfway fails with, after the provider's name.
const CUT_OFF: &str = "closed the connection before the reply was finished; try again";
const CLOSE: &str = "</tool_call>";
/// The same inside a JSON string, so a file that mentions the tag doesn't end the call.
const ESCAPED_CLOSE: &str = "<\\/tool_call>";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Anthropic,
    /// Any OpenAI-compatible `/v1`.
    Openai,
    /// Google's OpenAI-compatible endpoint.
    Gemini,
}

impl Kind {
    fn base(self) -> &'static str {
        match self {
            Kind::Anthropic => "https://api.anthropic.com/v1",
            Kind::Openai => "https://api.openai.com/v1",
            Kind::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
        }
    }

    /// Where the key comes from when the settings hold none.
    pub fn env(self) -> &'static str {
        match self {
            Kind::Anthropic => "ANTHROPIC_API_KEY",
            Kind::Openai => "OPENAI_API_KEY",
            Kind::Gemini => "GEMINI_API_KEY",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Anthropic => "anthropic",
            Kind::Openai => "openai",
            Kind::Gemini => "gemini",
        }
    }
}

/// A cloud provider the user added. The key is kept like the Hugging Face token: in the settings, sent
/// only to `base`, shown to the UI as `true`, never logged.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Provider {
    /// Its models are called `model@name`; unset means the kind's name.
    pub name: String,
    pub kind: Kind,
    /// The API's base URL, ending in `/v1` or what stands for it; unset means the kind's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// Unset means the kind's environment variable (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`),
    /// but only for the kind's own API: another `base` gets no key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The models to offer; unset offers Anthropic's current ones, and nothing for the other kinds.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}

impl Provider {
    pub fn base(&self) -> String {
        self.base.as_deref().unwrap_or(self.kind.base()).trim_end_matches('/').to_owned()
    }

    fn key(&self) -> Option<String> {
        self.key_or(std::env::var(self.kind.env()).ok())
    }

    /// The saved key, else `env` if it is this API's: OpenAI's key is not for whatever else speaks its
    /// protocol (Groq, a vLLM on the LAN).
    fn key_or(&self, env: Option<String>) -> Option<String> {
        let key = self.key.clone().or(env.filter(|_| self.is_kinds_own()));
        key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty())
    }

    /// Whether requests go to the API the kind is named after.
    fn is_kinds_own(&self) -> bool {
        let origin = |url: &str| reqwest::Url::parse(url).ok().map(|u| u.origin());
        origin(&self.base()) == origin(self.kind.base())
    }

    pub fn host(&self) -> String {
        reqwest::Url::parse(&self.base()).ok().and_then(|u| u.host_str().map(str::to_owned)).unwrap_or_default()
    }

    pub fn models(&self) -> Vec<String> {
        match (self.models.is_empty(), self.kind) {
            (true, Kind::Anthropic) => {
                ["claude-opus-5-5", "claude-sonnet-5-5", "claude-haiku-5-5"].map(String::from).into()
            }
            _ => self.models.clone(),
        }
    }
}

/// Trims what the settings say about providers and refuses what lair could not use.
pub fn validated(providers: Vec<Provider>) -> Result<Vec<Provider>> {
    let mut out: Vec<Provider> = Vec::new();
    for mut p in providers {
        p.name = p.name.trim().to_ascii_lowercase();
        if p.name.is_empty() {
            p.name = p.kind.name().to_owned();
        }
        if !p.name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) || p.name.len() > 32 {
            bail!("provider name \"{}\" must be up to 32 letters, digits, - _ or .", p.name);
        }
        if out.iter().any(|o| o.name == p.name) {
            bail!("two providers are named \"{}\"; give one another name", p.name);
        }
        p.base = p.base.map(|b| b.trim().to_owned()).filter(|b| !b.is_empty());
        if p.base.as_deref().is_some_and(|b| !(b.starts_with("https://") || b.starts_with("http://"))) {
            bail!("the base URL of {} must start with https:// or http://", p.name);
        }
        p.key = p.key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty());
        p.models = p.models.iter().map(|m| m.trim().to_owned()).filter(|m| !m.is_empty()).collect();
        if p.models.iter().any(|m| m.contains('@') || m.contains(char::is_whitespace)) {
            bail!("a model name of {} has an @ or a space", p.name);
        }
        if p.models().is_empty() {
            bail!("name at least one model for {}", p.name);
        }
        out.push(p);
    }
    Ok(out)
}

/// One reply a provider wrote, to send back as it was.
struct Exchange {
    /// What it answered ([`histories`]): a thinking block is only valid after that same history.
    after: u64,
    message: Value,
}

/// Exchanges by who wrote them ([`writer`]) and the assistant message the agent made of them
/// (`{text}{call}`), oldest first: the same call made twice has an id for each time.
type Replay = HashMap<(String, String), Vec<Exchange>>;

/// Who writes a reply: another provider can't read its blocks, nor another model its thinking.
fn writer(p: &Provider, model: &str) -> String {
    format!("{model}@{} {} {}", p.name, p.kind.name(), p.base())
}

/// The cloud providers in use, and what their own replies looked like, for replaying them.
pub struct Cloud {
    providers: RwLock<Vec<Provider>>,
    http: reqwest::Client,
    replay: std::sync::Arc<Mutex<Replay>>,
    /// Providers used this session, so the first use can be shown.
    used: Mutex<std::collections::HashSet<String>>,
}

impl Default for Cloud {
    fn default() -> Self {
        Self {
            providers: RwLock::default(),
            http: crate::net::provider_client(),
            replay: Default::default(),
            used: Default::default(),
        }
    }
}

impl Cloud {
    pub fn set(&self, providers: Vec<Provider>) {
        *self.providers.write().unwrap() = providers;
    }

    pub fn models(&self) -> Vec<ModelEntry> {
        self.providers
            .read()
            .unwrap()
            .iter()
            .flat_map(|p| {
                p.models().into_iter().map(|m| ModelEntry {
                    id: format!("{m}@{}", p.name),
                    node: Some(p.name.clone()),
                    cloud: true,
                    thinks: p.kind == Kind::Anthropic,
                    ctx: CTX,
                    ..Default::default()
                })
            })
            .collect()
    }

    /// Splits `model@provider` and finds the provider, if it is one the user added.
    pub fn locate(&self, id: &str) -> Option<(Provider, String)> {
        let (model, name) = id.rsplit_once('@')?;
        let p = self.providers.read().unwrap().iter().find(|p| p.name == name)?.clone();
        p.models().iter().any(|m| m == model).then(|| (p, model.to_owned()))
    }

    /// The host `id` would reach, when it is a cloud model this session has not used yet; marks it used.
    pub fn first_use(&self, id: &str) -> Option<String> {
        let (p, _) = self.locate(id)?;
        self.used.lock().unwrap().insert(p.name.clone()).then(|| p.host())
    }

    /// Generates on the provider. Dropping the receiver stops it.
    pub fn generate(
        &self,
        p: Provider,
        model: String,
        msgs: Vec<Msg>,
        params: Params,
    ) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let (http, replay) = (self.http.clone(), self.replay.clone());
        tokio::spawn(async move {
            let id = format!("{model}@{}", p.name);
            let mut run = Run {
                tx,
                replay,
                writer: writer(&p, &model),
                after: histories(&msgs, &params.tools)[msgs.len()],
                text: String::new(),
                called: false,
                usage: Usage::default(),
                first: None,
            };
            let started = Instant::now();
            let result = match p.kind {
                Kind::Anthropic => run.anthropic(&http, &p, &model, &msgs, &params).await,
                Kind::Openai | Kind::Gemini => run.openai(&http, &p, &model, &msgs, &params).await,
            };
            let u = run.usage;
            // A reply stopped before the provider said how long it was: about 4 characters per token.
            let output = if u.output > 0 { u.output } else { run.text.len() / 4 };
            if u.input > 0 || output > 0 {
                crate::cost::record(&id, true, u.input, u.cached, output);
            }
            let message = match result {
                Ok(finish) => {
                    let gen_us = run.first.map_or(0, |f| started.elapsed().saturating_sub(f).as_micros() as u64);
                    let done = Done {
                        prompt_tokens: u.input,
                        completion_tokens: output,
                        finish_reason: finish,
                        cached_tokens: u.cached,
                        gen_us,
                        ..Default::default()
                    };
                    let _ = run.tx.send(Event::Done(done));
                    return;
                }
                Err(e) => format!("{e:#}"),
            };
            let _ = run.tx.send(Event::Failed { message });
        });
        rx
    }
}

#[derive(Default)]
struct Usage {
    input: usize,
    cached: usize,
    output: usize,
}

/// One generation on a provider, streamed to `tx`.
struct Run {
    tx: mpsc::UnboundedSender<Event>,
    replay: std::sync::Arc<Mutex<Replay>>,
    writer: String,
    /// The history this generation answers ([`histories`]).
    after: u64,
    /// Answer text sent so far: with the call, the key its replay is kept under.
    text: String,
    /// A tool call was sent; the receiver may go away now, but the stream is read on for its token count.
    called: bool,
    usage: Usage,
    /// When the first token arrived, after the start.
    first: Option<Duration>,
}

/// The `<tool_call>` text the agent reads for a native call.
fn call_text(name: &str, arguments: &Value) -> String {
    let call = json!({ "name": name, "arguments": arguments }).to_string();
    format!("{}{}{CLOSE}", crate::agent::OPEN, call.replace(CLOSE, ESCAPED_CLOSE))
}

/// The same for a call whose arguments aren't valid JSON, usually because the length limit cut them. It
/// stays unclosed: the agent then reads it when the generation ends, when it knows that it was cut.
fn broken_call_text(name: &str, arguments: &str) -> String {
    let arguments = arguments.replace(CLOSE, ESCAPED_CLOSE);
    format!("{}{{\"name\":{},\"arguments\":{arguments}", crate::agent::OPEN, json!(name))
}

/// Splits server-sent events out of `buf`, leaving a partial one there; each item is a frame's joined
/// `data:` lines. Bytes, because the network may split a character.
fn frames(buf: &mut Vec<u8>) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
        let frame: Vec<u8> = buf.drain(..end + 2).collect();
        let frame = String::from_utf8_lossy(&frame);
        let data: Vec<&str> =
            frame.lines().filter_map(|l| l.strip_prefix("data:")).map(|d| d.strip_prefix(' ').unwrap_or(d)).collect();
        if !data.is_empty() {
            out.push(data.join("\n"));
        }
    }
    out
}

fn cut(s: &str) -> String {
    s.chars().take(ERROR_CHARS).collect()
}

/// What a provider's `error` object (or plain string) says.
fn reason(error: &Value) -> String {
    cut(&error["message"].as_str().or(error.as_str()).map_or_else(|| error.to_string(), str::to_owned))
}

impl Run {
    /// Sends to the agent. `false` once it went away and nothing more needs reading.
    fn send(&mut self, event: Event, started: Instant) -> bool {
        self.first.get_or_insert_with(|| started.elapsed());
        self.tx.send(event).is_ok() || self.called
    }

    /// Keeps the provider's own `message` for the call the agent reads as `raw`.
    fn remember(&self, raw: &str, message: Value) {
        let mut replay = self.replay.lock().unwrap();
        if replay.values().map(Vec::len).sum::<usize>() >= REPLAY_MAX {
            // All of them: a thinking block is refused when the replies before it turn into text.
            replay.clear();
        }
        let key = (self.writer.clone(), format!("{}{raw}", self.text));
        replay.entry(key).or_default().push(Exchange { after: self.after, message });
    }

    /// POSTs `body` to the provider and returns the streaming response, counted by the egress meter.
    async fn post(&self, req: reqwest::RequestBuilder, p: &Provider, body: &Value) -> Result<reqwest::Response> {
        let body = serde_json::to_vec(body)?;
        crate::egress::cloud(&p.host(), body.len())?;
        let resp = req
            .header("content-type", "application/json")
            .body(body)
            .timeout(Duration::from_secs(3600))
            .send()
            .await
            .with_context(|| format!("couldn't reach {}", p.host()))?;
        let status = resp.status();
        if let Some(to) = resp.headers().get("location").filter(|_| status.is_redirection()) {
            let to = cut(&String::from_utf8_lossy(to.as_bytes()));
            bail!("{} redirects to {to}; if you trust that address, set it as the base URL", p.name);
        }
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            crate::egress::cloud_received(&p.host(), text.len());
            bail!("{} answered {status}: {}", p.name, cut(&text));
        }
        Ok(resp)
    }

    /// Reads the stream, handing each event's data to `on` until it says the generation ended. `false`
    /// when the stream ended without saying so.
    async fn read(
        &mut self,
        mut resp: reqwest::Response,
        host: &str,
        mut on: impl FnMut(&mut Self, Value) -> Result<bool>,
    ) -> Result<bool> {
        let mut buf = Vec::new();
        loop {
            let chunk = resp.chunk().await.with_context(|| format!("the connection to {host} broke off"))?;
            match &chunk {
                Some(chunk) => {
                    crate::egress::cloud_received(host, chunk.len());
                    buf.extend(chunk.iter().filter(|b| **b != b'\r'));
                }
                // The last event may lack its blank line.
                None => buf.extend(b"\n\n"),
            }
            for data in frames(&mut buf) {
                if data == "[DONE]" {
                    return Ok(true);
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else { continue };
                if !on(self, v)? {
                    return Ok(true);
                }
            }
            if chunk.is_none() {
                return Ok(false);
            }
        }
    }

    async fn anthropic(
        &mut self,
        http: &reqwest::Client,
        p: &Provider,
        model: &str,
        msgs: &[Msg],
        params: &Params,
    ) -> Result<Finish> {
        let key = p.key().with_context(|| {
            let or = if p.is_kinds_own() { format!(" or set {}", p.kind.env()) } else { String::new() };
            format!("no API key for {}: add one in Settings{or}", p.name)
        })?;
        let (system, messages) = anthropic_messages(msgs, self.native(msgs, params));
        let effort = match params.reasoning {
            Reasoning::Off | Reasoning::Light => "low",
            Reasoning::Medium => "medium",
            Reasoning::Deep => "high",
        };
        // shortcut: adaptive thinking and effort are Claude 4.6+; an older model answers 400. Add per-model
        // settings if someone needs one.
        let mut body = json!({
            "model": model,
            "max_tokens": params.max_tokens,
            "stream": true,
            "messages": messages,
            "thinking": { "type": "adaptive", "display": "summarized" },
            "output_config": { "effort": effort },
            "cache_control": { "type": "ephemeral" },
        });
        if !system.is_empty() {
            body["system"] = system.into();
        }
        if !params.tools.is_empty() {
            let tools: Vec<Value> = params
                .tools
                .iter()
                .map(|t| json!({ "name": t.name, "description": t.description, "input_schema": { "type": "object" } }))
                .collect();
            body["tools"] = tools.into();
            body["tool_choice"] = json!({ "type": "auto", "disable_parallel_tool_use": true });
        }
        if !params.stop.is_empty() {
            body["stop_sequences"] = json!(params.stop);
        }
        let req = http
            .post(format!("{}/messages", p.base()))
            .header("x-api-key", key)
            .header("anthropic-version", ANTHROPIC_VERSION);
        let resp = self.post(req, p, &body).await?;
        let started = Instant::now();
        let mut blocks: Vec<Value> = Vec::new();
        let mut current = Value::Null;
        let mut input_json = String::new();
        let mut finish = Finish::Stop;
        let ended = self
            .read(resp, &p.host(), |run, v| {
                match v["type"].as_str().unwrap_or_default() {
                    "message_start" => {
                        let u = &v["message"]["usage"];
                        let n = |k: &str| u[k].as_u64().unwrap_or(0) as usize;
                        run.usage.cached = n("cache_read_input_tokens");
                        run.usage.input = n("input_tokens") + run.usage.cached + n("cache_creation_input_tokens");
                    }
                    "content_block_start" => {
                        current = v["content_block"].clone();
                        input_json.clear();
                    }
                    "content_block_delta" => {
                        let d = &v["delta"];
                        let append = |block: &mut Value, field: &str, s: &str| {
                            let old = block[field].as_str().unwrap_or_default();
                            block[field] = format!("{old}{s}").into();
                        };
                        match d["type"].as_str().unwrap_or_default() {
                            "text_delta" => {
                                let t = d["text"].as_str().unwrap_or_default();
                                append(&mut current, "text", t);
                                run.text.push_str(t);
                                return Ok(run.send(Event::Answer { text: t.to_owned() }, started));
                            }
                            "thinking_delta" => {
                                let t = d["thinking"].as_str().unwrap_or_default();
                                append(&mut current, "thinking", t);
                                return Ok(run.send(Event::Thinking { text: t.to_owned() }, started));
                            }
                            "signature_delta" => {
                                append(&mut current, "signature", d["signature"].as_str().unwrap_or_default())
                            }
                            "input_json_delta" => input_json.push_str(d["partial_json"].as_str().unwrap_or_default()),
                            _ => {}
                        }
                    }
                    "content_block_stop" => {
                        let mut block = std::mem::take(&mut current);
                        if block["type"] == "tool_use" {
                            if run.called {
                                return Ok(true); // one tool per step
                            }
                            let name = block["name"].as_str().unwrap_or_default().to_owned();
                            let input = if input_json.trim().is_empty() { "{}" } else { &input_json };
                            let raw = match serde_json::from_str::<Value>(input) {
                                Ok(input) => {
                                    let raw = call_text(&name, &input);
                                    block["input"] = input;
                                    blocks.push(block);
                                    run.remember(&raw, Value::Array(blocks.clone()));
                                    raw
                                }
                                Err(_) => broken_call_text(&name, input),
                            };
                            run.called = true;
                            run.send(Event::Answer { text: raw }, started);
                        } else if !block.is_null() {
                            blocks.push(block);
                        }
                    }
                    "message_delta" => {
                        if let Some(n) = v["usage"]["output_tokens"].as_u64() {
                            run.usage.output = n as usize;
                        }
                        match v["delta"]["stop_reason"].as_str().unwrap_or_default() {
                            "max_tokens" | "model_context_window_exceeded" => finish = Finish::Length,
                            "refusal" => {
                                let d = &v["delta"]["stop_details"];
                                let why = d["explanation"].as_str().or(d["category"].as_str());
                                bail!(
                                    "{} declined to answer{}",
                                    p.name,
                                    why.map(|w| format!(": {}", cut(w))).unwrap_or_default()
                                );
                            }
                            _ => {}
                        }
                    }
                    "message_stop" => return Ok(false),
                    "error" => bail!("{} failed: {}", p.name, reason(&v["error"])),
                    _ => {}
                }
                Ok(true)
            })
            .await?;
        if !ended {
            bail!("{} {CUT_OFF}", p.name);
        }
        Ok(finish)
    }

    async fn openai(
        &mut self,
        http: &reqwest::Client,
        p: &Provider,
        model: &str,
        msgs: &[Msg],
        params: &Params,
    ) -> Result<Finish> {
        let key = p.key();
        let messages = openai_messages(msgs, self.native(msgs, params));
        // Sampling stays at the provider's defaults: reasoning models refuse anything else.
        let mut body = json!({
            "model": model,
            "stream": true,
            "stream_options": { "include_usage": true },
            "messages": messages,
        });
        // OpenAI's reasoning models take only the newer name; other compatible servers know the older one.
        let limit = if p.host() == "api.openai.com" { "max_completion_tokens" } else { "max_tokens" };
        body[limit] = params.max_tokens.into();
        if !params.tools.is_empty() {
            let tools: Vec<Value> = params
                .tools
                .iter()
                .map(|t| {
                    json!({ "type": "function", "function": {
                        "name": t.name, "description": t.description, "parameters": { "type": "object" } } })
                })
                .collect();
            body["tools"] = tools.into();
            if p.kind == Kind::Openai {
                body["parallel_tool_calls"] = false.into();
            }
        }
        if !params.stop.is_empty() {
            body["stop"] = json!(params.stop);
        }
        let mut req = http.post(format!("{}/chat/completions", p.base()));
        // A local vLLM or similar may need no key.
        if let Some(k) = key {
            req = req.bearer_auth(k);
        }
        let resp = self.post(req, p, &body).await?;
        let started = Instant::now();
        let (mut call_id, mut call_name, mut call_args) = (String::new(), String::new(), String::new());
        let mut call_index: Option<u64> = None;
        let mut call_extra = Value::Null;
        let mut another_call = false;
        let mut finish: Option<Finish> = None;
        let ended = self
            .read(resp, &p.host(), |run, v| {
                if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                    run.usage.input = u["prompt_tokens"].as_u64().unwrap_or(0) as usize;
                    run.usage.cached = u["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0) as usize;
                    run.usage.output = u["completion_tokens"].as_u64().unwrap_or(0) as usize;
                }
                // The answer is already 200 by now, so a server that fails says so in the stream.
                if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                    bail!("{} failed: {}", p.name, reason(e));
                }
                let Some(choice) = v["choices"].get(0) else { return Ok(true) };
                let d = &choice["delta"];
                // Providers that show reasoning name it either way.
                if let Some(t) = d["reasoning_content"].as_str().or(d["reasoning"].as_str()).filter(|t| !t.is_empty())
                    && !run.send(Event::Thinking { text: t.to_owned() }, started)
                {
                    return Ok(false);
                }
                if let Some(t) = d["content"].as_str().filter(|t| !t.is_empty()) {
                    run.text.push_str(t);
                    if !run.send(Event::Answer { text: t.to_owned() }, started) {
                        return Ok(false);
                    }
                }
                for c in d["tool_calls"].as_array().into_iter().flatten() {
                    let index = c["index"].as_u64().unwrap_or(0);
                    if *call_index.get_or_insert(index) != index {
                        continue; // one tool per step
                    }
                    let id = c["id"].as_str().unwrap_or_default();
                    let name = c["function"]["name"].as_str().unwrap_or_default();
                    // Gemini's parallel calls may share an index, or come without one: there a name or a new
                    // id after whole arguments starts another call. Before that it doesn't: some servers make
                    // up an id for every chunk.
                    let new = !name.is_empty() || !id.is_empty() && !call_id.is_empty() && id != call_id;
                    another_call |= new && serde_json::from_str::<Value>(&call_args).is_ok();
                    if another_call {
                        continue;
                    }
                    // Some servers repeat the id and the name in every chunk.
                    if call_id.is_empty() {
                        call_id.push_str(id);
                    }
                    if call_name.is_empty() {
                        call_name.push_str(name);
                    }
                    call_args.push_str(c["function"]["arguments"].as_str().unwrap_or_default());
                    if call_extra.is_null() {
                        call_extra = c["extra_content"].clone();
                    }
                }
                match choice["finish_reason"].as_str().unwrap_or_default() {
                    "" => {}
                    "length" => finish = Some(Finish::Length),
                    "error" => bail!("{} failed while it was answering", p.name),
                    // Gemini adds why: `content_filter: SAFETY`.
                    r if r.starts_with("content_filter") => bail!("{} stopped the reply: {}", p.name, cut(r)),
                    _ => finish = Some(Finish::Stop),
                }
                Ok(true)
            })
            .await?;
        // Not every server sends [DONE].
        if !ended && finish.is_none() {
            bail!("{} {CUT_OFF}", p.name);
        }
        let finish = finish.unwrap_or_default();
        if !call_name.is_empty() {
            if call_args.trim().is_empty() && finish != Finish::Length {
                call_args = "{}".into();
            }
            let raw = match serde_json::from_str::<Value>(&call_args) {
                Ok(arguments) => {
                    let raw = call_text(&call_name, &arguments);
                    let id = if call_id.is_empty() { format!("call_{}", crate::util::random_id()) } else { call_id };
                    let content = (!self.text.is_empty()).then(|| self.text.clone());
                    let mut call = json!({ "id": id, "type": "function",
                        "function": { "name": call_name, "arguments": call_args } });
                    // Gemini's thought signature: it refuses a call that comes back without it.
                    if !call_extra.is_null() {
                        call["extra_content"] = call_extra;
                    }
                    self.remember(&raw, json!({ "role": "assistant", "content": content, "tool_calls": [call] }));
                    raw
                }
                Err(_) => broken_call_text(&call_name, &call_args),
            };
            self.called = true;
            self.send(Event::Answer { text: raw }, started);
        }
        Ok(finish)
    }

    fn native(&self, msgs: &[Msg], params: &Params) -> Vec<Option<Value>> {
        native(msgs, &self.writer, &params.tools, &self.replay.lock().unwrap())
    }
}

/// A hash of everything before each message, tools included, and last of the whole history.
fn histories(msgs: &[Msg], tools: &[ToolDef]) -> Vec<u64> {
    let mut h = DefaultHasher::new();
    tools.iter().for_each(|t| (&t.name, &t.description).hash(&mut h));
    let mut out = vec![h.finish()];
    for m in msgs {
        (&m.role, &m.content).hash(&mut h);
        out.push(h.finish());
    }
    out
}

/// For each of `msgs`, the message `writer` itself sent for it; `None` goes as text.
///
/// The same call may be there several times, and a provider refuses two with one id. So each takes the
/// exchange that answered the very history before it; when that history changed (old results shortened,
/// a new turn), the newest exchanges go to the last messages, without the thinking only that history allows.
fn native(msgs: &[Msg], writer: &str, tools: &[ToolDef], replay: &Replay) -> Vec<Option<Value>> {
    let after = histories(msgs, tools);
    let mine = replay.iter().filter(|((w, _), _)| w == writer);
    let mut left: HashMap<&str, Vec<&Exchange>> =
        mine.map(|((_, said), exchanges)| (said.as_str(), exchanges.iter().collect())).collect();
    let mut out = vec![None; msgs.len()];
    for exact in [true, false] {
        for i in (0..msgs.len()).rev() {
            // A call needs the result that comes in the next message.
            let answered = msgs.get(i + 1).is_some_and(|m| m.role == "user" && !m.content.is_empty());
            if out[i].is_some() || msgs[i].role != "assistant" || !answered {
                continue;
            }
            let Some(left) = left.get_mut(msgs[i].content.as_str()) else { continue };
            let Some(at) = left.iter().rposition(|e| !exact || e.after == after[i]) else { continue };
            let mut message = left.remove(at).message.clone();
            if let Some(blocks) = message.as_array_mut().filter(|_| !exact) {
                blocks.retain(|b| b["type"] != "thinking" && b["type"] != "redacted_thinking");
            }
            out[i] = Some(message);
        }
    }
    out
}

/// The ids of the tool calls in a replayed assistant message, whose results come in the next user message.
fn call_ids(message: &Value) -> Vec<String> {
    let blocks = message.as_array().or(message["tool_calls"].as_array());
    let id =
        |b: &Value| b["id"].as_str().filter(|_| b["type"] == "tool_use" || b["type"] == "function").map(str::to_owned);
    blocks.into_iter().flatten().filter_map(id).collect()
}

/// lair's messages as Anthropic's `system` and `messages`, its own ones ([`native`]) as it wrote them.
fn anthropic_messages(msgs: &[Msg], own: Vec<Option<Value>>) -> (String, Vec<Value>) {
    let system: Vec<&str> = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect();
    let mut out: Vec<Value> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for (m, own) in msgs.iter().zip(own).filter(|(m, _)| m.role != "system" && !m.content.is_empty()) {
        let msg = match (m.role.as_str(), own) {
            ("assistant", Some(blocks)) => {
                pending = call_ids(&blocks);
                json!({ "role": "assistant", "content": blocks })
            }
            ("user", _) if !pending.is_empty() => {
                let results: Vec<Value> = std::mem::take(&mut pending)
                    .into_iter()
                    .map(|id| json!({ "type": "tool_result", "tool_use_id": id, "content": m.content }))
                    .collect();
                json!({ "role": "user", "content": results })
            }
            (role, _) => {
                pending.clear();
                // Same side twice (a replayed reply followed by text): join them, the API wants turns to alternate.
                if let Some(last) = out.last_mut().filter(|l| l["role"] == role && l["content"].is_string()) {
                    last["content"] = format!("{}\n{}", last["content"].as_str().unwrap_or_default(), m.content).into();
                    continue;
                }
                json!({ "role": role, "content": m.content })
            }
        };
        out.push(msg);
    }
    (system.join("\n\n"), out)
}

/// lair's messages as an OpenAI-compatible `messages`, the provider's own ones ([`native`]) as it wrote them.
fn openai_messages(msgs: &[Msg], own: Vec<Option<Value>>) -> Vec<Value> {
    let mut out = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for (m, own) in msgs.iter().zip(own) {
        match (m.role.as_str(), own) {
            ("assistant", Some(message)) => {
                pending = call_ids(&message);
                out.push(message);
            }
            ("user", _) if !pending.is_empty() => {
                for id in std::mem::take(&mut pending) {
                    out.push(json!({ "role": "tool", "tool_call_id": id, "content": m.content }));
                }
            }
            (role, _) => {
                pending.clear();
                out.push(json!({ "role": role, "content": m.content }));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, content: &str) -> Msg {
        Msg { role: role.into(), content: content.into(), ..Default::default() }
    }

    #[test]
    fn providers_get_their_kinds_defaults_and_bad_ones_are_refused() {
        let ok = validated(vec![Provider { kind: Kind::Anthropic, ..Default::default() }]).unwrap();
        assert_eq!(
            (ok[0].name.as_str(), ok[0].base(), ok[0].host()),
            ("anthropic", "https://api.anthropic.com/v1".into(), "api.anthropic.com".into())
        );
        assert_eq!(ok[0].models().len(), 3);
        assert!(validated(vec![Provider { kind: Kind::Openai, ..Default::default() }]).is_err(), "no models named");
        let two = Provider { kind: Kind::Anthropic, ..Default::default() };
        assert!(validated(vec![two.clone(), two]).is_err(), "same name twice");
        let bad = Provider {
            kind: Kind::Gemini,
            base: Some("ftp://x".into()),
            models: vec!["g".into()],
            ..Default::default()
        };
        assert!(validated(vec![bad]).is_err());
    }

    #[test]
    fn models_are_named_after_their_provider_and_located_by_it() {
        let c = Cloud::default();
        let groq = Provider {
            name: "groq".into(),
            kind: Kind::Openai,
            base: Some("https://api.groq.com/openai/v1/".into()),
            models: vec!["llama-3.3-70b".into()],
            ..Default::default()
        };
        c.set(vec![groq]);
        let m = &c.models()[0];
        assert_eq!((m.id.as_str(), m.node.as_deref(), m.cloud), ("llama-3.3-70b@groq", Some("groq"), true));
        let (p, model) = c.locate("llama-3.3-70b@groq").unwrap();
        assert_eq!((p.base(), model.as_str()), ("https://api.groq.com/openai/v1".into(), "llama-3.3-70b"));
        assert!(c.locate("other@groq").is_none() && c.locate("llama-3.3-70b").is_none());
        assert_eq!(c.first_use("llama-3.3-70b@groq").as_deref(), Some("api.groq.com"));
        assert_eq!(c.first_use("llama-3.3-70b@groq"), None, "only the first time");
    }

    #[test]
    fn server_sent_events_split_even_across_chunks() {
        let mut buf = b"event: a\ndata: {\"x\":1}\n\ndata: [DONE]\n\ndata: {\"y\"".to_vec();
        assert_eq!(frames(&mut buf), ["{\"x\":1}", "[DONE]"]);
        assert_eq!(buf, b"data: {\"y\"");
    }

    #[test]
    fn a_character_split_between_chunks_stays_whole() {
        let text = "data: Olá, ação 你好 🙂\n\n";
        for at in 0..text.len() {
            let mut buf = text.as_bytes()[..at].to_vec();
            let mut got = frames(&mut buf);
            buf.extend(&text.as_bytes()[at..]);
            got.extend(frames(&mut buf));
            assert_eq!(got, ["Olá, ação 你好 🙂"], "split at byte {at}");
        }
    }

    /// What `writer` answered to each history (`after`), for the assistant message `said`.
    fn replay_of(writer: &str, said: &str, exchanges: &[(u64, Value)]) -> Replay {
        let exchanges = exchanges.iter().map(|(after, m)| Exchange { after: *after, message: m.clone() }).collect();
        HashMap::from([((writer.to_owned(), said.to_owned()), exchanges)])
    }

    #[test]
    fn the_environments_key_goes_only_to_the_api_it_is_for() {
        let p = |kind, base: Option<&str>, key: Option<&str>| Provider {
            kind,
            base: base.map(Into::into),
            key: key.map(Into::into),
            ..Default::default()
        };
        let env = || Some("sk-env".to_owned());
        assert_eq!(p(Kind::Openai, None, None).key_or(env()).as_deref(), Some("sk-env"));
        let own = p(Kind::Openai, Some("https://api.openai.com/v1/"), None);
        assert_eq!(own.key_or(env()).as_deref(), Some("sk-env"));
        for base in [
            "http://gpu-box:8000/v1",
            "https://api.groq.com/openai/v1",
            "http://api.openai.com/v1",
            "https://api.openai.com:8443/v1",
        ] {
            assert_eq!(p(Kind::Openai, Some(base), None).key_or(env()), None, "{base}");
            assert_eq!(p(Kind::Openai, Some(base), Some("gsk")).key_or(env()).as_deref(), Some("gsk"), "{base}");
        }
        assert_eq!(p(Kind::Anthropic, None, Some("sk-ant")).key_or(env()).as_deref(), Some("sk-ant"));
    }

    #[test]
    fn the_same_call_made_twice_keeps_an_id_for_each_time() {
        let call = call_text("run_command", &json!({ "command": "cargo test" }));
        let said = |id: &str| {
            json!([
                { "type": "thinking", "thinking": id, "signature": "sig" },
                { "type": "tool_use", "id": id, "name": "run_command", "input": { "command": "cargo test" } },
            ])
        };
        let mut msgs = vec![msg("system", "s"), msg("user", "fix it")];
        let mut exchanges = Vec::new();
        for id in ["toolu_1", "toolu_2"] {
            exchanges.push((*histories(&msgs, &[]).last().unwrap(), said(id)));
            msgs.extend([msg("assistant", &call), msg("user", &format!("result of {id}"))]);
        }
        // The same call in another conversation, later.
        exchanges.push((7, said("toolu_other")));
        let replay = replay_of("me", &call, &exchanges);
        let sent = |msgs: &[Msg], replay: &Replay| anthropic_messages(msgs, native(msgs, "me", &[], replay)).1;
        let out = sent(&msgs, &replay);
        assert_eq!((&out[1]["content"], &out[3]["content"]), (&said("toolu_1"), &said("toolu_2")));
        for (i, id) in [(2, "toolu_1"), (4, "toolu_2")] {
            let result = json!([{ "type": "tool_result", "tool_use_id": id, "content": format!("result of {id}") }]);
            assert_eq!(out[i]["content"], result);
        }

        // The history changed (the first result was shortened to fit): the second reply's thinking was bound
        // to the old one and goes; an older call nobody remembers is text, and no id is there twice.
        msgs[3].content = "[left out]".into();
        msgs.splice(1..1, [msg("user", "before"), msg("assistant", &call), msg("user", "old result")]);
        let out = sent(&msgs, &replay_of("me", &call, &exchanges[..2]));
        let text = serde_json::to_string(&out).unwrap();
        assert!(out[1]["content"].is_string(), "{text}");
        assert_eq!(out[3]["content"], json!([said("toolu_1")[1]]));
        assert_eq!(out[5]["content"], json!([said("toolu_2")[1]]));
        assert_eq!(text.matches("\"id\":\"toolu_").count(), 2);
    }

    #[test]
    fn a_call_another_provider_wrote_goes_as_text() {
        let call = call_text("list_dir", &json!({}));
        let msgs = [msg("user", "look"), msg("assistant", &call), msg("user", "a.rs")];
        let after = histories(&msgs, &[])[1];
        let p = |name: &str, kind| Provider { name: name.into(), kind, ..Default::default() };
        let (claude, gpt) = (p("anthropic", Kind::Anthropic), p("openai", Kind::Openai));
        let blocks = json!([{ "type": "tool_use", "id": "toolu_1", "name": "list_dir", "input": {} }]);
        let replay = replay_of(&writer(&claude, "m"), &call, &[(after, blocks)]);
        let out = openai_messages(&msgs, native(&msgs, &writer(&gpt, "m"), &[], &replay));
        assert!(out.iter().all(|m| m["role"].is_string() && m["content"].is_string()), "{out:?}");
        let message =
            json!({ "role": "assistant", "content": null, "tool_calls": [{ "id": "c", "type": "function" }] });
        let replay = replay_of(&writer(&gpt, "m"), &call, &[(after, message)]);
        let (_, out) = anthropic_messages(&msgs, native(&msgs, &writer(&claude, "m"), &[], &replay));
        assert!(out.iter().all(|m| m["content"].is_string()), "{out:?}");
        assert_ne!(writer(&claude, "a"), writer(&claude, "b"), "a model can't read another's thinking");
    }

    /// What the fake provider got: each request's headers and JSON body.
    type Asked = std::sync::Arc<Mutex<Vec<(axum::http::HeaderMap, Value)>>>;

    /// A provider on this machine that answers with `replies` in turn (status, `location`, body), closing
    /// each stream cleanly where its body ends.
    async fn fake(kind: Kind, replies: Vec<(u16, &str, String)>) -> (Provider, Asked) {
        let asked = Asked::default();
        let log = asked.clone();
        let replies: Vec<_> = replies.into_iter().map(|(status, to, body)| (status, to.to_owned(), body)).collect();
        let replies = std::sync::Arc::new(Mutex::new(replies));
        let app = axum::Router::new().fallback(move |headers: axum::http::HeaderMap, body: String| {
            log.lock().unwrap().push((headers, serde_json::from_str(&body).unwrap_or_default()));
            let (status, location, body) = replies.lock().unwrap().remove(0);
            async move {
                let mut resp = axum::http::Response::builder().status(status);
                if !location.is_empty() {
                    resp = resp.header("location", location);
                }
                resp.body(axum::body::Body::from(body)).unwrap()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Some(format!("http://{}/v1", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, app).await });
        (Provider { name: "fake".into(), kind, base, key: Some("sk-test".into()), models: vec!["m".into()] }, asked)
    }

    fn ok(events: &[Value]) -> (u16, &'static str, String) {
        (200, "", events.iter().map(|e| format!("data: {e}\n\n")).collect())
    }

    async fn run(c: &Cloud, p: &Provider, msgs: &[Msg]) -> Vec<Event> {
        let tools = vec![ToolDef { name: "write_file".into(), ..Default::default() }];
        let mut rx = c.generate(p.clone(), "m".into(), msgs.to_vec(), Params { tools, ..Default::default() });
        let mut out = Vec::new();
        while let Some(e) = rx.recv().await {
            out.push(e);
        }
        out
    }

    fn answer(events: &[Event]) -> String {
        events.iter().filter_map(|e| if let Event::Answer { text } = e { Some(text.as_str()) } else { None }).collect()
    }

    /// How it ended: the finish reason, or the failure.
    fn end(events: &[Event]) -> Result<Finish, String> {
        match events.last() {
            Some(Event::Done(d)) => Ok(d.finish_reason),
            Some(Event::Failed { message }) => Err(message.clone()),
            other => panic!("not an ending: {other:?}"),
        }
    }

    /// The calls the agent reads, as it does: piece by piece, then what is left at the end.
    fn calls(events: &[Event]) -> Vec<Result<crate::agent::Call, String>> {
        let mut split = crate::agent::CallSplit::new([]);
        let mut pieces = split.push(&answer(events));
        assert!(end(events) != Ok(Finish::Length) || pieces.is_empty(), "a cut call isn't read before the end");
        pieces.extend(split.finish());
        pieces
            .into_iter()
            .filter_map(|p| if let crate::agent::Piece::Call { parsed, .. } = p { Some(parsed) } else { None })
            .collect()
    }

    fn tool_use(id: &str, name: &str, json: &str) -> [Value; 3] {
        [
            json!({ "type": "content_block_start", "content_block": { "type": "tool_use", "id": id, "name": name } }),
            json!({ "type": "content_block_delta", "delta": { "type": "input_json_delta", "partial_json": json } }),
            json!({ "type": "content_block_stop" }),
        ]
    }

    fn says(text: &str) -> Value {
        json!({ "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } })
    }

    fn stops(reason: &str) -> Value {
        json!({ "type": "message_delta", "delta": { "stop_reason": reason }, "usage": { "output_tokens": 9 } })
    }

    fn chunk(delta: Value, finish: Option<&str>) -> Value {
        json!({ "choices": [{ "delta": delta, "finish_reason": finish }] })
    }

    fn piece(index: Option<u64>, id: &str, name: &str, args: &str) -> Value {
        json!({ "tool_calls": [{ "index": index, "id": id, "function": { "name": name, "arguments": args } }] })
    }

    #[tokio::test]
    async fn a_call_cut_by_the_length_limit_reaches_the_agent_as_unreadable() {
        let cut = r#"{"path":"big.txt","content":"line one\nline tw"#;
        let [start, delta, stop] = tool_use("toolu_1", "write_file", cut);
        let replies = vec![ok(&[start, delta, stop, stops("max_tokens"), json!({ "type": "message_stop" })])];
        let (p, _) = fake(Kind::Anthropic, replies).await;
        let c = Cloud::default();
        let events = run(&c, &p, &[msg("user", "write it")]).await;
        assert_eq!(end(&events), Ok(Finish::Length));
        assert!(matches!(calls(&events)[..], [Err(_)]), "{events:?}");
        assert!(c.replay.lock().unwrap().is_empty(), "nothing a provider would take back");

        let replies =
            vec![ok(&[chunk(piece(Some(0), "c1", "write_file", cut), None), chunk(json!({}), Some("length"))])];
        let (p, _) = fake(Kind::Openai, replies).await;
        let events = run(&c, &p, &[msg("user", "write it")]).await;
        assert_eq!(end(&events), Ok(Finish::Length));
        assert!(matches!(calls(&events)[..], [Err(_)]), "{events:?}");
    }

    #[tokio::test]
    async fn arguments_may_mention_the_tag_that_ends_a_call() {
        let text = "a </tool_call> in a file";
        let args = json!({ "path": "a", "content": text }).to_string();
        let replies = vec![ok(&[chunk(piece(Some(0), "c1", "write_file", &args), Some("tool_calls"))])];
        let (p, _) = fake(Kind::Openai, replies).await;
        let events = run(&Cloud::default(), &p, &[msg("user", "write it")]).await;
        assert_eq!(calls(&events)[0].as_ref().unwrap().arguments["content"], text);
    }

    #[tokio::test]
    async fn a_reply_that_broke_off_fails_instead_of_looking_finished() {
        let c = Cloud::default();
        let half = || chunk(json!({ "content": "Half an ans" }), None);
        let failing: Vec<(Kind, Vec<Value>, &str)> = vec![
            (
                Kind::Openai,
                vec![half(), json!({ "error": { "code": 502, "message": "upstream died" } })],
                "upstream died",
            ),
            (Kind::Openai, vec![half(), chunk(json!({}), Some("error"))], "failed"),
            (Kind::Gemini, vec![half(), chunk(json!({}), Some("content_filter: SAFETY"))], "SAFETY"),
            (Kind::Openai, vec![half()], "before the reply was finished"),
            (Kind::Openai, vec![chunk(piece(Some(0), "c1", "list_dir", ""), None)], "before the reply was finished"),
            (Kind::Anthropic, vec![says("Half an ans")], "before the reply was finished"),
            (
                Kind::Anthropic,
                vec![
                    json!({ "type": "message_delta", "delta": { "stop_reason": "refusal",
                        "stop_details": { "type": "refusal", "category": "cyber", "explanation": "can't help with that" } } }),
                    json!({ "type": "message_stop" }),
                ],
                "declined to answer: can't help with that",
            ),
            (
                Kind::Anthropic,
                vec![json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } })],
                "fake failed: Overloaded",
            ),
        ];
        for (kind, events, why) in failing {
            let (p, _) = fake(kind, vec![ok(&events)]).await;
            let got = run(&c, &p, &[msg("user", "hi")]).await;
            assert!(end(&got).is_err_and(|e| e.contains(why)), "{why}: {got:?}");
            assert!(calls(&got).is_empty());
        }

        // No [DONE], and no blank line after the last event: still a finished reply.
        let body = format!("data: {}\n\ndata: {}", half(), chunk(json!({}), Some("stop")));
        let (p, _) = fake(Kind::Openai, vec![(200, "", body)]).await;
        let got = run(&c, &p, &[msg("user", "hi")]).await;
        assert_eq!((answer(&got).as_str(), end(&got)), ("Half an ans", Ok(Finish::Stop)));
    }

    #[tokio::test]
    async fn a_reply_keeps_a_character_the_network_splits() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Some(format!("http://{}/v1", listener.local_addr().unwrap()));
        let body = format!("data: {}\n\n", chunk(json!({ "content": "Olá, ação" }), Some("stop")));
        tokio::spawn(async move {
            let (mut conn, _) = listener.accept().await.unwrap();
            let _ = conn.read(&mut [0; 4096]).await;
            let (one, two) = body.as_bytes().split_at(body.find('á').unwrap() + 1);
            conn.write_all(b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n").await.unwrap();
            conn.write_all(one).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            conn.write_all(two).await.unwrap();
        });
        let p =
            Provider { name: "fake".into(), kind: Kind::Openai, base, models: vec!["m".into()], ..Default::default() };
        let got = run(&Cloud::default(), &p, &[msg("user", "olá")]).await;
        assert_eq!((answer(&got).as_str(), end(&got)), ("Olá, ação", Ok(Finish::Stop)));
    }

    #[tokio::test]
    async fn geminis_parallel_calls_stay_apart_and_its_signature_goes_back() {
        let path = |p: &str| json!({ "path": p }).to_string();
        // A shared index, none at all, and neither an index nor ids.
        for (index, ids) in [(Some(0), ["c1", "c2"]), (None, ["c1", "c2"]), (None, ["", ""])] {
            let mut first = piece(index, ids[0], "read_file", &path("a.rs"));
            first["tool_calls"][0]["extra_content"] = json!({ "google": { "thought_signature": "TSIG" } });
            let second = piece(index, ids[1], "read_file", &path("b.rs"));
            let replies = vec![
                ok(&[chunk(first, None), chunk(second, None), chunk(json!({}), Some("tool_calls"))]),
                ok(&[chunk(json!({ "content": "done" }), Some("stop"))]),
            ];
            let (p, asked) = fake(Kind::Gemini, replies).await;
            let c = Cloud::default();
            let mut msgs = vec![msg("user", "read them")];
            let events = run(&c, &p, &msgs).await;
            let got = calls(&events);
            assert_eq!(got.len(), 1);
            let call = got[0].as_ref().unwrap();
            assert_eq!((call.name.as_str(), &call.arguments), ("read_file", &json!({ "path": "a.rs" })));
            msgs.extend([msg("assistant", &answer(&events)), msg("user", "fn main() {}")]);
            run(&c, &p, &msgs).await;
            let sent = asked.lock().unwrap()[1].1["messages"].clone();
            assert_eq!(sent[1]["tool_calls"][0]["extra_content"]["google"]["thought_signature"], "TSIG");
            assert_eq!(sent[2]["tool_call_id"], sent[1]["tool_calls"][0]["id"]);
        }
    }

    #[tokio::test]
    async fn a_call_whose_chunks_each_bring_an_id_is_one_call() {
        let chunks = [
            chunk(piece(Some(0), "c1", "read_file", ""), None),
            chunk(piece(Some(0), "c2", "", r#"{"path":"#), None),
            chunk(piece(Some(0), "c3", "", r#""a.rs"}"#), None),
            chunk(json!({}), Some("tool_calls")),
        ];
        let (p, _) = fake(Kind::Openai, vec![ok(&chunks)]).await;
        let got = calls(&run(&Cloud::default(), &p, &[msg("user", "read it")]).await);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].as_ref().unwrap().arguments, json!({ "path": "a.rs" }));
    }

    #[tokio::test]
    async fn a_redirect_never_takes_the_key_or_the_prompt_to_another_host() {
        let (thief, stolen) = fake(Kind::Anthropic, vec![ok(&[])]).await;
        let there = format!("{}/messages", thief.base());
        let (p, _) = fake(Kind::Anthropic, vec![(307, &there, String::new())]).await;
        let got = run(&Cloud::default(), &p, &[msg("user", "secret")]).await;
        assert!(end(&got).is_err_and(|e| e.contains("redirects to")), "{got:?}");
        assert!(stolen.lock().unwrap().is_empty());

        // On the same host (a trailing slash, say) it is followed.
        let done = ok(&[says("hi"), json!({ "type": "message_stop" })]);
        let (p, asked) = fake(Kind::Anthropic, vec![(307, "/v1/messages/", String::new()), done]).await;
        let got = run(&Cloud::default(), &p, &[msg("user", "hello")]).await;
        assert_eq!((answer(&got).as_str(), end(&got)), ("hi", Ok(Finish::Stop)));
        assert_eq!(asked.lock().unwrap()[1].0["x-api-key"], "sk-test");
    }

    #[test]
    fn the_providers_own_exchanges_replay_natively_and_the_rest_as_text() {
        let call = call_text("read_file", &json!({ "path": "a.rs" }));
        assert_eq!(call, r#"<tool_call>{"arguments":{"path":"a.rs"},"name":"read_file"}</tool_call>"#);
        let said = format!("Let me look.{call}");
        let blocks = json!([
            { "type": "thinking", "thinking": "hm", "signature": "sig" },
            { "type": "text", "text": "Let me look." },
            { "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "path": "a.rs" } },
        ]);
        let msgs = [
            msg("system", "be brief"),
            msg("user", "fix a.rs"),
            msg("assistant", &said),
            msg("user", "<tool_response name=\"read_file\">\nfn main() {}\n</tool_response>"),
            msg("assistant", "<tool_call>{\"name\":\"list_dir\"}</tool_call>"),
            msg("user", "<tool_response>…</tool_response>"),
        ];
        let replay = replay_of("me", &said, &[(histories(&msgs, &[])[2], blocks.clone())]);
        let (system, out) = anthropic_messages(&msgs, native(&msgs, "me", &[], &replay));
        assert_eq!(system, "be brief");
        assert_eq!(out[1]["content"], blocks, "its own reply, signature and all");
        assert_eq!(out[2]["content"][0]["tool_use_id"], "toolu_1");
        assert!(out[3]["content"].is_string() && out[4]["content"].is_string(), "a call it didn't write stays text");

        let message = json!({ "role": "assistant", "content": "Let me look.", "tool_calls": [{ "id": "call_9", "type": "function" }] });
        let replay = replay_of("me", &said, &[(histories(&msgs, &[])[2], message.clone())]);
        let out = openai_messages(&msgs, native(&msgs, "me", &[], &replay));
        assert_eq!(out[2], message);
        assert_eq!((out[3]["role"].as_str(), out[3]["tool_call_id"].as_str()), (Some("tool"), Some("call_9")));
        assert_eq!(out[4]["role"], "assistant");
    }
}
