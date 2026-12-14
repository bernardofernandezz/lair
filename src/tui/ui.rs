//! Ratatui renderer for the lair TUI, in lair's graphite + indigo palette:
//! - A bordered welcome header (emblem, version, model, workspace, tips) that scrolls away with the chat
//! - A transcript of raised user turns, bulleted replies, and one-line tool calls with `⎿` summaries
//! - An activity line (spinner, verb, elapsed, tokens) with the live HUD on its right
//! - A rounded composer box, a `/` and `@` palette under it, and a one-row status line
//! - A bordered approval box with numbered choices, and centered modals

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block as WidgetBlock, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
};
use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::lair::Lair;
use crate::models::AUTO;

use super::markdown::{render_mini_diff, truncate_display, wrap_plain};
use super::state::{
    App, COMMANDS, MAX_POPUP_ITEMS, Overlay, PendingApproval, WarmStatus, filter_commands, filter_files,
};
use super::theme::{
    self, ACCENT, ACCENT_BRIGHT, ACCENT_SOFT, DANGER, INK, MUTED, OK, PULSE, RULE, SPINNER, SUBTEXT, SURFACE,
    SURFACE_HI, VERBS, WARN, WARN_BRIGHT,
};

/// Maximum visible rows of the multi-line composer before internal scrolling kicks in.
const MAX_COMPOSER_ROWS: usize = 7;
/// Most lines of a command or arguments the approval box shows.
const APPROVAL_PREVIEW: usize = 6;

pub fn draw(frame: &mut Frame, app: &mut App, lair: &Lair) {
    let area = frame.area();
    if area.width < 20 || area.height < 8 {
        let msg = Paragraph::new("Resize terminal").style(theme::muted());
        frame.render_widget(msg, area);
        return;
    }

    // Box borders (2) + " ❯ " (3) + a right margin (1).
    let input_w = area.width.saturating_sub(6) as usize;
    let (wrapped_input, (cur_row, cur_col)) = app.input.visual_layout(input_w);
    let composer_h = wrapped_input.len().clamp(1, MAX_COMPOSER_ROWS) as u16 + 2;

    let focused = app.overlay.is_none() && app.pending_approval.is_none();
    let mut palette = if focused { palette_lines(app, area.width as usize) } else { Vec::new() };
    let status_h = u16::from(palette.is_empty());
    // The transcript keeps at least one row; the approval box and the palette share what is left.
    let mut room = area.height.saturating_sub(1 + composer_h + status_h + 1) as usize;
    let approval = app.pending_approval.as_ref().map(|p| {
        let lines =
            approval_lines(p, app.approval_selected, area.width.saturating_sub(4) as usize, room.saturating_sub(2));
        room = room.saturating_sub(lines.len() + 2);
        lines
    });
    palette.truncate(room);
    let approval_h = approval.as_ref().map_or(0, |l| l.len() as u16 + 2);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),
            Constraint::Length(approval_h),
            Constraint::Length(1),
            Constraint::Length(composer_h),
            Constraint::Length(palette.len() as u16),
            Constraint::Length(status_h),
        ])
        .split(area);

    render_transcript(frame, chunks[0], app);
    if let (Some(pending), Some(lines)) = (app.pending_approval.as_ref(), approval) {
        render_approval(frame, chunks[1], pending, lines, &app.sandbox_summary);
    }
    render_activity(frame, chunks[2], app);
    render_composer(frame, chunks[3], app, &wrapped_input, cur_row, cur_col);
    frame.render_widget(Paragraph::new(palette), chunks[4]);
    if status_h > 0 {
        render_status_line(frame, chunks[5], app);
    }

    // Centered modal overlays (`/model`, `/resume`, `/status`, `/help`, `/prompt`)
    if let Some(overlay) = app.overlay.clone() {
        dim_backdrop(frame, area);
        match overlay {
            Overlay::Models { filter, selected } => render_models_modal(frame, area, app, &filter, selected),
            Overlay::History { filter, selected, items } => {
                render_history_modal(frame, area, &filter, selected, &items);
            }
            Overlay::Status => render_status_modal(frame, area, app, lair),
            Overlay::Help { scroll } => render_help_modal(frame, area, app, scroll),
            Overlay::Prompt { scroll } => render_prompt_modal(frame, area, app, lair, scroll),
        }
    }
    theme::adapt(frame.buffer_mut());
}

/// Softly mutes cells behind a centered modal so floating dialogs read cleanly over dense code/chat.
fn dim_backdrop(frame: &mut Frame, area: Rect) {
    let buf = frame.buffer_mut();
    for y in area.y..area.y.saturating_add(area.height) {
        for x in area.x..area.x.saturating_add(area.width) {
            let cell = &mut buf[(x, y)];
            cell.set_fg(RULE);
            cell.set_bg(Color::Reset);
        }
    }
}

/// Keeps the leading spans that fit in `max` columns, cutting the last one with `…`; returns them and their width.
fn fit_spans(spans: Vec<Span<'static>>, max: usize) -> (Vec<Span<'static>>, usize) {
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let w = s.width();
        if used + w <= max {
            used += w;
            out.push(s);
            continue;
        }
        let cut = truncate_display(&s.content, max - used);
        used += cut.width();
        if !cut.is_empty() {
            out.push(Span::styled(cut, s.style));
        }
        break;
    }
    (out, used)
}

