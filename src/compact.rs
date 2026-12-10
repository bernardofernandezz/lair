//! Compaction: when a conversation outgrows the model's context (8k–32k for most local models), its
//! older turns are summarized by the same model into one `summary` message, stored with the id of the
//! last message it stands in for. The prompt is then built from that summary and the messages after it
//! (see [`live`]); the raw messages stay in the store, so the full history is still there to read.
//!
//! The user's own requests are copied into the summary word for word (shortened), not left to the model:
//! a weak model summarizing its own session is exactly what loses the original requirement.

use anyhow::{Result, bail};

use crate::generation::{Event, Msg, Reasoning, with_system};
use crate::lair::Lair;
use crate::store::{Message, ToolStatus};

/// The role of a stored summary.
pub const ROLE: &str = "summary";
/// Automatic compaction starts when the history passes this share (percent) of its budget.
const AUTO_AT: usize = 80;
/// Of the history budget, the share (percent) the newest turns kept whole may take when compacting
/// automatically; older turns are summarized.
pub const KEEP_SHARE: usize = 50;
/// Tokens the summary may take.
const SUMMARY_TOKENS: usize = 700;
/// Requests copied into a summary, the first always among them, and the characters kept of each.
const MAX_REQUESTS: usize = 6;
const REQUEST_CHARS: usize = 600;
/// Characters a summary may add to the prompt: the requests with their bullets, what the model wrote (about 4
/// characters per token) and the words around them.
pub const SUMMARY_CHARS: usize = MAX_REQUESTS * (REQUEST_CHARS + 4) + SUMMARY_TOKENS * 4 + 300;
/// Characters of each kind of message the summarizer reads.
const USER_CHARS: usize = 1500;
const ASSISTANT_CHARS: usize = 600;
const TOOL_CHARS: usize = 300;
/// What the model reads after a summary in the prompt, so the conversation goes on from the user.
const NOTED: &str = "Noted. I will continue from there.";

const INSTRUCTIONS: &str = "You compact a long working session between a user and an AI assistant so the work \
can go on in a small context. Read the transcript and write a terse summary under these headings, as short \
bullets, with only facts the transcript shows:\n\
Requirements and constraints: what the user wants and any rules they set.\n\
Done: files created or changed (exact paths), commands that worked.\n\
Failing: checks, tests or errors still failing, with the exact message.\n\
Decisions: choices made and why.\n\
Next: open TODOs and the next step.\n\
Keep exact names, paths, commands and error messages. Leave out greetings and anything finished and \
irrelevant. At most 250 words. Write only the summary.";

/// What a prompt is built from: the latest summary's text, then the messages it does not cover.
pub fn live(messages: &[Message]) -> (Option<&str>, Vec<&Message>) {
    let last = messages.iter().rev().find(|m| m.role == ROLE);
    let upto = last.and_then(|m| m.covers).unwrap_or(i64::MIN);
    let rest = messages.iter().filter(|m| m.role != ROLE && m.id > upto).collect();
    (last.map(|m| m.content.as_str()), rest)
}

/// The summary as the conversation's opening exchange: a user message and a short acknowledgement, so
/// the history still starts on the user and alternates.
pub fn opening(summary: &str) -> [Msg; 2] {
    let text = format!(
        "<summary>\nEarlier turns of this conversation were compacted to fit the context. What they said and \
         did:\n{summary}\n</summary>"
    );
    [
        Msg { role: "user".into(), content: text, ..Default::default() },
        Msg { role: "assistant".into(), content: NOTED.into(), ..Default::default() },
    ]
}

/// Whether a history of `chars` is close enough to its `budget` to compact before generating.
pub fn needed(chars: usize, budget: usize) -> bool {
    chars * 100 > budget * AUTO_AT
}

/// What compacting would summarize.
pub struct Plan {
    /// The last message the summary stands in for.
    pub upto: i64,
    /// How many stored messages it stands in for, earlier summaries' included.
    pub covered: usize,
    /// The user's requests up to there, shortened, oldest first.
    pub requests: Vec<String>,
    /// The earlier summary, if any: what the new one must carry on.
    pub earlier: Option<String>,
    /// The turns to summarize, one line per message.
    pub lines: Vec<String>,
}

