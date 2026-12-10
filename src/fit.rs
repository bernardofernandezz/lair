//! Making a conversation fit a model's context. lair's chat shortens old tool results and drops old
//! messages by a rough character budget; the engine fits any prompt too long for the context the same
//! way, measured in tokens, instead of refusing it.

use anyhow::Result;

use crate::agent;
use crate::generation::Msg;

/// Put before the first message kept when older ones were dropped, so the model knows.
const DROPPED: &str = "[Earlier messages were left out to fit the context.]\n\n";

pub fn chars(msgs: &[Msg]) -> usize {
    msgs.iter().map(|m| m.content.chars().count()).sum()
}

/// A tool result that may be shortened. The plan is not: it is short, and it is what keeps a long task on
/// course.
fn is_result(m: &Msg) -> bool {
    m.role == "user"
        && m.content.starts_with("<tool_response")
        && !m.content.starts_with("<tool_response name=\"update_plan\"")
}

/// How many messages at the start of `history` (its system messages left out) are never dropped: a
/// summary's opening exchange ([`crate::compact::opening`]), which holds the user's requests. With only
/// one message after it, that message comes first.
fn pinned(history: &[Msg]) -> usize {
    if history.len() > 3 && history[0].content.starts_with("<summary>") { 2 } else { 0 }
}

/// `m` with its output left out, if it is a tool result long enough to be worth it.
fn elided(m: &Msg) -> Option<String> {
    let n = m.content.chars().count();
    (is_result(m) && n >= 300).then(|| {
        let name = m.content.split('"').nth(1).unwrap_or("tool");
        agent::render_result(name, &format!("[{n} characters left out to fit the context; run it again if needed]"))
    })
}

/// Shortens the oldest tool results until the prompt fits in `max_chars`, so a long agent task doesn't
/// overflow the context. The last two stay whole: the model is working from them.
pub fn elide(prompt: &mut [Msg], max_chars: usize) {
    let mut size = chars(prompt);
    let results: Vec<usize> = (0..prompt.len()).filter(|&i| is_result(&prompt[i])).collect();
    for &i in &results[..results.len().saturating_sub(2)] {
        if size <= max_chars {
            break;
        }
        if let Some(short) = elided(&prompt[i]) {
            size = size - prompt[i].content.chars().count() + short.chars().count();
            prompt[i].content = short;
        }
    }
}

/// Drops the oldest messages (never the last one) until the history fits in `max_chars`, and never
/// starts on an assistant message, which many chat templates reject. A summary's opening exchange stays.
pub fn trim(history: &mut Vec<Msg>, max_chars: usize) {
    let mut size = chars(history);
    let from = pinned(history);
    while history.len() > from + 1 && (size > max_chars || history[from].role != "user") {
        size -= history.remove(from).content.chars().count();
    }
}