/// One row of the welcome box: `│ content… │`, `w` columns wide.
fn boxed(content: Vec<Span<'static>>, w: usize) -> Line<'static> {
    let border = Style::default().fg(RULE);
    let inner = w.saturating_sub(4);
    let (mut spans, used) = fit_spans(content, inner);
    spans.insert(0, Span::styled("│ ", border));
    spans.push(Span::raw(" ".repeat(inner - used)));
    spans.push(Span::styled(" │", border));
    Line::from(spans)
}

/// The welcome header: the first lines of the transcript, so it scrolls away as the chat grows.
fn welcome_lines(app: &App, w: usize) -> Vec<Line<'static>> {
    let w = w.max(20);
    let border = Style::default().fg(RULE);
    let mascot = theme::mascot_lines(app.needs_animation(), app.tick);

    let mut title = vec![
        Span::styled("lair", theme::bold_ink()),
        Span::styled(format!(" v{}", env!("CARGO_PKG_VERSION")), theme::muted()),
    ];
    let hw = hardware_badge(app);
    if !hw.is_empty() {
        title.push(Span::styled(format!("  ·  {hw}"), theme::muted()));
    }

    let (_, effort_name, effort_color) = theme::effort_badge(app.effort);
    let entry = app.current_model_entry();
    // The model name gives way first so where it runs stays readable.
    let info_w = w.saturating_sub(15);
    let mut model = vec![Span::styled(truncate_display(&app.model, (info_w / 2).max(16)), theme::bold_accent())];
    let node = entry.and_then(|m| m.node.clone()).or_else(|| Some(app.node_name.clone()).filter(|n| !n.is_empty()));
    if let Some(node) = node {
        model.push(Span::styled(format!(" on {node}"), theme::subtext()));
    }
    model.push(Span::styled(" · ", theme::muted()));
    model.push(Span::styled(format!("{effort_name} effort"), Style::default().fg(effort_color)));
    match &app.warm {
        WarmStatus::Loading(_) => {
            let spin = SPINNER[(app.tick as usize) % SPINNER.len()];
            model.push(Span::styled(format!(" · {spin} loading…"), theme::warn()));
        }
        WarmStatus::Error(e) => model.push(Span::styled(format!(" · {e}"), theme::danger())),
        WarmStatus::Ready | WarmStatus::Idle => {
            if app.model == AUTO {
                let n = app.models_cache.iter().filter(|m| m.chats()).count();
                model.push(Span::styled(format!(" · {n} models"), theme::muted()));
            } else if let Some(entry) = entry {
                let (dot, color) = if entry.loaded { ("● loaded", OK) } else { ("○ ready", MUTED) };
                model.push(Span::styled(" · ", theme::muted()));
                model.push(Span::styled(dot, Style::default().fg(color)));
                if entry.ctx > 0 {
                    model.push(Span::styled(format!(" · {} ctx", theme::format_ctx(entry.ctx)), theme::muted()));
                }
            }
        }
    }

    // A long path keeps its end, the folder you are in.
    let path = &app.workspace_short;
    let keep = info_w.saturating_sub(app.git_branch.as_ref().map_or(0, |b| b.width() + 4)).max(12);
    let path = if path.width() > keep {
        let tail: String = path.chars().rev().take(keep - 1).collect::<Vec<_>>().into_iter().rev().collect();
        format!("…{tail}")
    } else {
        path.clone()
    };
    let mut place = vec![Span::styled(path, theme::subtext())];
    if let Some(branch) = &app.git_branch {
        place.push(Span::styled(format!("  ⎇ {branch}"), theme::accent_soft()));
    }

    let key = |k: &'static str| Span::styled(k, theme::accent_soft());
    let text = |t: &'static str| Span::styled(t, theme::muted());
    let tips = [
        vec![key("/"), text(" commands  "), key("@"), text(" mention a file  "), key("?"), text(" shortcuts")],
        vec![key("shift+tab"), text(" switches plan, agent, auto and chat modes")],
        vec![key("ctrl+p"), text(" picks a model  "), key("ctrl+r"), text(" resumes a chat")],
    ];

    let mut lines = vec![Line::from(Span::styled(format!("╭{}╮", "─".repeat(w - 2)), border))];
    for (art, info) in mascot.into_iter().zip([title, model, place]) {
        let mut row = art.spans;
        row.push(Span::raw(" "));
        row.extend(info);
        lines.push(boxed(row, w));
    }
    lines.push(boxed(Vec::new(), w));
    for tip in tips {
        let mut row = vec![Span::raw(" ")];
        row.extend(tip);
        lines.push(boxed(row, w));
    }
    if !app.project_tips.is_empty() {
        lines.push(boxed(Vec::new(), w));
    }
    for task in &app.project_tips {
        lines.push(boxed(vec![Span::raw(" "), key("try "), Span::styled(task.clone(), theme::subtext())], w));
    }
    lines.push(Line::from(Span::styled(format!("╰{}╯", "─".repeat(w - 2)), border)));
    lines
}

/// Renders the visible window of the welcome header and the cached transcript, plus a minimal scrollbar.
fn render_transcript(frame: &mut Frame, view: Rect, app: &mut App) {
    let text_w = view.width.saturating_sub(2) as usize;
    let view_h = view.height as usize;
    // Built per frame (a dozen lines) since it animates; the history itself comes from the block caches.
    let header = welcome_lines(app, text_w);
    let (visible, total, max_scroll) = app.visible_transcript(text_w, view_h, header);

    let text_area = Rect { width: view.width.saturating_sub(1), ..view };
    frame.render_widget(Paragraph::new(visible), text_area);

    if total > view_h {
        let mut sb_state = ScrollbarState::new(max_scroll.saturating_add(1)).position(app.scroll);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(Some(" "))
            .thumb_symbol("┃")
            .thumb_style(Style::default().fg(RULE));
        frame.render_stateful_widget(scrollbar, view, &mut sb_state);
    }
}

/// The approval box's content: what will run, exactly, then the three numbered choices. Fits `room` rows.
fn approval_lines(pending: &PendingApproval, selected: usize, w: usize, room: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if room >= 5 {
        let mut head = vec![Span::styled(pending.label.clone(), theme::bold_ink())];
        if !pending.subject.is_empty() && pending.name != "run_command" {
            head.push(Span::styled(format!("  {}", pending.subject), theme::bold_accent()));
        }
        lines.push(Line::from(fit_spans(head, w).0));
        let mut preview = approval_preview(pending, w);
        let limit = (room - 5).min(APPROVAL_PREVIEW);
        if preview.len() > limit {
            let more = preview.len() - limit.saturating_sub(1);
            preview.truncate(limit.saturating_sub(1));
            if limit > 0 {
                preview.push(Line::from(Span::styled(format!("… +{more} more lines"), theme::muted())));
            }
        }
        lines.extend(preview);
        lines.push(Line::default());
    }
    let choices = ["Allow once".to_owned(), format!("Allow {} for this chat", pending.name), "Deny  (esc)".to_owned()];
    for (i, choice) in choices.into_iter().enumerate() {
        let active = i == selected;
        let (mark, style) = if active {
            ("❯ ", Style::default().fg(ACCENT_BRIGHT).add_modifier(Modifier::BOLD))
        } else {
            ("  ", theme::subtext())
        };
        let row = vec![
            Span::styled(mark, Style::default().fg(ACCENT_BRIGHT)),
            Span::styled(format!("{}. ", i + 1), if active { style } else { theme::muted() }),
            Span::styled(choice, style),
        ];
        lines.push(Line::from(fit_spans(row, w).0));
    }
    lines
}

/// The exact command, diff, or arguments a tool call wants to run with.
fn approval_preview(pending: &PendingApproval, w: usize) -> Vec<Line<'static>> {
    let args = &pending.arguments;
    let str_arg = |k: &str| args.get(k).and_then(Value::as_str);
    match (pending.name.as_str(), str_arg("command"), str_arg("find"), str_arg("replace"), str_arg("content")) {
        ("run_command", Some(cmd), ..) => {
            let first = vec![Span::styled("$ ", Style::default().fg(WARN_BRIGHT).add_modifier(Modifier::BOLD))];
            wrap_plain(cmd, w, theme::ink(), first, vec![Span::raw("  ")])
        }
        ("edit_file", _, Some(find), Some(replace), _) => render_mini_diff(find, replace, w, 0, APPROVAL_PREVIEW),
        ("write_file", .., Some(content)) => render_mini_diff("", content, w, 0, APPROVAL_PREVIEW),
        _ => {
            let pretty = serde_json::to_string_pretty(args).unwrap_or_default();
            if pretty.is_empty() || pretty == "{}" {
                return Vec::new();
            }
            pretty.lines().map(|l| Line::from(Span::styled(truncate_display(l, w), theme::subtext()))).collect()
        }
    }
}

