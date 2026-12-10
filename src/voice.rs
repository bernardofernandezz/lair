//! Voice chat's text side: the audio a request carries, the transcript a speech model writes, and the
//! hint and language that steer it. The models themselves run in `engine::speech`; audio is never
//! written to disk or stored, only the transcript is, like typed text.

use anyhow::{Result, bail};

/// The speech-to-text model lair offers to download: small, 30 languages (Portuguese and English
/// included), Apache-2.0. A GGUF plus its audio projector, which the download fetches together.
pub const STT_REPO: &str = "ggml-org/Qwen3-ASR-0.6B-GGUF";
pub const STT_FILE: &str = "Qwen3-ASR-0.6B-Q8_0.gguf";
/// The text-to-speech model: the smallest Qwen3-TTS ggml-org publishes (10 languages, no espeak).
pub const TTS_REPO: &str = "ggml-org/Qwen3-TTS-12Hz-1.7B-Base-GGUF";
pub const TTS_FILE: &str = "Qwen3-TTS-12Hz-1.7B-Base-Q4_K_M.gguf";

/// Characters of context hint put before the audio: enough for names and the last reply, little
/// enough that the model doesn't start transcribing the hint.
const HINT_CHARS: usize = 600;
/// Characters one speech request may ask for; the app sends a sentence at a time.
pub const MAX_SPEECH_CHARS: usize = 4096;

/// Audio a request brought, checked: samples, or a file the speech model decodes.
pub enum Clip {
    Pcm(Vec<f32>),
    File(Vec<u8>),
}

/// A raw `audio/pcm` body: 32-bit float samples, little-endian, mono, at the speech model's rate.
pub fn pcm_from_bytes(bytes: &[u8]) -> Result<Vec<f32>> {
    if bytes.is_empty() {
        bail!("the audio is empty");
    }
    if !bytes.len().is_multiple_of(4) {
        bail!("raw audio must be 32-bit float samples; the body length isn't a multiple of 4");
    }
    let samples: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
    if samples.iter().any(|s| !s.is_finite()) {
        bail!("the audio has samples that aren't numbers; send 32-bit float PCM");
    }
    Ok(samples)
}

/// Files the speech model decodes itself (miniaudio, in llama.cpp), told apart by their first bytes.
pub fn is_decodable(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF")
        || bytes.starts_with(b"fLaC")
        || bytes.starts_with(b"ID3")
        || bytes.first() == Some(&0xff)
}

/// The words of a speech model's output: Qwen3-ASR starts with `language English<asr_text>` (newer
/// llama.cpp moves that into a reasoning block; this one doesn't yet), some models think first.
pub fn clean_transcript(raw: &str) -> String {
    let mut text = raw;
    if let Some(i) = text.rfind("</think>") {
        text = &text[i + "</think>".len()..];
    }
    if let Some(i) = text.rfind("<asr_text>") {
        text = &text[i + "<asr_text>".len()..];
    } else if let Some(rest) = text.trim_start().strip_prefix("language ") {
        // No tag, so only a known language name counts as the prefix: "language models are…" stays.
        text = ASR_LANGUAGES.iter().find_map(|(_, name)| rest.strip_prefix(name)).unwrap_or(text);
    }
    text.trim().to_owned()
}

/// Qwen3-ASR's language names for the codes the UI speaks (and a few more), to force the language.
const ASR_LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("pt", "Portuguese"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("hi", "Hindi"),
    ("ar", "Arabic"),
    ("ru", "Russian"),
    ("id", "Indonesian"),
    ("tr", "Turkish"),
    ("it", "Italian"),
    ("nl", "Dutch"),
    ("pl", "Polish"),
    ("vi", "Vietnamese"),
    ("th", "Thai"),
];

/// The primary language of a tag: `pt-BR` → `pt`.
fn primary(tag: &str) -> String {
    tag.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase()
}

/// What Qwen3-ASR calls the language `tag` (`pt-BR`, `en`) names; `None` lets the model detect it.
pub fn asr_language(tag: &str) -> Option<&'static str> {
    let code = primary(tag);
    ASR_LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