/// `msgs` cut to about `max_chars` characters: the oldest messages dropped behind a note saying so, then
/// the oldest tool results shortened ([`elide`]), and as a last resort the middle of the longest message
/// left cut out. The system messages at the start (the client's instructions and tools) are never
/// touched, so a prompt whose system part alone is too long stays too long. A summary's opening exchange
/// is never dropped, only cut when it is the longest message left.
///
/// What is removed is quantized, for the KV cache. Clients resend the whole growing history every turn
/// and the fit is worked out again each time; cutting just the excess would move the cut every turn,
/// changing the prompt's start and wasting the cached prefix. So dropping and eliding each remove their
/// excess rounded up to whole `step`s, oldest first: while the history grows by less than a step, each
/// turn removes exactly what the last one did and the kept prompt starts with the same text. When the cut
/// does move, it frees a step, enough for several more turns. Dropping is decided before eliding, on the
/// size with every long tool result shortened plus room for the last two whole, which only grows with
/// the history: a later turn never drops less.
pub fn fit(msgs: &[Msg], max_chars: usize, step: usize) -> Vec<Msg> {
    let least = |m: &Msg| elided(m).map_or(m.content.chars().count(), |s| s.chars().count());
    let instructions = msgs.iter().take_while(|m| m.role == "system").count();
    let excess = |size: usize| size.saturating_sub(max_chars).div_ceil(step) * step;
    let kept = instructions + pinned(&msgs[instructions..]);
    let mut out = msgs[..kept].to_vec();
    let mut rest = msgs[kept..].to_vec();
    // Room for the last two results whole: the most any two in a row take, which only grows with the
    // history, but at least a step and at most two.
    let extra: Vec<usize> =
        rest.iter().filter(|m| is_result(m)).map(|m| m.content.chars().count() - least(m)).collect();
    let whole = extra.windows(2).map(|w| w[0] + w[1]).max().unwrap_or(extra.iter().sum()).clamp(step, 2 * step);
    let mut over = excess(chars(&out) + rest.iter().map(least).sum::<usize>() + whole + DROPPED.len());
    let before = rest.len();
    if over > 0 {
        // shortcut: a tool result left first, its call dropped, stays: dropping it would leave a call
        // first, which can't start the history either, and so on through a whole agent task.
        while rest.len() > 1 && (over > 0 || rest[0].role != "user") {
            over = over.saturating_sub(least(&rest.remove(0)));
        }
    }
    let note = if rest.len() < before { DROPPED.len() } else { 0 };
    out.extend(rest);
    let size = chars(&out) + note;
    // The rounded excess can pass the whole size when the budget is far below a step.
    elide(&mut out, size.saturating_sub(excess(size)).saturating_sub(note));
    if note > 0 {
        out[kept].content.insert_str(0, DROPPED);
    }
    let size = chars(&out);
    if size > max_chars
        && let Some(m) =
            out[instructions..].iter_mut().filter(|m| m.role != "system").max_by_key(|m| m.content.chars().count())
    {
        cut(m, size - max_chars);
    }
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
/// its own chars per token give, tightened until it fits or the budget runs out. Returns the last thing
/// measured, which the caller refuses if it is still too long.
///
/// The fit's step comes from `room`, not from the budget: the budget drifts a little every turn with
/// the history's chars per token, and a step that drifted with it would move the cut.
pub fn to_tokens<T>(
    msgs: &[Msg],
    room: usize,
    mut measure: impl FnMut(&[Msg]) -> Result<(T, usize)>,
) -> Result<(T, usize)> {
    let (mut made, mut n) = measure(msgs)?;
    let asked = n;
    let system = chars(&msgs[..msgs.iter().take_while(|m| m.role == "system").count()]);
    // A quarter of what room is left after the system part, at about 3 chars a token.
    let step = ((room * 3).saturating_sub(system) / 4).max(1);
    let mut budget = chars(msgs) * room / n.max(1);
    while n > room {
        (made, n) = measure(&fit(msgs, budget, step))?;
        if budget == 0 {
            break;
        }
        // Lower by a step at least: part of the prompt (the system part, images) doesn't shrink with it.
        budget = (budget * room / n.max(1)).min(budget.saturating_sub(step));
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

    fn pairs(m: &[Msg]) -> Vec<(String, String)> {
        m.iter().map(|m| (m.role.clone(), m.content.clone())).collect()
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
        let mut h = crate::compact::opening("asked: x").to_vec();
        h.extend([msg("user", "old"), msg("assistant", "b".repeat(50).as_str()), msg("user", "new")]);
        trim(&mut h, 100);
        let kept: Vec<&str> = h.iter().map(|m| m.content.as_str()).collect();
        assert!(kept[0].contains("asked: x") && kept[2] == "new" && h.len() == 3, "the summary stays: {kept:?}");
    }

    #[test]
    fn fitting_keeps_the_plan_and_the_summary() {
        let plan = msg("user", &agent::render_result("update_plan", &"[ ] step\n".repeat(60)));
        let mut h = vec![msg("user", "go"), plan.clone(), result("a"), result("b"), result("c"), result("d")];
        elide(&mut h, 0);
        assert_eq!(h[1].content, plan.content, "the plan stays whole");
        assert!(h[2].content.contains("left out") && !h[4].content.contains("left out"));

        let mut h = vec![msg("system", "s")];
        h.extend(crate::compact::opening("asked: x"));
        h.extend(agent_task(30).split_off(1));
        let f = fit(&h, 5000, 1250);
        assert!(f.len() < h.len() && chars(&f) <= 5000, "{} messages kept", f.len());
        assert!(f[1].content.contains("asked: x"), "the summary is not dropped");
        assert!(f[3].role == "user" && f[3].content.starts_with(DROPPED), "the note goes after it");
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
        assert_eq!(fit(&h, size, (size) / 4).len(), h.len(), "nothing changes when it fits");

        let elided = fit(&h, size - 1500, (size - 1500) / 4);
        assert_eq!(elided.len(), h.len(), "eliding was enough");
        assert!(elided[3].content.contains("left out") && !elided[13].content.contains("left out"), "oldest first");

        let long = agent_task(30);
        let dropped = fit(&long, 5000, (5000) / 4);
        assert_eq!(dropped[0].content, long[0].content, "the system prompt stays whole");
        assert_eq!(dropped[1].role, "user", "never starts on the assistant");
        assert!(dropped[1].content.starts_with(DROPPED));
        assert!(dropped.len() < long.len() && dropped.iter().any(|m| m.content.contains("characters left out")));
        assert_eq!(dropped.last().unwrap().content, long.last().unwrap().content, "the last is kept");
        assert!(chars(&dropped) <= 5000);
        // Room is kept for the largest two results in a row, but no more than two steps of it.
        let mut early = long.clone();
        early[3] = msg("user", &agent::render_result("read_file", &"x".repeat(20_000)));
        early[5] = early[3].clone();
        let f = fit(&early, 8000, 2000);
        assert!(f.len() > 10 && chars(&f) <= 8000, "{} messages kept", f.len());

        let mut huge = h.clone();
        huge.push(msg("user", &format!("start{}end", "x".repeat(5000))));
        let cut = fit(&huge, 2000, (2000) / 4);
        assert_eq!(cut.len(), 2, "the system prompt and the last message");
        let last = &cut[1].content;
        assert!(last.starts_with(DROPPED) && last.contains("start") && last.ends_with("end"));
        assert!(last.contains("characters left out to fit the context …]") && chars(&cut) <= 2000);
    }

    #[test]
    fn a_grown_history_keeps_the_same_fitted_start() {
        let before = agent_task(30);
        let a = fit(&before, 5000, (5000) / 4);
        assert!(a.len() < before.len(), "something was dropped");
        let mut after = before.clone();
        after.push(msg("user", "and the tests?"));
        let b = fit(&after, 5000, (5000) / 4);
        assert_eq!(pairs(&a), pairs(&b[..a.len()]), "the same messages removed, so the same start");
        // Another tool step lets the result before it be elided, but drops the same.
        let b = fit(&agent_task(31), 5000, (5000) / 4);
        let start = a.len() - 3;
        assert_eq!(pairs(&a[..start]), pairs(&b[..start]));
        // A history that grew by a whole step moves the cut.
        assert_ne!(pairs(&fit(&agent_task(40), 5000, (5000) / 4)[..3]), pairs(&a[..3]));

        // Only eliding: over by less than a step, then grown by a message, elides the same.
        let h = agent_task(8);
        let max = chars(&h) - 500;
        let a = fit(&h, max, (max) / 4);
        assert_eq!(a.len(), h.len());
        let mut after = h.clone();
        after.push(msg("user", "and the tests?"));
        assert_eq!(pairs(&a), pairs(&fit(&after, max, (max) / 4)[..a.len()]));
    }

    #[test]
    fn a_long_agent_task_fits_every_turn_and_only_ever_drops_more() {
        // Code at 2.5 characters a token, prose at 4, and 6 tokens a message for the template.
        let count = |m: &[Msg]| -> Result<(Vec<Msg>, usize)> {
            let len = |m: &Msg| m.content.chars().count();
            let n = m.iter().map(|m| 6 + if m.content.contains('{') { len(m) * 2 / 5 } else { len(m) / 4 }).sum();
            Ok((m.to_vec(), n))
        };
        for (room, mut seed) in [(32768, 1u64), (32768, 7), (8192, 42)] {
            let mut rand = |n: usize| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (seed >> 33) as usize % n
            };
            let mut h = vec![msg("system", &"s".repeat(12_000)), msg("user", "fix the bug")];
            let (mut last, mut dropped, mut moves): (Vec<Msg>, _, _) = (vec![], 0, 0);
            for i in 0..300 {
                h.push(msg("assistant", &format!("<tool_call>{i}</tool_call>")));
                let text = if rand(2) == 0 { "{" } else { "a" };
                h.push(msg("user", &agent::render_result("read_file", &text.repeat(300 + rand(3000)))));
                let (fitted, n) = to_tokens(&h, room, count).unwrap();
                assert!(n <= room, "turn {i}: {n}");
                let now = h.len() - fitted.len();
                assert!(now >= dropped, "turn {i}: {dropped} dropped, then {now}");
                // Else the same start, but for results shortened further on, oldest first, and the one that
                // just became third to last.
                let start = last.len().saturating_sub(3);
                if now > dropped {
                    moves += 1;
                } else if let Some(k) = (0..start).find(|&k| last[k].content != fitted[k].content) {
                    let short = |m: &Msg| m.content.contains("characters left out");
                    assert!(short(&fitted[k]) && !short(&last[k]), "turn {i}: message {k} came back");
                    moves += 1;
                }
                (last, dropped) = (fitted, now);
            }
            assert!(room < 32768 || moves <= 30, "the start moved {moves} times");
        }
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

        // A system prompt at a character a token doesn't shrink with the budget, so the first fit falls short.
        let mut calls = 0;
        let dense = |m: &[Msg]| -> Result<((), usize)> {
            calls += 1;
            Ok(((), m[0].content.len() + chars(&m[1..]) / 4))
        };
        let mut h = agent_task(30);
        h[0].content = "s".repeat(1500);
        let (_, n) = to_tokens(&h, 3000, dense).unwrap();
        assert!(n <= 3000 && (3..=5).contains(&calls), "{n} tokens after {calls} measures");
    }

    #[test]
    fn a_budget_far_below_a_step_does_not_underflow() {
        let h = vec![
            msg("system", "s"),
            msg("user", "go"),
            result("a"),
            msg("assistant", "x"),
            msg("user", &"q".repeat(500)),
        ];
        let out = fit(&h, 10, 10_000);
        assert_eq!(out[0].content, "s");
        assert!(out.last().unwrap().content.contains("left out"), "the last message is cut instead");
    }
}