fn render_approval(
    frame: &mut Frame,
    area: Rect,
    pending: &PendingApproval,
    lines: Vec<Line<'static>>,
    sandbox_summary: &str,
) {
    let card_area = Rect { x: area.x.saturating_add(1), width: area.width.saturating_sub(2), ..area };
    let mut block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(WARN))
        .title(Span::styled(format!(" Allow {}? ", pending.name), theme::bold_warn()))
        .title_bottom(Line::from(Span::styled(" ↑↓ enter · 1 2 3 · esc ", theme::muted())).right_aligned());
    if pending.name == "run_command" {
        block = block.title_bottom(Span::styled(format!(" sandbox: {sandbox_summary} "), theme::muted()));
    }
    let inner = block.inner(card_area);
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    frame.render_widget(Clear, card_area);
    frame.render_widget(block, card_area);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// What the active turn is doing, as `✦ Verb… (12s · ↓ 340 tokens · esc to interrupt)`.
fn activity_spans(app: &App) -> Vec<Span<'static>> {
    if app.pending_approval.is_some() {
        return vec![
            Span::styled("◆ ", theme::warn()),
            Span::styled("Waiting for your approval", Style::default().fg(WARN_BRIGHT)),
            Span::styled(" (1 2 3 · esc denies)", theme::muted()),
        ];
    }
    let Some(turn) = &app.active_turn else { return Vec::new() };
    let elapsed = turn.started.elapsed();
    let (glyph, verb, color) = if let Some(tool) = &turn.running_tool {
        (SPINNER[(app.tick as usize) % SPINNER.len()], tool.clone(), WARN)
    } else if turn.thinking_now {
        (PULSE[(app.tick as usize / 2) % PULSE.len()], "Thinking".to_owned(), ACCENT_SOFT)
    } else {
        let verb = VERBS[(elapsed.as_secs() / 4) as usize % VERBS.len()];
        (PULSE[(app.tick as usize / 2) % PULSE.len()], verb.to_owned(), ACCENT_BRIGHT)
    };
    let secs = elapsed.as_secs();
    let mut meta = if secs < 60 { format!("{secs}s") } else { theme::format_duration(elapsed) };
    let tokens = (turn.chars_received as f32 / 3.8) as usize;
    if tokens > 0 {
        meta.push_str(&format!(" · ↓ {} tokens", theme::format_count(tokens)));
    }
    meta.push_str(" · esc to interrupt");
    vec![
        Span::styled(format!("{glyph} "), Style::default().fg(color)),
        Span::styled(format!("{verb}…"), Style::default().fg(color)),
        Span::styled(format!(" ({meta})"), theme::muted()),
    ]
}

