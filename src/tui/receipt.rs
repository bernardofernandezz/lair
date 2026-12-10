//! The receipt block under an agent turn's answer: one header line with the verdict and the totals, then
//! the verdict's reason; `ctrl+o` expands it to one line per file, check, server and unbacked claim.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::markdown::truncate_display;
use super::theme::{self, DANGER, INK, MUTED, OK, SUBTEXT};
use crate::agent::receipt::{Mark, Receipt, Verdict};

pub fn render(r: &Receipt, width: usize, expanded: bool) -> Vec<Line<'static>> {
    let color = |m: Mark| match m {
        Mark::Ok => OK,
        Mark::Bad => DANGER,
        Mark::Info => SUBTEXT,
    };
    let dot = match r.verdict {
        Verdict::Verified => OK,
        Verdict::Failing => DANGER,
        Verdict::Unverified => SUBTEXT,
    };
    let mut lines = vec![
        Line::default(),
        Line::from(vec![
            Span::styled(" ● ", Style::default().fg(dot)),
            Span::styled("Receipt", Style::default().fg(INK).add_modifier(Modifier::BOLD)),
            Span::styled(format!(" · {}", truncate_display(&r.summary(), width.saturating_sub(14))), theme::subtext()),
        ]),
    ];
    let items = r.lines();
    let room = width.saturating_sub(10);
    let shown: Vec<(Mark, String)> = if expanded {
        items
    } else {
        let hidden = items.len().saturating_sub(1);
        let hint = if hidden > 0 { format!(" (+{hidden} · ctrl+o to expand)") } else { String::new() };
        items.into_iter().take(1).map(|(m, l)| (m, format!("{l}{hint}"))).collect()
    };
    for (i, (mark, text)) in shown.into_iter().enumerate() {
        let lead = if i == 0 { "   ⎿  " } else { "      " };
        lines.push(Line::from(vec![
            Span::styled(lead, Style::default().fg(MUTED)),
            Span::styled(format!("{} ", mark.glyph()), Style::default().fg(color(mark))),
            Span::styled(truncate_display(&text, room), theme::subtext()),
        ]));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::receipt::FileChange;

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    #[test]
    fn collapsed_it_shows_the_verdict_and_expanded_every_item() {
        let r = Receipt {
            verdict: Verdict::Verified,
            why: "`cargo test` passed after the last change".into(),
            files: vec![FileChange { path: "src/a.rs".into(), added: 3, removed: 1, created: false, deleted: false }],
            ..Default::default()
        };
        let collapsed = text(&render(&r, 100, false));
        assert_eq!(collapsed[1], " ● Receipt · verified · 1 file +3 −1");
        assert_eq!(collapsed[2], "   ⎿  ✓ verified: `cargo test` passed after the last change (+1 · ctrl+o to expand)");
        assert_eq!(collapsed.len(), 3);
        let expanded = text(&render(&r, 100, true));
        assert_eq!(expanded[3], "      • src/a.rs +3 −1");
    }
}