/// What compacting `messages` would summarize: the turns before the newest ones that fit in
/// `keep_chars` (the newest turn is always kept whole), after any earlier summary. `None` when there
/// is no older turn to summarize.
pub fn plan(messages: &[Message], keep_chars: usize) -> Option<Plan> {
    let (earlier, rest) = live(messages);
    let starts: Vec<usize> = (0..rest.len()).filter(|&i| rest[i].role == "user").collect();
    let size = |from: usize| size(&rest[from..]);
    let mut cut = *starts.last()?;
    for &s in starts.iter().rev().skip(1) {
        if size(s) > keep_chars {
            break;
        }
        cut = s;
    }
    if cut == 0 {
        return None;
    }
    let upto = rest[cut - 1].id;
    let asked: Vec<&Message> = messages.iter().filter(|m| m.role == "user" && m.id <= upto).collect();
    // The first request is the one a long session forgets; then the latest ones.
    let picked = asked.iter().take(1).chain(asked.iter().skip(1).skip(asked.len().saturating_sub(MAX_REQUESTS)));
    let requests = picked.map(|m| short(m.content.trim(), REQUEST_CHARS)).collect();
    let lines = rest[..cut].iter().filter_map(|m| line(m)).collect();
    let covered = messages.iter().filter(|m| m.id <= upto).count();
    Some(Plan { upto, covered, requests, earlier: earlier.map(str::to_owned), lines })
}

/// Characters `messages` take in the prompt.
pub fn size(messages: &[&Message]) -> usize {
    messages.iter().map(|m| m.content.chars().count() + raw(m).len()).sum()
}

fn raw(m: &Message) -> &str {
    m.tool.as_ref().map_or("", |t| t.raw.as_str())
}

/// One message as the summarizer reads it; tool steps shrink to what ran and how it went.
fn line(m: &Message) -> Option<String> {
    match (m.role.as_str(), &m.tool) {
        ("user", _) => Some(format!("User: {}", short(m.content.trim(), USER_CHARS))),
        ("assistant", _) if !m.content.trim().is_empty() => {
            Some(format!("Assistant: {}", short(m.content.trim(), ASSISTANT_CHARS)))
        }
        ("tool", Some(t)) => {
            let status = match t.status {
                ToolStatus::Ok => "ok",
                ToolStatus::Error => "failed",
                ToolStatus::Denied => "denied",
            };
            let out: Vec<&str> = m.content.lines().filter(|l| !l.trim().is_empty()).collect();
            // The first line says what happened (an exit code, a path); the last ones hold errors.
            let gist = match out.len() {
                0..=3 => out.join(" | "),
                n => format!("{} | … | {}", out[0], out[n - 2..].join(" | ")),
            };
            Some(format!("Tool {} {} → {status}: {}", t.name, t.subject, short(&gist, TOOL_CHARS)))
        }
        _ => None,
    }
}

/// `text` cut to `max` characters, marked when cut.
fn short(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_owned(),
    }
}

/// The stored summary: the user's requests word for word, then what the model wrote.
pub fn summary_message(plan: &Plan, written: &str) -> Message {
    let requests: String = plan.requests.iter().map(|r| format!("- {}\n", r.replace('\n', " "))).collect();
    Message {
        role: ROLE.into(),
        content: format!("The user asked (their words, oldest first):\n{requests}\n{}", written.trim()),
        covers: Some(plan.upto),
        ..Default::default()
    }
}