/// The row above the composer: activity, a toast, or a scroll hint on the left; the live HUD on the right.
fn render_activity(frame: &mut Frame, area: Rect, app: &App) {
    let mut left = vec![Span::raw("  ")];
    if let Some((msg, color)) = app.active_toast() {
        left.push(Span::styled(msg.to_owned(), Style::default().fg(color)));
    } else if app.is_busy() || app.pending_approval.is_some() {
        left.extend(activity_spans(app));
    } else if let WarmStatus::Loading(m) = &app.warm {
        let spin = SPINNER[(app.tick as usize) % SPINNER.len()];
        left.push(Span::styled(format!("{spin} "), theme::warn()));
        left.push(Span::styled(format!("Loading {m}…"), theme::subtext()));
    } else if !app.auto_follow && app.last_total_lines > app.last_viewport_h {
        let below = app.last_total_lines.saturating_sub(app.scroll + app.last_viewport_h);
        if below > 0 {
            left.push(Span::styled(format!("↓ {below} lines below · ctrl+end to jump"), theme::accent()));
        }
    }
    let total_w = area.width as usize;
    let (left, left_w) = fit_spans(left, total_w);
    let mut right = hud_spans(app, total_w.saturating_sub(left_w + 3));
    right.push(Span::raw(" "));
    let right_w: usize = right.iter().map(Span::width).sum();

    let mut spans = left;
    if left_w + right_w <= total_w {
        spans.push(Span::raw(" ".repeat(total_w - left_w - right_w)));
        spans.extend(right);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_composer(frame: &mut Frame, area: Rect, app: &App, wrapped: &[String], cur_row: usize, cur_col: usize) {
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::rule_style(app.pending_approval.is_some(), app.is_busy()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let view_h = inner.height as usize;
    let scroll_row = if cur_row >= view_h { cur_row + 1 - view_h } else { 0 };
    let caret = Style::default().fg(if app.pending_approval.is_some() { WARN } else { ACCENT_BRIGHT });
    let caret = caret.add_modifier(Modifier::BOLD);

    let mut lines = Vec::with_capacity(view_h);
    if app.input.is_empty() {
        let placeholder = if app.blocks.is_empty() {
            "Ask anything, or try \"explain this repository\""
        } else {
            "Reply…  (shift+enter for a new line)"
        };
        let avail = inner.width.saturating_sub(4) as usize;
        lines.push(Line::from(vec![
            Span::styled(" ❯ ", caret),
            Span::styled(truncate_display(placeholder, avail), theme::muted()),
        ]));
    } else {
        for (idx, row) in wrapped.iter().skip(scroll_row).take(view_h).enumerate() {
            let prefix = if scroll_row + idx == 0 { Span::styled(" ❯ ", caret) } else { Span::raw("   ") };
            lines.push(Line::from(vec![prefix, Span::styled(row.clone(), theme::ink())]));
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);

    // Place the terminal cursor inside the composer when no modal or approval box owns focus.
    if app.overlay.is_none() && app.pending_approval.is_none() {
        let cx = inner.x + 3 + (cur_col as u16).min(inner.width.saturating_sub(4));
        let cy = inner.y + (cur_row.saturating_sub(scroll_row) as u16).min(inner.height.saturating_sub(1));
        frame.set_cursor_position((cx, cy));
    }
}

/// The `/` command or `@` file palette shown under the composer, one row per match.
fn palette_lines(app: &App, w: usize) -> Vec<Line<'static>> {
    let row = |active: bool, name: String, name_w: usize, desc: &str| {
        let name_style =
            if active { Style::default().fg(ACCENT_BRIGHT).add_modifier(Modifier::BOLD) } else { theme::ink() };
        let mark = Span::styled(if active { "  ❯ " } else { "    " }, Style::default().fg(ACCENT_BRIGHT));
        let name = truncate_display(&name, name_w);
        let gap = " ".repeat(name_w.saturating_sub(name.width()) + 2);
        let spans = vec![
            mark,
            Span::styled(name, name_style),
            Span::raw(gap),
            Span::styled(desc.to_owned(), if active { theme::subtext() } else { theme::muted() }),
        ];
        Line::from(fit_spans(spans, w.saturating_sub(1)).0)
    };
    if let Some(q) = app.input.slash_query() {
        let matches = filter_commands(q);
        let sel = app.popup_selected.min(matches.len().saturating_sub(1));
        let start = (sel + 1).saturating_sub(MAX_POPUP_ITEMS);
        let name_w = (w / 3).clamp(12, 30);
        return matches
            .iter()
            .enumerate()
            .skip(start)
            .take(MAX_POPUP_ITEMS)
            .map(|(i, c)| {
                let name = if c.args.is_empty() { format!("/{}", c.name) } else { format!("/{} {}", c.name, c.args) };
                row(i == sel, name, name_w, c.desc)
            })
            .collect();
    }
    if let Some((_, q)) = app.input.mention_query() {
        let matches = filter_files(&app.workspace_files, q);
        let sel = app.popup_selected.min(matches.len().saturating_sub(1));
        return matches.iter().enumerate().map(|(i, p)| row(i == sel, format!("@{p}"), w, "")).collect();
    }
    Vec::new()
}

/// Joins `(priority, spans)` parts with ` · `, dropping the highest priority numbers first until they fit `max_w`.
fn fit_parts(mut parts: Vec<(u8, Vec<Span<'static>>)>, max_w: usize) -> Vec<Span<'static>> {
    let width = |parts: &[(u8, Vec<Span>)]| -> usize {
        parts.iter().flat_map(|(_, s)| s).map(Span::width).sum::<usize>() + 3 * parts.len().saturating_sub(1)
    };
    while width(&parts) > max_w && parts.len() > 1 {
        let Some(drop) = parts.iter().enumerate().max_by_key(|(_, (p, _))| *p).map(|(i, _)| i) else { break };
        parts.remove(drop);
    }
    let mut spans = Vec::new();
    for (i, (_, part)) in parts.into_iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", theme::muted()));
        }
        spans.extend(part);
    }
    fit_spans(spans, max_w).0
}

/// The row under the composer: mode, model, effort, context, what left the machine, sandbox; `? for shortcuts`.
fn render_status_line(frame: &mut Frame, area: Rect, app: &App) {
    let total_w = area.width as usize;
    let (icon, mode_name, mode_color) = app.mode.label();
    let mut parts = vec![
        (
            0,
            vec![Span::styled(
                format!("{icon} {mode_name}"),
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            )],
        ),
        (6, vec![Span::styled("shift+tab", theme::muted())]),
        (1, vec![Span::styled(truncate_display(&app.model, 32), theme::subtext())]),
    ];
    let (dot, effort_name, effort_color) = theme::effort_badge(app.effort);
    parts.push((5, vec![Span::styled(format!("{dot} {effort_name}"), Style::default().fg(effort_color))]));
    let pct = app.context_pct();
    if pct > 0 {
        let color = match pct {
            85.. => DANGER,
            60.. => WARN,
            _ => SUBTEXT,
        };
        parts.push((
            2,
            vec![Span::styled("ctx ", theme::muted()), Span::styled(theme::ctx_bar(pct), Style::default().fg(color))],
        ));
    }
    // What left this machine stays in view longest after the mode and model.
    let (badge, left_machine) = crate::egress::badge(&crate::egress::tally());
    parts.push((3, vec![Span::styled(badge, if left_machine { theme::warn() } else { theme::accent() })]));
    if let Some(cost) = crate::cost::badge(&crate::cost::summary()) {
        parts.push((4, vec![Span::styled(cost, theme::warn())]));
    }
    if app.mode.uses_agent() {
        parts.push((7, vec![Span::styled(format!("sandbox {}", app.sandbox_summary), theme::muted())]));
    }

    let help = "? for shortcuts ";
    let show_help = total_w >= 50;
    let budget = total_w.saturating_sub(2 + if show_help { help.width() + 2 } else { 0 });
    let mut spans = vec![Span::raw("  ")];
    spans.extend(fit_parts(parts, budget));
    if show_help {
        let used: usize = spans.iter().map(Span::width).sum();
        spans.push(Span::raw(" ".repeat(total_w.saturating_sub(used + help.width()))));
        spans.push(Span::styled(help, theme::muted()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn centered_rect(area: Rect, width_pct: u16, max_w: u16, max_h: u16) -> Rect {
    let w = ((area.width * width_pct) / 100).min(max_w).min(area.width.saturating_sub(2)).max(24);
    let h = max_h.min(area.height.saturating_sub(2)).max(8);
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

fn render_models_modal(frame: &mut Frame, area: Rect, app: &App, filter: &str, selected: usize) {
    let rows = app.filtered_models(filter);
    let modal = centered_rect(area, 82, 86, (rows.len() as u16 + 7).clamp(10, 22));
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(" Switch Model ", theme::bold_accent()));
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    // Filter bar
    let filter_line = if filter.is_empty() {
        Line::from(vec![
            Span::styled(" ⌕ ", theme::accent()),
            Span::styled("Type to filter local & peer models…", theme::muted()),
        ])
    } else {
        Line::from(vec![Span::styled(" ⌕ ", theme::accent()), Span::styled(filter.to_owned(), theme::bold_ink())])
    };
    frame.render_widget(Paragraph::new(filter_line), sections[0]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled("─".repeat(inner.width as usize), Style::default().fg(RULE)))),
        sections[1],
    );

    // Model list
    let list_h = sections[2].height as usize;
    let sel = selected.min(rows.len().saturating_sub(1));
    let start = if sel >= list_h { sel + 1 - list_h } else { 0 };
    let mut lines = Vec::new();
    if rows.is_empty() {
        lines.push(Line::from(Span::styled("   No matching chat models found.", theme::muted())));
    } else {
        for (i, m) in rows.iter().enumerate().skip(start).take(list_h) {
            let active = i == sel;
            let is_current = m.id == app.model;
            let bg = if active { SURFACE_HI } else { SURFACE };

            let status_dot = if m.is_auto {
                Span::styled("◇ ", Style::default().fg(ACCENT_SOFT).bg(bg))
            } else if m.loaded {
                Span::styled("● ", Style::default().fg(OK).bg(bg))
            } else {
                Span::styled("○ ", Style::default().fg(MUTED).bg(bg))
            };

            let mut meta = Vec::new();
            if m.is_auto {
                meta.push("auto-picks fastest fit".to_owned());
            } else {
                if !m.quant.is_empty() {
                    meta.push(m.quant.clone());
                }
                if m.size > 0 {
                    meta.push(theme::format_bytes(m.size));
                }
                if m.ctx > 0 {
                    meta.push(format!("{} ctx", theme::format_ctx(m.ctx)));
                }
                if m.thinks {
                    meta.push("think".to_owned());
                }
                if m.vision {
                    meta.push("vision".to_owned());
                }
                if m.tps > 0.0 {
                    let p = if m.measured { "" } else { "~" };
                    meta.push(format!("{p}{:.0} t/s", m.tps));
                }
            }
            let meta_str = meta.join(" · ");
            let meta_w = UnicodeWidthStr::width(meta_str.as_str());
            let name_max = (inner.width as usize).saturating_sub(meta_w + 10).max(16);
            let name = truncate_display(&m.id, name_max);
            let cur_mark = if is_current { " ✓" } else { "" };
            let used = 5 + UnicodeWidthStr::width(name.as_str()) + UnicodeWidthStr::width(cur_mark) + meta_w;
            let gap = (inner.width as usize).saturating_sub(used + 1);

            lines.push(Line::from(vec![
                Span::styled(if active { " ▸ " } else { "   " }, Style::default().fg(ACCENT_BRIGHT).bg(bg)),
                status_dot,
                Span::styled(
                    name,
                    Style::default()
                        .fg(if active { ACCENT_BRIGHT } else { INK })
                        .bg(bg)
                        .add_modifier(if active || is_current { Modifier::BOLD } else { Modifier::empty() }),
                ),
                Span::styled(cur_mark, Style::default().fg(OK).bg(bg)),
                Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                Span::styled(meta_str, Style::default().fg(if active { INK } else { SUBTEXT }).bg(bg)),
                Span::styled(" ", Style::default().bg(bg)),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines), sections[2]);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ↑↓ ", theme::accent()),
            Span::styled("select  ", theme::muted()),
            Span::styled("enter ", theme::accent()),
            Span::styled("switch  ", theme::muted()),
            Span::styled("u ", theme::warn()),
            Span::styled("unload  ", theme::muted()),
            Span::styled("r ", theme::accent_soft()),
            Span::styled("rescan  ", theme::muted()),
            Span::styled("esc ", theme::muted()),
            Span::styled("close", theme::muted()),
        ])),
        sections[3],
    );
}

fn render_history_modal(
    frame: &mut Frame,
    area: Rect,
    filter: &str,
    selected: usize,
    items: &[crate::store::Conversation],
) {
    let q = filter.trim().to_ascii_lowercase();
    let filtered: Vec<&crate::store::Conversation> = items
        .iter()
        .filter(|c| q.is_empty() || c.title.to_ascii_lowercase().contains(&q) || c.id.contains(&q))
        .collect();

    let modal = centered_rect(area, 80, 82, (filtered.len() as u16 + 7).clamp(10, 22));
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_SOFT))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(" Resume Conversation ", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)));
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let filter_line = if filter.is_empty() {
        Line::from(vec![
            Span::styled(" ⌕ ", theme::accent_soft()),
            Span::styled("Filter saved conversations…", theme::muted()),
        ])
    } else {
        Line::from(vec![Span::styled(" ⌕ ", theme::accent_soft()), Span::styled(filter.to_owned(), theme::bold_ink())])
    };
    frame.render_widget(Paragraph::new(filter_line), sections[0]);
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled("─".repeat(inner.width as usize), Style::default().fg(RULE)))),
        sections[1],
    );

    let list_h = sections[2].height as usize;
    let sel = selected.min(filtered.len().saturating_sub(1));
    let start = if sel >= list_h { sel + 1 - list_h } else { 0 };
    let mut lines = Vec::new();
    if filtered.is_empty() {
        lines.push(Line::from(Span::styled("   No saved conversations yet.", theme::muted())));
    } else {
        for (i, conv) in filtered.iter().enumerate().skip(start).take(list_h) {
            let active = i == sel;
            let bg = if active { SURFACE_HI } else { SURFACE };
            let title = if conv.title.is_empty() { "(untitled)" } else { conv.title.as_str() };
            let model_tag = conv.model.as_deref().unwrap_or("default");
            let meta = format!("{}{}", truncate_display(model_tag, 20), if conv.agent { " · agent" } else { "" });
            let meta_w = UnicodeWidthStr::width(meta.as_str());
            let title_max = (inner.width as usize).saturating_sub(meta_w + 8).max(16);
            let title_fit = truncate_display(title, title_max);
            let gap = (inner.width as usize).saturating_sub(4 + UnicodeWidthStr::width(title_fit.as_str()) + meta_w);
            lines.push(Line::from(vec![
                Span::styled(if active { " ▸ " } else { "   " }, Style::default().fg(ACCENT_SOFT).bg(bg)),
                Span::styled(
                    title_fit,
                    Style::default().fg(if active { ACCENT_BRIGHT } else { INK }).bg(bg).add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(" ".repeat(gap), Style::default().bg(bg)),
                Span::styled(meta, Style::default().fg(SUBTEXT).bg(bg)),
                Span::styled(" ", Style::default().bg(bg)),
            ]));
        }
    }
    frame.render_widget(Paragraph::new(lines), sections[2]);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" ↑↓ ", theme::accent_soft()),
            Span::styled("select  ", theme::muted()),
            Span::styled("enter ", theme::accent_soft()),
            Span::styled("open  ", theme::muted()),
            Span::styled("d ", theme::danger()),
            Span::styled("delete  ", theme::muted()),
            Span::styled("esc ", theme::muted()),
            Span::styled("close", theme::muted()),
        ])),
        sections[3],
    );
}

