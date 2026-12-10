//! Cloud models with the user's own key: Anthropic's Messages API, and any OpenAI-compatible `/v1`
//! (OpenAI, OpenRouter, Groq, Together, vLLM, and Gemini's compatible endpoint). Off until the user adds
//! a provider. A provider is another kind of node: its models are named `model@provider` and run behind
//! the same streaming `generate` as local and peer models. Every request passes the egress meter, which
//! counts what was sent and received, and refuses it in airplane mode.
//!
//! The agent speaks the text tool protocol (see [`crate::agent`]); here it maps to the provider's native
//! tools and back. Tools are declared from `Params::tools`, a native call streams back as the
//! `<tool_call>` text the agent reads, and an exchange the provider itself wrote replays as its own
//! blocks (thinking signatures included). History it didn't write (an earlier turn, a local step under
//! hybrid routing) stays text, which every model reads.

use std::collections::HashMap;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::generation::{Done, Event, Finish, Msg, Params, Reasoning};
use crate::models::ModelEntry;

/// The context lair assumes a cloud model has: bigger costs more on every step, so not the 1M some offer.
pub const CTX: u32 = 131_072;
/// Exchanges remembered for replay; past it they are forgotten and replay as text.
const REPLAY_MAX: usize = 256;
const ANTHROPIC_VERSION: &str = "2026-10-21";
/// What a failed request's body may add to its error.
const ERROR_CHARS: usize = 600;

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
    /// Unset means the kind's environment variable (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `GEMINI_API_KEY`).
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
        let key = self.key.clone().or_else(|| std::env::var(self.kind.env()).ok());
        key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty())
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

/// The cloud providers in use, and what their own replies looked like, for replaying them.
pub struct Cloud {
    providers: RwLock<Vec<Provider>>,
    http: reqwest::Client,
    /// An assistant message as the agent wrote it back (`{text}{call}`) → the provider's own message.
    replay: std::sync::Arc<Mutex<HashMap<String, Value>>>,
    /// Providers used this session, so the first use can be shown.
    used: Mutex<std::collections::HashSet<String>>,
}