/// What the summarizer reads, fitted into `max_chars`: the oldest lines go first when it would not fit
/// (the requests are kept apart, word for word). `None` when even the earlier summary does not fit.
fn request(plan: &Plan, focus: Option<&str>, max_chars: usize) -> Option<String> {
    let mut head = String::new();
    if let Some(e) = &plan.earlier {
        head.push_str(&format!("Summary of the turns before these:\n{e}\n\n"));
    }
    if let Some(f) = focus.map(str::trim).filter(|f| !f.is_empty()) {
        head.push_str(&format!("The user wants the summary to focus on: {f}\n\n"));
    }
    head.push_str("Transcript:\n");
    let room = max_chars.checked_sub(head.chars().count())?;
    let mut kept = Vec::new();
    let mut used = 0;
    for l in plan.lines.iter().rev() {
        used += l.chars().count() + 1;
        if used > room {
            break;
        }
        kept.push(l.as_str());
    }
    if kept.is_empty() && !plan.lines.is_empty() {
        return None;
    }
    kept.reverse();
    Some(format!("{head}{}", kept.join("\n")))
}

/// What a compaction did, for the meters: messages summarized and the history's size after it.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Compacted {
    pub covered: usize,
    /// Estimated tokens of the history the next prompt is built from.
    pub tokens: usize,
}

/// Summarizes the conversation's older turns with `model` into a stored summary, keeping whole the newest
/// turns that fit in `keep_chars` (0 keeps only the newest). `Ok(None)` when nothing is old enough.
pub async fn compact(
    lair: &Lair,
    conv: &str,
    model: &str,
    focus: Option<&str>,
    keep_chars: usize,
) -> Result<Option<Compacted>> {
    let messages = lair.store.messages(conv)?;
    let Some(plan) = plan(&messages, keep_chars) else { return Ok(None) };
    // ~3 characters per token: the context minus the summary and the instructions.
    let ctx = lair.models.ctx(model) as usize * 3;
    let room = ctx.saturating_sub(SUMMARY_TOKENS * 3 + INSTRUCTIONS.len() + 200);
    let Some(text) = request(&plan, focus, room) else {
        bail!("the earlier summary alone would overflow the context");
    };
    let mut params = lair.params();
    (params.reasoning, params.max_tokens, params.temperature) = (Reasoning::Off, SUMMARY_TOKENS, 0.2);
    (params.grammar, params.grammar_triggers, params.think_budget) = (None, Vec::new(), None);
    let prompt = with_system(&[Msg { role: "user".into(), content: text, ..Default::default() }], INSTRUCTIONS);
    let mut rx = lair.models.generate(model, prompt, params);
    let mut written = String::new();
    while let Some(event) = rx.recv().await {
        match event {
            Event::Answer { text } => written.push_str(&text),
            Event::Failed { message } => bail!(message),
            _ => {}
        }
    }
    if written.trim().is_empty() {
        bail!("the model wrote no summary");
    }
    let summary = summary_message(&plan, &written);
    lair.store.append(conv, &summary)?;
    let messages = lair.store.messages(conv)?;
    let (s, rest) = live(&messages);
    let chars = s.map_or(0, |s| s.chars().count()) + rest.iter().map(|m| m.content.chars().count()).sum::<usize>();
    Ok(Some(Compacted { covered: plan.covered, tokens: chars / 3 }))
}