fn render_status_modal(frame: &mut Frame, area: Rect, app: &App, lair: &Lair) {
    let modal = centered_rect(area, 82, 82, 22);
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(" lair Status & Hardware ", theme::bold_accent()));
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);

    let mut lines = Vec::new();
    let kv = |k: &str, v: String, color: Color| {
        Line::from(vec![
            Span::styled(format!(" {:<14}", k), theme::subtext()),
            Span::styled(truncate_display(&v, inner.width.saturating_sub(16) as usize), Style::default().fg(color)),
        ])
    };

    lines.push(Line::from(Span::styled(" Hardware", theme::bold_accent())));
    let cpu = if app.hw.cpu.is_empty() {
        format!("{} threads", app.hw.cores)
    } else {
        format!("{} ({} threads)", app.hw.cpu, app.hw.cores)
    };
    lines.push(kv("CPU", cpu, INK));
    let ram = if app.hw.ram_free > 0 {
        format!("{} free / {} total", theme::format_bytes(app.hw.ram_free), theme::format_bytes(app.hw.ram))
    } else {
        theme::format_bytes(app.hw.ram)
    };
    lines.push(kv("RAM", ram, INK));
    if app.hw.gpus.is_empty() {
        lines.push(kv("Accelerator", format!("{} (no GPU detected)", app.hw.backend), SUBTEXT));
    } else {
        for gpu in &app.hw.gpus {
            let desc = format!(
                "{} · {} free / {} ({})",
                gpu.name,
                theme::format_bytes(gpu.free),
                theme::format_bytes(gpu.total),
                app.hw.backend
            );
            lines.push(kv("GPU", desc, OK));
        }
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(" Loaded Models", theme::bold_accent())));
    let loaded = lair.models.ps();
    if loaded.is_empty() {
        lines.push(Line::from(Span::styled(
            "   No model loaded in memory yet (loads automatically on first turn).",
            theme::muted(),
        )));
    } else {
        for m in loaded {
            let pct = (m.offload() * 100.0).round() as u32;
            let bar_fill = ((pct as usize) / 10).min(10);
            let bar = format!("{}{}", "▓".repeat(bar_fill), "░".repeat(10 - bar_fill));
            lines.push(Line::from(vec![
                Span::styled(" ● ", Style::default().fg(OK)),
                Span::styled(truncate_display(&m.id, 30), theme::bold_ink()),
                Span::styled(format!("  {bar} {pct}% GPU"), theme::accent()),
                Span::styled(
                    format!(" · {} ctx · {}", theme::format_ctx(m.ctx), theme::format_bytes(m.size)),
                    theme::muted(),
                ),
            ]));
        }
    }

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(" Session & Environment", theme::bold_accent())));
    lines.push(kv("Node", app.node_name.clone(), ACCENT));
    lines.push(kv("Workspace", app.workspace_short.clone(), INK));
    lines.push(kv("Sandbox", app.sandbox_summary.clone(), WARN));
    let peers = lair.peers.found();
    let peer_str = if peers.is_empty() {
        "none discovered".to_owned()
    } else {
        peers.iter().map(|p| format!("{} ({} models)", p.name, p.models.len())).collect::<Vec<_>>().join(", ")
    };
    lines.push(kv("Tailnet peers", peer_str, if peers.is_empty() { MUTED } else { ACCENT }));
    let skills_n = lair.skills.read().unwrap().list().iter().filter(|s| s.enabled).count();
    lines.push(kv("Skills", format!("{skills_n} enabled"), ACCENT_SOFT));

    lines.push(Line::default());
    lines.push(Line::from(Span::styled(" Press Esc or Enter to close", theme::muted())));

    frame.render_widget(Paragraph::new(lines), inner);
}