impl Default for Cloud {
    fn default() -> Self {
        Self {
            providers: RwLock::default(),
            http: crate::net::download_client(),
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
            let mut run = Run { tx, replay, text: String::new(), called: false, usage: Usage::default(), first: None };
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
    replay: std::sync::Arc<Mutex<HashMap<String, Value>>>,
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
    format!("{}{}</tool_call>", crate::agent::OPEN, json!({ "name": name, "arguments": arguments }))
}

/// Splits server-sent events out of `buf`, leaving a partial one there; each item is a frame's joined
/// `data:` lines.
fn frames(buf: &mut String) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(end) = buf.find("\n\n") {
        let frame: String = buf.drain(..end + 2).collect();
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

impl Run {
    /// Sends to the agent. `false` once it went away and nothing more needs reading.
    fn send(&mut self, event: Event, started: Instant) -> bool {
        self.first.get_or_insert_with(|| started.elapsed());
        self.tx.send(event).is_ok() || self.called
    }

    fn remember(&self, key: String, message: Value) {
        let mut replay = self.replay.lock().unwrap();
        if replay.len() >= REPLAY_MAX {
            replay.clear();
        }
        replay.insert(key, message);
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
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            crate::egress::cloud_received(&p.host(), text.len());
            bail!("{} answered {status}: {}", p.name, cut(&text));
        }
        Ok(resp)
    }

    /// Reads the stream, handing each event's data to `on` until it says the generation ended.
    async fn read(
        &mut self,
        mut resp: reqwest::Response,
        host: &str,
        mut on: impl FnMut(&mut Self, Value) -> Result<bool>,
    ) -> Result<()> {
        let mut buf = String::new();
        while let Some(chunk) = resp.chunk().await? {
            crate::egress::cloud_received(host, chunk.len());
            buf.push_str(&String::from_utf8_lossy(&chunk).replace('\r', ""));
            for data in frames(&mut buf) {
                if data == "[DONE]" {
                    return Ok(());
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else { continue };
                if !on(self, v)? {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    async fn anthropic(
        &mut self,
        http: &reqwest::Client,
        p: &Provider,
        model: &str,
        msgs: &[Msg],
        params: &Params,
    ) -> Result<Finish> {
        let key = p
            .key()
            .with_context(|| format!("no API key for {}: add one in Settings or set {}", p.name, p.kind.env()))?;
        let (system, messages) = anthropic_messages(msgs, &self.replay.lock().unwrap());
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
        self.read(resp, &p.host(), |run, v| {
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
                        let input: Value =
                            if input_json.trim().is_empty() { json!({}) } else { serde_json::from_str(&input_json)? };
                        block["input"] = input.clone();
                        blocks.push(block.clone());
                        let raw = call_text(block["name"].as_str().unwrap_or_default(), &input);
                        run.remember(format!("{}{raw}", run.text), Value::Array(blocks.clone()));
                        run.called = true;
                        run.send(Event::Answer { text: raw }, started);
                    } else if !block.is_null() {
                        blocks.push(block);
                    }
                }
                "message_delta" => {
                    if v["delta"]["stop_reason"] == "max_tokens" {
                        finish = Finish::Length;
                    }
                    run.usage.output = v["usage"]["output_tokens"].as_u64().unwrap_or(0) as usize;
                }
                "message_stop" => return Ok(false),
                "error" => bail!("{} failed: {}", p.name, cut(&v["error"]["message"].to_string())),
                _ => {}
            }
            Ok(true)
        })
        .await?;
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
        let messages = openai_messages(msgs, &self.replay.lock().unwrap());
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
        let mut finish = Finish::Stop;
        self.read(resp, &p.host(), |run, v| {
            if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                run.usage.input = u["prompt_tokens"].as_u64().unwrap_or(0) as usize;
                run.usage.cached = u["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0) as usize;
                run.usage.output = u["completion_tokens"].as_u64().unwrap_or(0) as usize;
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
                call_id.push_str(c["id"].as_str().unwrap_or_default());
                call_name.push_str(c["function"]["name"].as_str().unwrap_or_default());
                call_args.push_str(c["function"]["arguments"].as_str().unwrap_or_default());
            }
            if choice["finish_reason"] == "length" {
                finish = Finish::Length;
            }
            Ok(true)
        })
        .await?;
        if !call_name.is_empty() {
            let arguments: Value =
                if call_args.trim().is_empty() { json!({}) } else { serde_json::from_str(&call_args)? };
            let raw = call_text(&call_name, &arguments);
            let id = if call_id.is_empty() { format!("call_{}", crate::util::random_id()) } else { call_id };
            let content = (!self.text.is_empty()).then(|| self.text.clone());
            let message = json!({ "role": "assistant", "content": content, "tool_calls": [{
                "id": id, "type": "function", "function": { "name": call_name, "arguments": call_args } }] });
            self.remember(format!("{}{raw}", self.text), message);
            self.called = true;
            self.send(Event::Answer { text: raw }, started);
        }
        Ok(finish)
    }
}

/// The ids of the tool calls in a replayed assistant message, whose results come in the next user message.
fn call_ids(message: &Value) -> Vec<String> {
    let blocks = message.as_array().or(message["tool_calls"].as_array());
    let id =
        |b: &Value| b["id"].as_str().filter(|_| b["type"] == "tool_use" || b["type"] == "function").map(str::to_owned);
    blocks.into_iter().flatten().filter_map(id).collect()
}

/// lair's messages as Anthropic's `system` and `messages`.
fn anthropic_messages(msgs: &[Msg], replay: &HashMap<String, Value>) -> (String, Vec<Value>) {
    let system: Vec<&str> = msgs.iter().filter(|m| m.role == "system").map(|m| m.content.as_str()).collect();
    let mut out: Vec<Value> = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for m in msgs.iter().filter(|m| m.role != "system" && !m.content.is_empty()) {
        let msg = match (m.role.as_str(), replay.get(&m.content)) {
            ("assistant", Some(blocks)) => {
                pending = call_ids(blocks);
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

/// lair's messages as an OpenAI-compatible `messages`.
fn openai_messages(msgs: &[Msg], replay: &HashMap<String, Value>) -> Vec<Value> {
    let mut out = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for m in msgs {
        match (m.role.as_str(), replay.get(&m.content)) {
            ("assistant", Some(message)) => {
                pending = call_ids(message);
                out.push(message.clone());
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
        let mut buf = "event: a\ndata: {\"x\":1}\n\ndata: [DONE]\n\ndata: {\"y\"".to_owned();
        assert_eq!(frames(&mut buf), ["{\"x\":1}", "[DONE]"]);
        assert_eq!(buf, "data: {\"y\"");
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
        let replay = HashMap::from([(said.clone(), blocks.clone())]);
        let msgs = [
            msg("system", "be brief"),
            msg("user", "fix a.rs"),
            msg("assistant", &said),
            msg("user", "<tool_response name=\"read_file\">\nfn main() {}\n</tool_response>"),
            msg("assistant", "<tool_call>{\"name\":\"list_dir\"}</tool_call>"),
            msg("user", "<tool_response>…</tool_response>"),
        ];
        let (system, out) = anthropic_messages(&msgs, &replay);
        assert_eq!(system, "be brief");
        assert_eq!(out[1]["content"], blocks, "its own reply, signature and all");
        assert_eq!(out[2]["content"][0]["tool_use_id"], "toolu_1");
        assert!(out[3]["content"].is_string() && out[4]["content"].is_string(), "a call it didn't write stays text");

        let message = json!({ "role": "assistant", "content": "Let me look.", "tool_calls": [{ "id": "call_9", "type": "function" }] });
        let out = openai_messages(&msgs, &HashMap::from([(said, message.clone())]));
        assert_eq!(out[2], message);
        assert_eq!((out[3]["role"].as_str(), out[3]["tool_call_id"].as_str()), (Some("tool"), Some("call_9")));
        assert_eq!(out[4]["role"], "assistant");
    }
}
