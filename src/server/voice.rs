//! Speech over HTTP: lair's own routes the app's voice mode uses (`/lair/v1/voice`, `/lair/v1/audio/…`),
//! and the OpenAI-shaped `/v1/audio/transcriptions` and `/v1/audio/speech`, which make lair a drop-in
//! local Whisper and TTS API. Audio is held in memory for the request only, never written or stored.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::body::{Body, Bytes};
use axum::extract::{Multipart, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::UnboundedReceiverStream;

use super::{ApiError, ApiResult, AppState, bad};
use crate::engine::Speech;
use crate::voice;

type S = State<Arc<AppState>>;

/// Words from the installed models' names put in the hint, at most: the user's own words come first.
const MODEL_WORDS: usize = 12;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/voice", get(status))
        .route("/audio/transcriptions", post(transcribe))
        .route("/audio/speech", post(speech))
}

/// The OpenAI-shaped routes, under `/v1`.
pub fn openai() -> Router<Arc<AppState>> {
    Router::new().route("/audio/transcriptions", post(openai_transcribe)).route("/audio/speech", post(openai_speech))
}

/// The speech model of `kind` to use: the one named, if it is one, else the installed one. OpenAI
/// clients name `whisper-1` or `tts-1`, which mean "the one you have".
fn pick(s: &AppState, kind: Speech, named: Option<&str>) -> ApiResult<String> {
    let models = s.lair.models.local();
    if let Some(m) = named.and_then(|n| models.iter().find(|m| m.id == n && m.speech == Some(kind))) {
        return Ok(m.id.clone());
    }
    s.lair.models.speech_model(kind).ok_or_else(|| {
        let what = if kind == Speech::Stt { "speech-to-text" } else { "text-to-speech" };
        ApiError(StatusCode::CONFLICT, format!("no {what} model is installed; download one in Settings → Voice"))
    })
}

/// What voice mode can use here, and what to download when something is missing. TTS on a machine
/// without a GPU is slower than speaking, so the app speaks with the system's local voices there.
async fn status(State(s): S) -> Json<Value> {
    let hw = crate::hw::hardware();
    Json(json!({
        "stt": s.lair.models.speech_model(Speech::Stt),
        "tts": s.lair.models.speech_model(Speech::Tts),
        "gpu": !hw.gpus.is_empty(),
        "suggested": {
            "stt": { "repo": voice::STT_REPO, "file": voice::STT_FILE },
            "tts": { "repo": voice::TTS_REPO, "file": voice::TTS_FILE },
        },
    }))
}

/// The hint for one transcription: the caller's words, the installed models' names, the last reply.
fn hint_for(s: &AppState, words: Option<&str>, last: Option<&str>) -> String {
    let mut all: Vec<String> = words.unwrap_or_default().split(',').map(str::to_owned).collect();
    let models = s.lair.models.local();
    let names = models.iter().filter(|m| m.chats()).map(|m| m.id.clone());
    all.extend(names.take(MODEL_WORDS));
    voice::hint(&all, last.unwrap_or_default())
}

#[derive(Deserialize)]
struct HearQuery {
    model: Option<String>,
    /// The language spoken, as a tag (`pt-BR`); absent, the model detects it.
    lang: Option<String>,
    /// Comma-separated words likely to come up: file names, project terms.
    words: Option<String>,
    /// The assistant's last reply, which the user is probably answering.
    last: Option<String>,
}

/// `audio/pcm` bodies are 16 kHz mono f32 (what the app's microphone capture sends); anything else must be
/// a wav, mp3 or flac file.
fn is_pcm(headers: &HeaderMap) -> bool {
    headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("audio/pcm"))
}

fn check_file(bytes: &[u8]) -> ApiResult<()> {
    if voice::is_decodable(bytes) {
        return Ok(());
    }
    Err(bad(anyhow::anyhow!("send wav, mp3 or flac, or raw 16 kHz float samples as audio/pcm")))
}

async fn hear(
    s: &AppState,
    model: Option<&str>,
    body: Vec<u8>,
    pcm: bool,
    hint: String,
    lang: Option<String>,
) -> ApiResult<String> {
    let clip = if pcm {
        voice::Clip::Pcm(voice::pcm_from_bytes(&body).map_err(bad)?)
    } else {
        check_file(&body)?;
        voice::Clip::File(body)
    };
    let id = pick(s, Speech::Stt, model)?;
    s.lair.models.transcribe(&id, clip, hint, lang).await.map_err(bad)
}