/// Keyboard shortcuts, as `(keys, what they do)`.
const SHORTCUTS: &[(&str, &str)] = &[
    ("enter", "send, or run a /command"),
    ("shift+enter", "new line (also alt+enter, ctrl+j)"),
    ("↑ / ↓", "move in the draft, then prompt history"),
    ("/  @", "command palette · mention a file"),
    ("!cmd  # note", "run a shell command · add to project instructions"),
    ("shift+tab", "cycle plan, agent, auto and chat mode"),
    ("ctrl+g", "approve the plan and run it"),
    ("alt+e", "cycle reasoning effort"),
    ("ctrl+p / ctrl+r", "switch model · resume a chat"),
    ("ctrl+o", "expand the latest tool output"),
    ("ctrl+t", "expand or collapse all of them"),
    ("ctrl+y", "copy the last reply"),
    ("ctrl+n / ctrl+l", "new chat · redraw the screen"),
    ("pgup / pgdn", "scroll (or the mouse wheel)"),
    ("ctrl+end", "jump to the latest line"),
    ("esc", "interrupt the reply · close"),
    ("ctrl+c", "clear, interrupt, twice to exit"),
    ("ctrl+d", "exit when the input is empty"),
    ("1 2 3 / ↑↓ enter", "answer an approval (also y a n)"),
];

fn render_help_modal(frame: &mut Frame, area: Rect, app: &mut App, scroll: usize) {
    let two_cols = area.width >= 130;
    // Each list has a heading and a blank line; stacked, another blank line sits between them.
    let rows = if two_cols { SHORTCUTS.len().max(COMMANDS.len()) + 2 } else { SHORTCUTS.len() + COMMANDS.len() + 5 };
    let modal = centered_rect(area, 90, 116, rows as u16 + 2);
    let hidden = (rows + 2).saturating_sub(modal.height as usize);
    // Written back so scrolling past either end doesn't need extra key presses to come back.
    let scroll = scroll.min(hidden);
    app.overlay = Some(Overlay::Help { scroll });
    let hint = if hidden > 0 { " ↑↓ scroll · esc to close " } else { " esc to close " };
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_SOFT))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(" Shortcuts ", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)))
        .title_bottom(Line::from(Span::styled(hint, theme::muted())).right_aligned());
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);

    let row = |k: String, v: &str, key_w: usize, w: usize| {
        let k = truncate_display(&k, key_w);
        let gap = " ".repeat(key_w.saturating_sub(k.width()) + 1);
        let spans = vec![
            Span::raw(" "),
            Span::styled(k, theme::bold_accent()),
            Span::raw(gap),
            Span::styled(v.to_owned(), theme::subtext()),
        ];
        Line::from(fit_spans(spans, w).0)
    };
    let col_w = if two_cols { inner.width as usize / 2 } else { inner.width as usize };
    let mut keys = vec![Line::from(Span::styled(" Keys", theme::bold_ink())), Line::default()];
    keys.extend(SHORTCUTS.iter().map(|(k, v)| row((*k).to_owned(), v, 17, col_w)));
    let mut cmds = vec![Line::from(Span::styled(" Commands", theme::bold_ink())), Line::default()];
    cmds.extend(COMMANDS.iter().map(|c| {
        let name = if c.args.is_empty() { format!("/{}", c.name) } else { format!("/{} {}", c.name, c.args) };
        row(name, c.desc, 22, col_w)
    }));
    if two_cols {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(inner);
        frame.render_widget(Paragraph::new(keys).scroll((scroll as u16, 0)), cols[0]);
        frame.render_widget(Paragraph::new(cmds).scroll((scroll as u16, 0)), cols[1]);
    } else {
        keys.push(Line::default());
        keys.extend(cmds);
        frame.render_widget(Paragraph::new(keys).scroll((scroll as u16, 0)), inner);
    }
}

/// The live HUD: where the model runs, memory, GPU layers, speed and peers online, dropping the
/// least telling parts first so it fits `max_w`.
fn hud_spans(app: &App, max_w: usize) -> Vec<Span<'static>> {
    let model = app.running_model();
    let entry = app.models_cache.iter().find(|m| m.id == model);
    // (priority: lower survives narrower terminals, spans), in display order.
    let mut parts: Vec<(u8, Vec<Span<'static>>)> = Vec::new();
    match entry.and_then(|m| m.node.clone()) {
        Some(peer) => parts.push((0, vec![Span::styled(format!("⇢ {peer}"), theme::accent_soft())])),
        None => {
            let here = if app.node_name.is_empty() { "local".to_owned() } else { app.node_name.clone() };
            parts.push((0, vec![Span::styled("◆ ", theme::accent()), Span::styled(here, theme::subtext())]));
            // Memory and layers are this machine's, so only shown when the model runs here.
            if let Some(mem) = theme::mem_label(&app.hw) {
                parts.push((2, vec![Span::styled(mem, theme::muted())]));
            }
            if let Some((_, gpu, layers)) = app.loaded_layers.iter().find(|(id, ..)| id == model) {
                parts.push((4, vec![Span::styled(format!("{gpu}/{layers} GPU layers"), theme::muted())]));
            }
        }
    }
    let live = app.active_turn.as_ref().map_or(0.0, |t| t.live_tps());
    let tps = [live, app.last_tps, entry.map_or(0.0, |m| m.tps)].into_iter().find(|&t| t > 0.0);
    if let Some(tps) = tps {
        parts.push((1, vec![Span::styled(format!("{tps:.0} tok/s"), theme::accent())]));
    }
    if app.peer_count > 0 {
        let noun = if app.peer_count == 1 { "peer" } else { "peers" };
        parts.push((3, vec![Span::styled(format!("⇄ {} {noun}", app.peer_count), theme::accent())]));
    }
    fit_parts(parts, max_w)
}

/// Characters of a message shown in `/prompt` before its middle is left out.
const PROMPT_MSG_CHARS: usize = 2000;