/// The model a conversation compacts with: the one it names, else the one lair would pick.
pub fn model_for(lair: &Lair, named: Option<&str>) -> Result<String> {
    let route = match named.and_then(|m| lair.models.resolve(Some(m), false).ok()) {
        Some(route) => route,
        None => lair.models.resolve(None, false)?,
    };
    Ok(route.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Settings, Store, ToolStep};

    const REQUIREMENT: &str = "Build a CLI in Rust that turns CSV into JSON. It must not use serde.";

    fn tool(n: usize) -> Message {
        let output = format!("[exit code 0]\n{}\nwrote out{n}.json", "row,row,row\n".repeat(150));
        Message {
            role: "tool".into(),
            content: output,
            tool: Some(ToolStep {
                id: format!("t{n}"),
                name: "run_command".into(),
                label: String::new(),
                subject: format!("cargo run -- in{n}.csv"),
                arguments: serde_json::json!({}),
                raw: format!("<tool_call>{{\"name\": \"run_command\", \"arguments\": {{\"n\": {n}}}}}</tool_call>"),
                status: ToolStatus::Ok,
            }),
            ..Default::default()
        }
    }

    fn said(role: &str, content: &str) -> Message {
        Message { role: role.into(), content: content.into(), ..Default::default() }
    }

    #[test]
    fn a_long_session_compacts_under_budget_and_keeps_the_requirement() {
        let store = Store::memory();
        let conv = store.create(Settings::default()).unwrap().id;
        store.append(&conv, &said("user", REQUIREMENT)).unwrap();
        for turn in 0..30 {
            if turn > 0 {
                store.append(&conv, &said("user", &format!("continue with file {turn}"))).unwrap();
            }
            store.append(&conv, &said("assistant", "Running it.")).unwrap();
            for n in 0..3 {
                store.append(&conv, &tool(turn * 3 + n)).unwrap();
            }
            store.append(&conv, &said("assistant", &format!("Converted file {turn}."))).unwrap();
        }
        // An 8k model: half the context for history, ~3 characters per token.
        let budget = 8192 * 3 / 2;
        let messages = store.messages(&conv).unwrap();
        let before: usize = crate::turn::to_prompt(&messages).iter().map(|m| m.content.chars().count()).sum();
        assert!(needed(before, budget), "the synthetic session overflows: {before} > {budget}");

        let plan = plan(&messages, budget * KEEP_SHARE / 100).expect("old turns to compact");
        assert_eq!(plan.requests[0], REQUIREMENT, "the first request is copied word for word");
        assert!(plan.requests.len() <= MAX_REQUESTS);
        let text = request(&plan, Some("the csv parser"), 8192 * 3).unwrap();
        assert!(text.contains("focus on: the csv parser") && text.contains("Tool run_command"));
        assert!(text.chars().count() <= 8192 * 3, "the summarizer's own prompt fits");
        store.append(&conv, &summary_message(&plan, "Done: src/main.rs parses CSV by hand.")).unwrap();

        let messages = store.messages(&conv).unwrap();
        let prompt = crate::turn::to_prompt(&messages);
        let after: usize = prompt.iter().map(|m| m.content.chars().count()).sum();
        assert!(after <= budget * KEEP_SHARE / 100 + 1500, "compacted under budget: {after} of {budget}");
        assert!(prompt[0].content.contains(REQUIREMENT), "the requirement survives");
        assert_eq!((prompt[0].role.as_str(), prompt[1].role.as_str()), ("user", "assistant"));
        assert!(prompt.last().unwrap().content.contains("Converted file 29."), "the newest turn stays whole");
        assert_eq!(messages.len(), store.messages(&conv).unwrap().len(), "the raw history is still stored");

        // Compacting again carries the earlier summary and still the first request.
        store.append(&conv, &said("user", "now add a --pretty flag")).unwrap();
        let again = super::plan(&store.messages(&conv).unwrap(), 0).unwrap();
        assert_eq!(again.requests[0], REQUIREMENT);
        assert!(again.earlier.as_deref().is_some_and(|e| e.contains("parses CSV by hand")));
        assert!(again.covered > plan.covered);
    }

    #[test]
    fn nothing_to_compact_with_one_turn_and_the_newest_turn_is_kept() {
        let one = [said("user", "hi"), said("assistant", "hello")];
        assert!(plan(&one, 0).is_none(), "a single turn has nothing older");
        let mut two = vec![said("user", "a"), said("assistant", "b"), said("user", "c")];
        for (i, m) in two.iter_mut().enumerate() {
            m.id = i as i64 + 1;
        }
        let p = plan(&two, 0).unwrap();
        assert_eq!((p.upto, p.lines.len()), (2, 2));
        assert!(plan(&two, 1_000_000).is_none(), "everything fits: nothing is summarized");
        assert!(request(&p, None, 5).is_none(), "an input that can't fit is refused, not cut to nothing");
        assert!(needed(81, 100) && !needed(80, 100));
    }
}
