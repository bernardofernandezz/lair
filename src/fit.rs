//! Making a conversation fit a model's context. lair's chat shortens old tool results and drops old
//! messages by a rough character budget; the engine fits any prompt too long for the context the same
//! way, measured in tokens, instead of refusing it.

use anyhow::Result;

use crate::agent;
use crate::generation::Msg;

/// Put before the first message kept when older ones were dropped, so the model knows.
const DROPPED: &str = "[Earlier messages were left out to fit the context.]\n\n";
/// Times a fit that still doesn't fit is tightened before giving up.
const TRIES: usize = 4;

fn chars(msgs: &[Msg]) -> usize {
    msgs.iter().map(|m| m.content.chars().count()).sum()
}

/// Shortens the oldest tool results until the prompt fits in `max_chars`, so a long agent task doesn't
/// overflow the context. The last two stay whole: the model is working from them.
pub fn elide(prompt: &mut [Msg], max_chars: usize) {
    let mut size = chars(prompt);
    let results: Vec<usize> = (0..prompt.len())
        .filter(|&i| prompt[i].role == "user" && prompt[i].content.starts_with("<tool_response"))
        .collect();
    for &i in &results[..results.len().saturating_sub(2)] {
        let m = &mut prompt[i];
        let n = m.content.chars().count();
        if size <= max_chars {
            break;
        }
        if n < 300 {
            continue;
        }
        let name = m.content.split('"').nth(1).unwrap_or("tool").to_owned();
        m.content = agent::render_result(
            &name,
            &format!("[{n} characters left out to fit the context; run it again if needed]"),
        );
        size = size - n + m.content.chars().count();
    }
}

/// Drops the oldest messages (never the last one) until the history fits in `max_chars`, and never
/// starts on an assistant message, which many chat templates reject.
pub fn trim(history: &mut Vec<Msg>, max_chars: usize) {
    let mut size = chars(history);
    while history.len() > 1 && (size > max_chars || history[0].role != "user") {
        size -= history.remove(0).content.chars().count();
    }
}

/// `msgs` cut to about `max_chars` characters: the oldest tool results shortened first ([`elide`]),
/// then the oldest messages dropped ([`trim`]) behind a note saying so, and as a last resort the middle
/// of the longest message left cut out. The system messages at the start (the client's instructions and
/// tools) are never touched, so a prompt whose system part alone is too long stays too long.
///
/// What is removed is quantized, for the KV cache. Clients resend the whole growing history every turn
/// and the fit is worked out again each time; cutting just the excess would move the cut every turn,
/// changing the prompt's start and wasting the cached prefix. So eliding and dropping each remove their
/// excess rounded up to a whole quarter of the budget, oldest first: while the history grows by less
/// than that, each turn removes exactly what the last one did and the kept prompt starts with the same
/// text. When the cut does move, it frees a quarter of the budget, enough for several more turns.
/// Dropping is rounded on its own because each new tool result lets the one before it be elided, which
/// would otherwise shift what is dropped every turn.
pub fn fit(msgs: &[Msg], max_chars: usize) -> Vec<Msg> {
    let step = (max_chars / 4).max(1);
    let goal = |size: usize| size.saturating_sub(size.saturating_sub(max_chars).div_ceil(step) * step);
    let mut out = msgs.to_vec();
    elide(&mut out, goal(chars(msgs)));
    let instructions = out.iter().take_while(|m| m.role == "system").count();
    let mut rest = out.split_off(instructions);
    let system = chars(&out);
    let size = system + chars(&rest);
    if size > max_chars {
        let before = rest.len();
        // shortcut: a tool result left first, its call dropped, stays: dropping it would leave a call
        // first, which can't start the history either, and so on through a whole agent task.
        trim(&mut rest, goal(size).saturating_sub(system + DROPPED.len()));
        if rest.len() < before {
            rest[0].content.insert_str(0, DROPPED);
        }
    }
    let size = system + chars(&rest);
    if size > max_chars
        && let Some(m) = rest.iter_mut().filter(|m| m.role != "system").max_by_key(|m| m.content.chars().count())
    {
        cut(m, size - max_chars);
    }
    out.extend(rest);
    out
}

/// Cuts at least `n` characters out of the middle of `m`, keeping its start and end.
fn cut(m: &mut Msg, n: usize) {
    let len = m.content.chars().count();
    // Room for the marker itself.
    let keep = len.saturating_sub(n + 64);
    let at = |c: usize| m.content.char_indices().nth(c).map_or(m.content.len(), |(i, _)| i);
    let (head, tail) = (at(keep / 2), at(len - (keep - keep / 2)));
    m.content = format!(
        "{}\n\n[… {} characters left out to fit the context …]\n\n{}",
        &m.content[..head],
        len - keep,
        &m.content[tail..]
    );
}