/// `/prompt`: the messages, model and sampling params of the conversation's last generation.
fn render_prompt_modal(frame: &mut Frame, area: Rect, app: &mut App, lair: &Lair, scroll: usize) {
    let modal = centered_rect(area, 90, 120, area.height);
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(" Last prompt · ↑↓ PgUp PgDn scroll · Esc close ", theme::bold_accent()));
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);

    let width = inner.width.saturating_sub(2) as usize;
    let mut lines = Vec::new();
    let prompts = lair.prompts.lock().unwrap();
    match app.conv_id.as_ref().and_then(|c| prompts.get(c)) {
        None => lines.push(Line::from(Span::styled(
            " Nothing has been sent to a model in this conversation since lair started.",
            theme::muted(),
        ))),
        Some(sent) => {
            let chars: usize = sent.prompt.iter().map(|m| m.content.chars().count()).sum();
            let p = &sent.params;
            let stop = if p.stop.is_empty() { String::new() } else { format!(" · stop {:?}", p.stop) };
            let grammar = p.grammar.as_ref().map_or(String::new(), |g| format!(" · grammar {} chars", g.len()));
            let sampling = format!(
                "temperature {} · top_p {} · top_k {} · min_p {} · repeat_penalty {} · max_tokens {} · seed {} · reasoning {}{}{}{}",
                p.temperature,
                p.top_p,
                p.top_k,
                p.min_p,
                p.repeat_penalty,
                p.max_tokens,
                p.seed.map_or("random".into(), |s| s.to_string()),
                p.reasoning,
                stop,
                grammar,
                if p.raw { " · raw (no chat template)" } else { "" },
            );
            let size = format!("{} messages · {chars} chars · ≈{} tokens", sent.prompt.len(), chars / 3);
            for (k, v) in [("Model", sent.model.clone()), ("Size", size), ("Sampling", sampling)] {
                let first = vec![Span::styled(format!(" {k:<10}"), theme::subtext())];
                lines.extend(wrap_plain(
                    &v,
                    width.saturating_sub(10),
                    theme::ink(),
                    first,
                    vec![Span::raw(" ".repeat(11))],
                ));
            }
            for m in &sent.prompt {
                let n = m.content.chars().count();
                let images = if m.images.is_empty() { String::new() } else { format!(" · {} images", m.images.len()) };
                lines.push(Line::default());
                lines.push(Line::from(vec![
                    Span::styled(format!(" {} ", m.role), theme::bold_accent()),
                    Span::styled(format!("{n} chars{images}"), theme::muted()),
                ]));
                let body = if n > PROMPT_MSG_CHARS {
                    let head: String = m.content.chars().take(PROMPT_MSG_CHARS * 3 / 4).collect();
                    let tail: String = m.content.chars().skip(n - PROMPT_MSG_CHARS / 4).collect();
                    format!("{head}\n[… {} chars left out …]\n{tail}", n - PROMPT_MSG_CHARS)
                } else {
                    m.content.clone()
                };
                lines.extend(wrap_plain(&body, width, theme::subtext(), vec![Span::raw(" ")], vec![Span::raw(" ")]));
            }
        }
    }
    drop(prompts);
    // Written back so scrolling past either end doesn't need extra key presses to come back.
    let scroll = scroll.min(lines.len().saturating_sub(inner.height as usize));
    app.overlay = Some(Overlay::Prompt { scroll });
    frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), inner);
}