async fn transcribe(
    State(s): S,
    Query(q): Query<HearQuery>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult<Json<Value>> {
    let started = Instant::now();
    let hint = hint_for(&s, q.words.as_deref(), q.last.as_deref());
    let text = hear(&s, q.model.as_deref(), body.to_vec(), is_pcm(&headers), hint, q.lang.clone()).await?;
    Ok(Json(json!({ "text": text, "lang": q.lang, "ms": started.elapsed().as_millis() as u64 })))
}

/// `POST /v1/audio/transcriptions`, multipart like OpenAI's: `file`, and optionally `model`, `language`,
/// `prompt` (a hint) and `response_format` (`json` or `text`).
async fn openai_transcribe(State(s): S, mut form: Multipart) -> ApiResult<Response> {
    let (mut file, mut model, mut lang, mut prompt, mut format) = (None, None, None, None, None);
    while let Some(field) = form.next_field().await.map_err(bad)? {
        match field.name().unwrap_or_default() {
            "file" => file = Some(field.bytes().await.map_err(bad)?.to_vec()),
            "model" => model = Some(field.text().await.map_err(bad)?),
            "language" => lang = Some(field.text().await.map_err(bad)?),
            "prompt" => prompt = Some(field.text().await.map_err(bad)?),
            "response_format" => format = Some(field.text().await.map_err(bad)?),
            _ => {}
        }
    }
    let file = file.ok_or_else(|| bad(anyhow::anyhow!("the form has no `file`")))?;
    let format = format.unwrap_or_else(|| "json".into());
    if !matches!(format.as_str(), "json" | "text" | "verbose_json") {
        return Err(bad(anyhow::anyhow!("response_format must be json or text")));
    }
    let hint = hint_for(&s, prompt.as_deref(), None);
    let text = hear(&s, model.as_deref(), file, false, hint, lang).await?;
    Ok(if format == "text" { text.into_response() } else { Json(json!({ "text": text })).into_response() })
}

#[derive(Deserialize)]
struct SpeechRequest {
    model: Option<String>,
    /// What to say; the app sends a sentence at a time.
    #[serde(alias = "input")]
    text: String,
    /// The language of the text, as a tag (`pt-BR`); English when absent.
    #[serde(alias = "language")]
    lang: Option<String>,
    /// OpenAI's: `wav` (the default here) or `pcm` (16-bit). Ignored by lair's own route.
    response_format: Option<String>,
}

fn speech_input(s: &AppState, r: &SpeechRequest) -> ApiResult<String> {
    if r.text.trim().is_empty() || r.text.len() > voice::MAX_SPEECH_CHARS {
        return Err(bad(anyhow::anyhow!("send 1 to {} characters to speak", voice::MAX_SPEECH_CHARS)));
    }
    pick(s, Speech::Tts, r.model.as_deref())
}

fn f32_bytes(pcm: &[f32]) -> Bytes {
    Bytes::from(pcm.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>())
}

/// Streams `audio/pcm` (mono f32 little-endian) as it is made; the `x-sample-rate` header says the rate.
/// Closing the connection stops the model.
async fn speech(State(s): S, Json(r): Json<SpeechRequest>) -> ApiResult<Response> {
    let id = speech_input(&s, &r)?;
    let mut rx = s.lair.models.speak(&id, r.text, r.lang.unwrap_or_else(|| "en".into()));
    let (rate, first) = match rx.recv().await {
        Some(Ok(chunk)) => chunk,
        Some(Err(e)) => return Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, e)),
        None => return Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, "the speech model made no audio".into())),
    };
    // A failure after the first chunk can only end the stream early: the status is already sent.
    let rest =
        UnboundedReceiverStream::new(rx).map_while(Result::ok).map(|(_, pcm)| Ok::<_, Infallible>(f32_bytes(&pcm)));
    let body = Body::from_stream(tokio_stream::once(Ok(f32_bytes(&first))).chain(rest));
    Ok((
        [
            (header::CONTENT_TYPE, "audio/pcm".to_owned()),
            (header::HeaderName::from_static("x-sample-rate"), rate.to_string()),
        ],
        body,
    )
        .into_response())
}

/// `POST /v1/audio/speech`, like OpenAI's: `input`, `model`, `response_format` (`wav` or `pcm`), and lair's
/// own `language`. The whole clip comes back at once.
async fn openai_speech(State(s): S, Json(r): Json<SpeechRequest>) -> ApiResult<Response> {
    let format = r.response_format.clone().unwrap_or_else(|| "wav".into());
    if format != "wav" && format != "pcm" {
        return Err(bad(anyhow::anyhow!("response_format must be wav or pcm; lair doesn't encode {format}")));
    }
    let id = speech_input(&s, &r)?;
    let mut rx = s.lair.models.speak(&id, r.text, r.lang.unwrap_or_else(|| "en".into()));
    let (mut rate, mut pcm) = (0, Vec::new());
    while let Some(chunk) = rx.recv().await {
        let (r, p) = chunk.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        rate = r;
        pcm.extend(p);
    }
    Ok(if format == "wav" {
        ([(header::CONTENT_TYPE, "audio/wav")], voice::wav(&pcm, rate)).into_response()
    } else {
        let s16: Vec<u8> = voice::wav(&pcm, rate).split_off(44);
        ([(header::CONTENT_TYPE, "audio/pcm")], s16).into_response()
    })
}