/// The language code Qwen3-TTS takes for `tag`; English for the languages it doesn't speak.
pub fn tts_language(tag: &str) -> &'static str {
    const SPOKEN: &[&str] = &["en", "pt", "es", "fr", "de", "zh", "ja", "ko", "it", "ru"];
    let code = primary(tag);
    SPOKEN.iter().find(|c| **c == code).copied().unwrap_or("en")
}

/// The context put before the audio, which fixes proper nouns and code identifiers the model would
/// otherwise spell by ear: words likely to come up (model names, file names) and the last reply.
pub fn hint(words: &[String], last_reply: &str) -> String {
    let mut out = String::new();
    let words: Vec<&str> = words.iter().map(|w| w.trim()).filter(|w| !w.is_empty()).collect();
    if !words.is_empty() {
        out.push_str("Words that may come up: ");
        out.push_str(&words.join(", "));
        out.push('.');
    }
    let last = last_reply.trim();
    if !last.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("The assistant just said: ");
        // The end of the reply is what the user answers.
        let start = last.char_indices().rev().nth(HINT_CHARS / 2).map_or(0, |(i, _)| i);
        out.push_str(&last[start..]);
    }
    let end = out.char_indices().nth(HINT_CHARS).map_or(out.len(), |(i, _)| i);
    out.truncate(end);
    out
}

/// `samples` as a 16-bit mono WAV file, what `/v1/audio/speech` answers by default.
pub fn wav(samples: &[f32], rate: u32) -> Vec<u8> {
    let data = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raw_pcm_is_little_endian_floats_and_nothing_else() {
        let bytes: Vec<u8> = [0.5f32, -0.25].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(pcm_from_bytes(&bytes).unwrap(), [0.5, -0.25]);
        assert!(pcm_from_bytes(&[]).is_err());
        assert!(pcm_from_bytes(&bytes[..5]).is_err());
        assert!(pcm_from_bytes(&f32::NAN.to_le_bytes()).is_err());
    }

    #[test]
    fn files_the_model_decodes_are_told_by_their_first_bytes() {
        assert!(is_decodable(b"RIFF....WAVE"));
        assert!(is_decodable(b"fLaC"));
        assert!(is_decodable(b"ID3\x04"));
        assert!(!is_decodable(b"\x1aE\xdf\xa3")); // webm
        assert!(!is_decodable(b""));
    }

    #[test]
    fn the_language_prefix_and_reasoning_are_dropped_from_a_transcript() {
        assert_eq!(clean_transcript("language Portuguese<asr_text>Olá, tudo bem?"), "Olá, tudo bem?");
        assert_eq!(clean_transcript("<think>\nlanguage English\n</think>\n\nRun the tests."), "Run the tests.");
        assert_eq!(clean_transcript("language English Run cargo test"), "Run cargo test");
        assert_eq!(clean_transcript("language models are big"), "language models are big");
        assert_eq!(clean_transcript("  plain words "), "plain words");
    }

    #[test]
    fn ui_languages_map_to_what_the_speech_models_call_them() {
        assert_eq!(asr_language("pt-BR"), Some("Portuguese"));
        assert_eq!(asr_language("en"), Some("English"));
        assert_eq!(asr_language("zh-CN"), Some("Chinese"));
        assert_eq!(asr_language("xx"), None);
        assert_eq!(tts_language("pt-BR"), "pt");
        assert_eq!(tts_language("hi"), "en");
    }

    #[test]
    fn the_hint_names_the_words_and_ends_with_the_last_reply() {
        let h = hint(&["cargo".into(), " ".into(), "README.md".into()], "Done. Want me to run the tests?");
        assert_eq!(
            h,
            "Words that may come up: cargo, README.md.\nThe assistant just said: Done. Want me to run the tests?"
        );
        assert_eq!(hint(&[], ""), "");
        let long = "word ".repeat(500);
        let h = hint(&[], &long);
        assert!(h.chars().count() <= HINT_CHARS && h.ends_with("word"));
    }

    #[test]
    fn wav_has_a_44_byte_header_and_two_bytes_a_sample() {
        let w = wav(&[0.0, 1.0, -2.0], 24_000);
        assert_eq!(w.len(), 44 + 6);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 24_000);
        assert_eq!(i16::from_le_bytes([w[46], w[47]]), 32767);
        assert_eq!(i16::from_le_bytes([w[48], w[49]]), -32767);
    }
}