fn hardware_badge(app: &App) -> String {
    if let Some(gpu) = app.hw.gpus.first() {
        let short_name = gpu.name.replace("NVIDIA GeForce ", "").replace("AMD Radeon ", "").replace("Apple ", "");
        if gpu.total > 0 {
            format!("{} · {} ({})", app.hw.backend, short_name, theme::format_bytes(gpu.total))
        } else {
            format!("{} · {}", app.hw.backend, short_name)
        }
    } else if app.hw.ram > 0 {
        format!("{} · {} RAM", app.hw.backend, theme::format_bytes(app.hw.ram))
    } else {
        app.hw.backend.to_owned()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::assets::Assets;
    use crate::config::Config;
    use crate::generation::{Params, Reasoning};
    use crate::hw::Hardware;
    use crate::lair::{Lair, Parts};
    use crate::models::ModelEntry;
    use crate::peers::Peers;
    use crate::skills::Catalog;
    use crate::store::Store;

    use serde_json::json;

    use super::*;
    use crate::tui::state::{Block, Mode};

    fn dummy_lair() -> Arc<Lair> {
        let engine = crate::engine::tests::test_engine();
        let http = crate::net::client();
        Arc::new(
            Lair::new(Parts {
                engine,
                peers: Peers::new(PathBuf::new(), 8080, http.clone(), PathBuf::new()),
                auto_name: "test".into(),
                store: Store::memory(),
                skills: Catalog::off(),
                assets: Assets::new(&[]),
                workspace: std::env::temp_dir(),
                params: Params::default(),
                flags: Config::default(),
                saved: Config::default(),
                http,
                mcp: crate::agent::mcp::Live::new(std::env::temp_dir().join("lair-test-mcp-none.json")),
            })
            .unwrap(),
        )
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    pub(in crate::tui) fn sample_app() -> App {
        let models = vec![ModelEntry {
            id: "Qwen2.5-Coder-7B-Q4_K_M".into(),
            loaded: true,
            ctx: 32768,
            tps: 48.0,
            measured: true,
            ..Default::default()
        }];
        let mut app = App::new(
            Some("c1".into()),
            String::new(),
            "Qwen2.5-Coder-7B-Q4_K_M".into(),
            Reasoning::Deep,
            Mode::Auto,
            None,
            PathBuf::from("/tmp/project"),
            Hardware {
                backend: "vulkan",
                ram: 32 * 1_073_741_824,
                ram_free: 20 * 1_073_741_824,
                cores: 16,
                ..Default::default()
            },
            models,
            "bubblewrap (auto)".into(),
        );
        app.node_name = "atlas".into();
        app.peer_count = 2;
        app.loaded_layers = vec![("Qwen2.5-Coder-7B-Q4_K_M".into(), 20, 28)];
        app
    }

    fn render(app: &mut App, lair: &Lair, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, app, lair)).unwrap();
        buffer_text(&term)
    }

    fn tool(name: &str, subject: &str, arguments: Value, output: &str) -> Block {
        Block::Tool {
            id: "t1".into(),
            name: name.into(),
            subject: subject.into(),
            arguments,
            state: crate::tui::state::ToolRunState::Done(crate::store::ToolStatus::Ok),
            output: output.into(),
        }
    }

    #[test]
    fn welcome_header_hud_and_status_line_fit_wide_and_narrow() {
        let lair = dummy_lair();
        let mut app = sample_app();
        let screen = render(&mut app, &lair, 100, 30);
        for want in [
            "╭──",
            &format!("lair v{}", env!("CARGO_PKG_VERSION")),
            "Qwen2.5-Coder-7B-Q4_K_M on atlas · high effort · ● loaded · 32k ctx",
            "/tmp/project",
            "@ mention a file",
            "shift+tab switches",
            "try map this project",
            "◆ atlas · RAM 12.0/32.0 GB · 20/28 GPU layers · 48 tok/s · ⇄ 2 peers",
            "▸▸ auto mode on · shift+tab · Qwen2.5-Coder-7B-Q4_K_M",
            "? for shortcuts",
            "Ask anything",
        ] {
            assert!(screen.contains(want), "missing {want:?}:\n{screen}");
        }

        // ~60 columns: the header and HUD shrink, the least telling parts go first, nothing overflows.
        let narrow = render(&mut app, &lair, 60, 24);
        for want in ["lair v", "on atlas", "◆ atlas", "48 tok/s", "auto mode on", "? for shortcuts", "╰──"] {
            assert!(narrow.contains(want), "60 cols, missing {want:?}:\n{narrow}");
        }
        assert!(!narrow.contains("GPU layers"), "{narrow}");

        app.last_tokens = 13_763;
        assert!(render(&mut app, &lair, 100, 30).contains("ctx ▰▰▰▱▱ 42%"), "context bar missing");
    }

    #[test]
    fn welcome_header_scrolls_away_as_the_chat_grows() {
        let lair = dummy_lair();
        let mut app = sample_app();
        app.push_block(Block::User { content: "Write a test".into() });
        let short = render(&mut app, &lair, 80, 30);
        assert!(short.contains("lair v") && short.contains("❯ Write a test"), "{short}");
        for i in 0..20 {
            app.push_block(Block::User { content: format!("question {i}") });
        }
        let long = render(&mut app, &lair, 80, 30);
        assert!(!long.contains("lair v") && long.contains("question 19"), "{long}");
        app.scroll_up(1000);
        assert!(render(&mut app, &lair, 80, 30).contains("lair v"), "scrolling up brings it back");
    }

    #[test]
    fn transcript_renders_markdown_replies_and_raised_user_turns() {
        let lair = dummy_lair();
        let mut app = sample_app();
        app.push_block(Block::User { content: "Write a test".into() });
        app.push_block(Block::Assistant {
            thinking: "Checking files".into(),
            think_elapsed: Some(std::time::Duration::from_millis(800)),
            content: "Here is a **test**:\n```rust\nfn ok() {}\n```".into(),
            streaming: false,
            stats: None,
        });
        let mut term = Terminal::new(TestBackend::new(80, 30)).unwrap();
        term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        let screen = buffer_text(&term);
        assert!(screen.contains("● Here is a test:") && screen.contains("╭─ rust"), "{screen}");
        assert!(screen.contains("▸ Thought for 0.8s"), "{screen}");
        let buf = term.backend().buffer();
        let y = (0..buf.area.height).find(|&y| buf[(1, y)].symbol() == "❯").expect("user turn");
        assert_eq!(buf[(1, y)].bg, theme::RAISED);
        assert_eq!(buf[(70, y)].bg, theme::RAISED, "the raised band spans the row");
    }

    #[test]
    fn tool_calls_collapse_to_a_summary_and_expand() {
        let lair = dummy_lair();
        let mut app = sample_app();
        let output: String = (1..=10).map(|i| format!("line {i}\n")).collect();
        app.push_block(tool("run_command", "cargo test", json!({"command": "cargo test"}), &output));
        let collapsed = render(&mut app, &lair, 80, 30);
        assert!(collapsed.contains("● run_command(cargo test)"), "{collapsed}");
        assert!(collapsed.contains("⎿  line 1") && collapsed.contains("line 3"), "{collapsed}");
        assert!(collapsed.contains("… +7 lines (ctrl+t to expand)") && !collapsed.contains("line 9"), "{collapsed}");

        assert!(app.toggle_last_expanded());
        let expanded = render(&mut app, &lair, 80, 30);
        assert!(expanded.contains("line 10") && !expanded.contains("+7 lines"), "{expanded}");

        app.push_block(tool("edit_file", "src/a.rs", json!({"find": "old()", "replace": "new()"}), "Edited src/a.rs"));
        let mut term = Terminal::new(TestBackend::new(60, 30)).unwrap();
        term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        let screen = buffer_text(&term);
        assert!(screen.contains("● edit_file(src/a.rs)") && screen.contains("⎿  Edited src/a.rs"), "{screen}");
        let buf = term.backend().buffer();
        let row = |text: &str| screen.lines().position(|l| l.contains(text)).unwrap() as u16;
        assert_eq!(buf[(8, row("- old()"))].bg, theme::DIFF_DEL_BG);
        assert_eq!(buf[(8, row("+ new()"))].fg, theme::OK);
    }

    #[test]
    fn approval_box_shows_the_exact_command_and_numbered_choices() {
        let lair = dummy_lair();
        let mut app = sample_app();
        app.mode = Mode::Agent;
        app.begin_turn("run the tests".into());
        app.apply_turn_event(crate::turn::Out::ToolCall {
            id: "t9".into(),
            name: "run_command".into(),
            label: "Run command".into(),
            subject: "cargo test --all".into(),
            arguments: json!({"command": "cargo test --all -- --nocapture"}),
            needs_approval: true,
        });
        for (w, h) in [(100, 30), (60, 24)] {
            let screen = render(&mut app, &lair, w, h);
            for want in [
                "Allow run_command?",
                "$ cargo test --all -- --nocapture",
                "❯ 1. Allow once",
                "2. Allow run_command for this chat",
                "3. Deny",
                "Waiting for your approval",
            ] {
                assert!(screen.contains(want), "{w} cols, missing {want:?}:\n{screen}");
            }
        }
        app.approval_selected = 2;
        assert!(render(&mut app, &lair, 80, 30).contains("❯ 3. Deny"));
        // A short terminal keeps the choices and drops the preview.
        let short = render(&mut app, &lair, 80, 12);
        assert!(short.contains("1. Allow once") && short.contains("❯ 3. Deny"), "{short}");
    }

    #[test]
    fn activity_line_palette_and_modals() {
        let lair = dummy_lair();
        let mut app = sample_app();
        app.begin_turn("hi".into());
        app.apply_turn_event(crate::turn::Out::Answer { text: "x".repeat(380) });
        let busy = render(&mut app, &lair, 100, 30);
        assert!(busy.contains("Working… (0s · ↓ 100 tokens · esc to interrupt)"), "{busy}");
        app.cancel_active_turn();

        // The `/` palette opens under the composer, in place of the status line.
        app.input.set("/mod");
        let screen = render(&mut app, &lair, 80, 30);
        let lines: Vec<&str> = screen.lines().collect();
        let bottom = lines.iter().rposition(|l| l.starts_with('╰')).unwrap();
        let model = lines.iter().position(|l| l.contains("/model [name|auto]")).unwrap();
        assert!(model > bottom, "{screen}");
        assert!(!screen.contains("? for shortcuts"));
        app.input.clear();

        app.conv_id = Some("c".into());
        let prompt =
            vec![crate::generation::Msg { role: "user".into(), content: "x\n".repeat(5000), ..Default::default() }];
        lair.remember_prompt("c", crate::turn::Sent { model: "m".into(), prompt, params: Params::default() });
        app.overlay = Some(Overlay::Prompt { scroll: 0 });
        assert!(render(&mut app, &lair, 100, 28).contains("≈3333 tokens"));
        app.overlay = Some(Overlay::Help { scroll: 0 });
        let help = render(&mut app, &lair, 140, 40);
        assert!(help.contains("ctrl+o") && help.contains("/best") && !help.contains("↑↓ scroll"), "{help}");
        // The classic terminal shows a part, says there is more, and its last line can be reached.
        let top = render(&mut app, &lair, 80, 24);
        assert!(top.contains("shift+enter") && top.contains("↑↓ scroll") && !top.contains("/exit"), "{top}");
        app.overlay = Some(Overlay::Help { scroll: usize::MAX });
        let end = render(&mut app, &lair, 80, 24);
        assert!(end.contains("/exit") && end.contains("/help") && !end.contains("shift+enter"), "{end}");
        let Some(Overlay::Help { scroll }) = app.overlay else { panic!() };
        assert!(scroll < 60, "back inside the text, so one ↑ moves it");

        for overlay in [
            Overlay::Models { filter: String::new(), selected: 0 },
            Overlay::History { filter: String::new(), selected: 0, items: vec![] },
            Overlay::Status,
            Overlay::Help { scroll: 0 },
            Overlay::Prompt { scroll: usize::MAX },
        ] {
            app.overlay = Some(overlay);
            render(&mut app, &lair, 60, 20);
        }

        app.overlay = None;
        assert!(render(&mut app, &lair, 16, 6).contains("Resize terminal"));
    }
}