/// Fits `msgs` in `room` tokens as `measure` counts them (it renders and tokenizes a prompt, returning
/// what it made and its length in tokens). A prompt too long goes through [`fit`] with the char budget
/// its own chars per token give, tightened a few times when that falls short. Returns the last thing
/// measured, which the caller refuses if it is still too long.
pub fn to_tokens<T>(
    msgs: &[Msg],
    room: usize,
    mut measure: impl FnMut(&[Msg]) -> Result<(T, usize)>,
) -> Result<(T, usize)> {
    let (mut made, mut n) = measure(msgs)?;
    let asked = n;
    let mut budget = chars(msgs) * room / n.max(1);
    for _ in 0..TRIES {
        if n <= room {
            break;
        }
        (made, n) = measure(&fit(msgs, budget))?;
        budget = budget * room / n.max(1);
    }
    if asked > room && n <= room {
        eprintln!("a prompt of {asked} tokens was cut to {n} to fit the context");
    }
    Ok((made, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, content: &str) -> Msg {
        Msg { role: role.into(), content: content.into(), ..Default::default() }
    }

    fn result(c: &str) -> Msg {
        msg("user", &agent::render_result("read_file", &c.repeat(1000)))
    }

    #[test]
    fn old_tool_results_are_shortened_until_the_prompt_fits() {
        let mut p = vec![msg("user", "go"), result("a"), msg("assistant", "x"), result("b"), result("c"), result("d")];
        elide(&mut p, 3000);
        let whole: Vec<bool> = p.iter().map(|m| m.content.len() > 1000).collect();
        assert_eq!(whole, [false, false, false, false, true, true], "oldest first, the last two kept");
        assert!(p[1].content.contains("name=\"read_file\"") && p[1].content.contains("left out"));
        let mut small = vec![result("a"), result("b"), result("c")];
        elide(&mut small, 1_000_000);
        assert!(small.iter().all(|m| m.content.len() > 1000), "nothing cut when it fits");
    }

    #[test]
    fn trim_keeps_the_latest_messages_and_always_the_last() {
        let mut h = vec![msg("user", "aaaa"), msg("assistant", "bbbb"), msg("user", "cc")];
        trim(&mut h, 6);
        assert_eq!(h.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(), ["cc"], "never starts on the assistant");
        let mut h = vec![msg("user", "aa"), msg("assistant", "bb"), msg("user", "cc")];
        trim(&mut h, 100);
        assert_eq!(h.len(), 3);
        let mut h = vec![msg("user", "x".repeat(100).as_str())];
        trim(&mut h, 6);
        assert_eq!(h.len(), 1);
    }

    /// A system prompt, a task, and `steps` tool calls with 1000-character results.
    fn agent_task(steps: usize) -> Vec<Msg> {
        let mut h = vec![msg("system", &"s".repeat(500)), msg("user", "fix the bug")];
        for i in 0..steps {
            h.push(msg("assistant", &format!("<tool_call>{i}</tool_call>")));
            h.push(result(&(i % 10).to_string()));
        }
        h
    }

    #[test]
    fn a_long_prompt_loses_old_results_then_old_messages_then_the_middle_of_what_is_left() {
        let h = agent_task(8);
        let size = chars(&h);
        assert_eq!(fit(&h, size).len(), h.len(), "nothing changes when it fits");

        let elided = fit(&h, size - 1500);
        assert_eq!(elided.len(), h.len(), "eliding was enough");
        assert!(elided[3].content.contains("left out") && !elided[13].content.contains("left out"), "oldest first");

        let long = agent_task(30);
        let dropped = fit(&long, 5000);
        assert_eq!(dropped[0].content, long[0].content, "the system prompt stays whole");
        assert_eq!(dropped[1].role, "user", "never starts on the assistant");
        assert!(dropped[1].content.starts_with(DROPPED));
        assert!(dropped.len() < long.len() && dropped.iter().any(|m| m.content.contains("characters left out")));
        assert_eq!(dropped.last().unwrap().content, long.last().unwrap().content, "the last is kept");
        assert!(chars(&dropped) <= 5000);

        let mut huge = h.clone();
        huge.push(msg("user", &format!("start{}end", "x".repeat(5000))));
        let cut = fit(&huge, 2000);
        assert_eq!(cut.len(), 2, "the system prompt and the last message");
        let last = &cut[1].content;
        assert!(last.starts_with(DROPPED) && last.contains("start") && last.ends_with("end"));
        assert!(last.contains("characters left out to fit the context …]") && chars(&cut) <= 2000);
    }

    #[test]
    fn a_grown_history_keeps_the_same_fitted_start() {
        let pairs = |m: &[Msg]| m.iter().map(|m| (m.role.clone(), m.content.clone())).collect::<Vec<_>>();
        let before = agent_task(30);
        let a = fit(&before, 5000);
        assert!(a.len() < before.len(), "something was dropped");
        let mut after = before.clone();
        after.push(msg("user", "and the tests?"));
        let b = fit(&after, 5000);
        assert_eq!(pairs(&a), pairs(&b[..a.len()]), "the same messages removed, so the same start");
        // Another tool step lets the result before it be elided, but drops the same.
        let b = fit(&agent_task(31), 5000);
        let start = a.len() - 3;
        assert_eq!(pairs(&a[..start]), pairs(&b[..start]));
        // A history that grew by a whole step moves the cut.
        assert_ne!(pairs(&fit(&agent_task(40), 5000)[..3]), pairs(&a[..3]));
    }

    #[test]
    fn a_prompt_is_fitted_by_its_own_tokens_until_it_fits() {
        // About 3 characters a token, plus 10 for the template.
        let count = |m: &[Msg]| -> Result<((), usize)> { Ok(((), chars(m) / 3 + 10)) };
        let h = agent_task(12);
        let (_, n) = to_tokens(&h, 4500, count).unwrap();
        assert_eq!(n, chars(&h) / 3 + 10, "a prompt that fits is measured once, as it is");
        let (_, n) = to_tokens(&h, 2000, count).unwrap();
        assert!((1000..=2000).contains(&n), "cut to fit, not much below: {n}");
        let (_, n) = to_tokens(&h, 100, count).unwrap();
        assert!(n > 100, "the system prompt alone doesn't fit");
    }
}
