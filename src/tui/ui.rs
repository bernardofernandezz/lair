//! Ratatui renderer for the lair TUI.
//!
//! Draws a Claude Code-inspired layout elevated with lair's graphite + indigo palette:
//! - Minimalist top hero (pixel brand emblem + hardware/model/workspace metadata) on a calm canvas
//! - Full-width hairline rules framing an auto-expanding multi-line composer
//! - Right-aligned effort + context pill directly above the composer
//! - Mode cycle indicator (`shift+tab to cycle`) + model speed telemetry below the composer
//! - Inline approval cards, floating `/` and `@` autocomplete palettes, and centered modals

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
use super::state::{App, MAX_POPUP_ITEMS, Overlay, PendingApproval, WarmStatus, filter_commands, filter_files};
use super::theme::{
    self, ACCENT, ACCENT_BRIGHT, ACCENT_SOFT, DANGER, INK, MUTED, OK, PULSE, RULE, SPINNER, SUBTEXT, SURFACE,
    SURFACE_HI, WARN, WARN_BRIGHT,
};

/// Maximum visible rows of the multi-line composer before internal scrolling kicks in.
const MAX_COMPOSER_ROWS: usize = 7;

pub fn draw(frame: &mut Frame, app: &mut App, lair: &Lair) {
    let area = frame.area();
    if area.width < 20 || area.height < 8 {
        let msg = Paragraph::new("Resize terminal").style(theme::muted());
        frame.render_widget(msg, area);
        return;
    }

    let inner_input_w = area.width.saturating_sub(4) as usize; // " ❯ " + right margin
    let (wrapped_input, (cur_row, cur_col)) = app.input.visual_layout(inner_input_w);
    let composer_rows = wrapped_input.len().clamp(1, MAX_COMPOSER_ROWS) as u16;

    // Inline approval card height (only visible when awaiting user confirmation in Ask mode)
    let approval_h = app.pending_approval.as_ref().map_or(0, |a| approval_height(a, area.width as usize));

    // Layout: [main canvas] [optional approval] [status/effort strip] [top rule] [composer] [bot rule] [footer]
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(4),
            Constraint::Length(approval_h),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(composer_rows),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    let main_area = chunks[0];
    let approval_area = chunks[1];
    let status_area = chunks[2];
    let top_rule_area = chunks[3];
    let composer_area = chunks[4];
    let bot_rule_area = chunks[5];
    let footer_area = chunks[6];

    // 1. Main canvas: either calm welcome hero or scrollable conversation transcript
    if app.blocks.is_empty() {
        render_welcome(frame, main_area, app);
    } else {
        render_transcript(frame, main_area, app);
    }

    // 2. Inline approval card (if pending)
    if let Some(pending) = app.pending_approval.as_ref()
        && approval_area.height > 0
    {
        render_approval(frame, approval_area, pending, &app.sandbox_summary);
    }

    // 3. Status + right-aligned effort strip directly above the top composer divider
    render_status_strip(frame, status_area, app);

    // 4. Full-width hairline dividers framing the composer
    let rstyle = theme::rule_style(app.pending_approval.is_some(), app.is_busy());
    let rule_line = Line::from(Span::styled("─".repeat(area.width as usize), rstyle));
    frame.render_widget(Paragraph::new(rule_line.clone()), top_rule_area);
    frame.render_widget(Paragraph::new(rule_line), bot_rule_area);

    // 5. Multi-line composer + exact cursor positioning
    render_composer(frame, composer_area, app, &wrapped_input, cur_row, cur_col);

    // 6. Footer mode & model telemetry strip
    render_footer(frame, footer_area, app);

    // 7. Floating `/` or `@` autocomplete palette (anchored cleanly above the top composer rule)
    if app.overlay.is_none() && app.pending_approval.is_none() {
        render_autocomplete(frame, area, top_rule_area.y, app);
    }

    // 8. Centered modal overlays (`/model`, `/resume`, `/status`, `/help`)
    if let Some(overlay) = app.overlay.clone() {
        dim_backdrop(frame, area);
        match overlay {
            Overlay::Models { filter, selected } => render_models_modal(frame, area, app, &filter, selected),
            Overlay::History { filter, selected, items } => {
                render_history_modal(frame, area, &filter, selected, &items);
            }
            Overlay::Status => render_status_modal(frame, area, app, lair),
            Overlay::Help => render_help_modal(frame, area),
            Overlay::Prompt { scroll } => render_prompt_modal(frame, area, app, lair, scroll),
        }
    }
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

/// Renders the calm Claude Code-inspired welcome header with the pixel brand emblem.
fn render_welcome(frame: &mut Frame, area: Rect, app: &App) {
    if area.height < 4 {
        return;
    }
    let hero = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(1).min(4),
    };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(12), Constraint::Min(10)])
        .split(hero);

    let mascot = theme::mascot_lines(app.needs_animation(), app.tick);
    frame.render_widget(Paragraph::new(mascot.to_vec()), cols[0]);

    let info_w = cols[1].width as usize;

    // Line 1: lair vX.Y.Z · ◆ backend (GPU)
    let mut line1 = vec![
        Span::styled("lair", theme::bold_ink()),
        Span::styled(format!(" v{}", env!("CARGO_PKG_VERSION")), theme::muted()),
    ];
    let hw_badge = hardware_badge(app);
    if !hw_badge.is_empty() {
        line1.push(Span::styled("  ·  ", theme::muted()));
        line1.push(Span::styled("◆ ", Style::default().fg(ACCENT)));
        line1.push(Span::styled(truncate_display(&hw_badge, info_w.saturating_sub(18)), theme::subtext()));
    }

    // Line 2: Model with <effort> effort · status
    let (_, effort_name, effort_color) = theme::effort_badge(app.effort);
    let mut line2 = vec![
        Span::styled(truncate_display(&app.model, info_w.min(36)), theme::bold_accent()),
        Span::styled(" with ", theme::subtext()),
        Span::styled(format!("{effort_name} effort"), Style::default().fg(effort_color)),
    ];
    match &app.warm {
        WarmStatus::Loading(_) => {
            let spin = SPINNER[(app.tick as usize) % SPINNER.len()];
            line2.push(Span::styled(format!("  ·  {spin} loading…"), Style::default().fg(WARN)));
        }
        WarmStatus::Error(e) => {
            line2.push(Span::styled(format!("  ·  {}", truncate_display(e, 28)), theme::danger()));
        }
        WarmStatus::Ready | WarmStatus::Idle => {
            if app.model == AUTO {
                let n = app.models_cache.iter().filter(|m| !m.embedding).count();
                line2.push(Span::styled(format!("  ·  {n} models available"), theme::muted()));
            } else if let Some(entry) = app.current_model_entry() {
                let dot = if entry.loaded { ("● loaded", OK) } else { ("○ ready", MUTED) };
                line2.push(Span::styled("  ·  ", theme::muted()));
                line2.push(Span::styled(dot.0, Style::default().fg(dot.1)));
                if entry.ctx > 0 {
                    line2.push(Span::styled(format!(" · {} ctx", theme::format_ctx(entry.ctx)), theme::muted()));
                }
            }
        }
    }

    // Line 3: ~/workspace (git branch) · peers
    let mut line3 =
        vec![Span::styled(truncate_display(&app.workspace_short, info_w.saturating_sub(20)), theme::muted())];
    if let Some(branch) = &app.git_branch {
        line3.push(Span::styled("  ⎇ ", Style::default().fg(ACCENT_SOFT)));
        line3.push(Span::styled(truncate_display(branch, 24), Style::default().fg(ACCENT_SOFT)));
    }

    let line4 = hud_spans(app, info_w);
    frame.render_widget(
        Paragraph::new(vec![Line::from(line1), Line::from(line2), Line::from(line3), Line::from(line4)]),
        cols[1],
    );
}

/// Renders the compact top chrome + cached visible transcript window + minimal scrollbar.
fn render_transcript(frame: &mut Frame, area: Rect, app: &mut App) {
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1), Constraint::Min(1)])
        .split(area);

    // Compact 1-row top chrome bar
    let top = layout[0];
    let left_label = if app.conv_title.is_empty() { &app.workspace_short } else { &app.conv_title };
    let mut right = hud_spans(app, (top.width as usize).saturating_sub(24));
    right.push(Span::raw(" "));
    let right_w: usize = right.iter().map(Span::width).sum();
    let left_budget = (top.width as usize).saturating_sub(right_w + 12);

    let left_spans = vec![
        Span::styled(" ◆ ", Style::default().fg(ACCENT)),
        Span::styled("lair", theme::bold_ink()),
        Span::styled("  ", Style::default()),
        Span::styled(truncate_display(left_label, left_budget), theme::subtext()),
    ];
    let left_w: usize = left_spans.iter().map(Span::width).sum();
    let gap = (top.width as usize).saturating_sub(left_w + right_w);
    let mut top_spans = left_spans;
    top_spans.push(Span::raw(" ".repeat(gap)));
    top_spans.extend(right);
    frame.render_widget(Paragraph::new(Line::from(top_spans)), top);

    // Subtle hairline separator under top chrome
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled("─".repeat(area.width as usize), Style::default().fg(RULE)))),
        layout[1],
    );

    // Scrollable transcript viewport — ONLY slices visible lines from cached blocks!
    let view = layout[2];
    let text_w = view.width.saturating_sub(2) as usize;
    let view_h = view.height as usize;
    let (visible, total, max_scroll) = app.visible_transcript(text_w, view_h);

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

fn approval_height(pending: &PendingApproval, width: usize) -> u16 {
    let preview_lines = approval_preview_lines(pending, width).len();
    // top border + header + preview + action bar + bottom border
    (preview_lines + 4).clamp(4, 10) as u16
}

fn approval_preview_lines(pending: &PendingApproval, width: usize) -> Vec<Line<'static>> {
    if pending.name == "edit_file"
        && let (Some(find), Some(replace)) = (
            pending.arguments.get("find").and_then(Value::as_str),
            pending.arguments.get("replace").and_then(Value::as_str),
        )
    {
        return render_mini_diff(find, replace, width.saturating_sub(4), 1, 2);
    }
    if pending.name == "run_command"
        && let Some(cmd) = pending.arguments.get("command").and_then(Value::as_str)
    {
        return vec![Line::from(vec![
            Span::styled(" $ ", Style::default().fg(WARN_BRIGHT).add_modifier(Modifier::BOLD)),
            Span::styled(truncate_display(cmd, width.saturating_sub(10)), Style::default().fg(INK).bg(SURFACE_HI)),
        ])];
    }
    let pretty = serde_json::to_string(&pending.arguments).unwrap_or_default();
    if pretty.is_empty() || pretty == "{}" {
        return Vec::new();
    }
    vec![Line::from(vec![
        Span::raw(" "),
        Span::styled(truncate_display(&pretty, width.saturating_sub(8)), theme::subtext()),
    ])]
}

fn render_approval(frame: &mut Frame, area: Rect, pending: &PendingApproval, sandbox_summary: &str) {
    let card_area = Rect { x: area.x.saturating_add(1), width: area.width.saturating_sub(2), ..area };
    let title = if pending.name == "run_command" {
        format!(" Allow action · sandbox: {sandbox_summary} ")
    } else {
        " Allow action ".to_owned()
    };
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(WARN))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(title, theme::bold_warn()));
    let inner = block.inner(card_area);
    frame.render_widget(Clear, card_area);
    frame.render_widget(block, card_area);

    let mut lines = Vec::new();
    let mut head = vec![
        Span::styled(" ▸ ", Style::default().fg(WARN_BRIGHT)),
        Span::styled(pending.label.clone(), theme::bold_ink()),
    ];
    if !pending.subject.is_empty() {
        head.push(Span::styled(
            format!("  {}", truncate_display(&pending.subject, inner.width.saturating_sub(20) as usize)),
            theme::bold_accent(),
        ));
    }
    lines.push(Line::from(head));
    lines.extend(approval_preview_lines(pending, inner.width as usize));
    lines.push(Line::from(vec![
        Span::raw(" "),
        Span::styled(" y / enter ", Style::default().fg(Color::Rgb(16, 20, 20)).bg(OK).add_modifier(Modifier::BOLD)),
        Span::styled(" Allow once   ", theme::subtext()),
        Span::styled(" a ", Style::default().fg(Color::Rgb(16, 20, 20)).bg(ACCENT).add_modifier(Modifier::BOLD)),
        Span::styled(" Allow for chat   ", theme::subtext()),
        Span::styled(" n / esc ", Style::default().fg(Color::Rgb(24, 16, 18)).bg(DANGER).add_modifier(Modifier::BOLD)),
        Span::styled(" Deny", theme::subtext()),
    ]));
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Renders the 1-row status strip right above the composer divider, mirroring Claude Code's `● high · /effort`.
fn render_status_strip(frame: &mut Frame, area: Rect, app: &App) {
    let mut left: Vec<Span<'static>> = Vec::new();

    if let Some((msg, color)) = app.active_toast() {
        left.push(Span::raw("  "));
        left.push(Span::styled(msg.to_owned(), Style::default().fg(color)));
    } else if let Some(turn) = &app.active_turn {
        let pulse = PULSE[(app.tick as usize / 2) % PULSE.len()];
        let elapsed = theme::format_duration(turn.started.elapsed());
        left.push(Span::raw("  "));
        if let Some(tool) = &turn.running_tool {
            let spin = SPINNER[(app.tick as usize) % SPINNER.len()];
            left.push(Span::styled(format!("{spin} "), Style::default().fg(WARN)));
            left.push(Span::styled(format!("Running {tool}…"), Style::default().fg(WARN_BRIGHT)));
            left.push(Span::styled(format!(" · {elapsed}"), theme::muted()));
        } else if turn.thinking_now {
            left.push(Span::styled(format!("{pulse} "), Style::default().fg(ACCENT_SOFT)));
            left.push(Span::styled("Thinking…", Style::default().fg(ACCENT_SOFT)));
            left.push(Span::styled(format!(" {elapsed}"), theme::muted()));
        } else {
            left.push(Span::styled(format!("{pulse} "), Style::default().fg(ACCENT_BRIGHT)));
            left.push(Span::styled("Generating…", Style::default().fg(ACCENT_BRIGHT)));
            let live = turn.live_tps();
            if live > 0.0 {
                left.push(Span::styled(format!(" ~{live:.1} tok/s"), theme::subtext()));
            }
            left.push(Span::styled(format!(" · {elapsed}"), theme::muted()));
        }
        left.push(Span::styled("  ·  esc to stop", theme::muted()));
    } else if let WarmStatus::Loading(m) = &app.warm {
        let spin = SPINNER[(app.tick as usize) % SPINNER.len()];
        left.push(Span::raw("  "));
        left.push(Span::styled(format!("{spin} "), Style::default().fg(WARN)));
        let fitted = truncate_display(m, 36);
        let tail = if fitted.ends_with('…') { "" } else { "…" };
        left.push(Span::styled(format!("Loading {fitted}{tail}"), theme::subtext()));
    } else if !app.auto_follow && app.last_total_lines > app.last_viewport_h {
        let below = app.last_total_lines.saturating_sub(app.scroll + app.last_viewport_h);
        if below > 0 {
            left.push(Span::raw("  "));
            left.push(Span::styled(format!("↓ {below} lines below · End to jump"), Style::default().fg(ACCENT)));
        }
    }

    // Right side: optional context % pill + Claude Code-style `● high · /effort`
    let mut right: Vec<Span<'static>> = Vec::new();
    let pct = app.context_pct();
    if pct > 0 {
        let pct_color = if pct >= 85 {
            DANGER
        } else if pct >= 60 {
            WARN
        } else {
            SUBTEXT
        };
        right.push(Span::styled("ctx ", theme::muted()));
        right.push(Span::styled(theme::ctx_bar(pct), Style::default().fg(pct_color)));
        right.push(Span::styled("  ·  ", theme::muted()));
    }
    let (dot, effort_name, effort_color) = theme::effort_badge(app.effort);
    right.push(Span::styled(format!("{dot} "), Style::default().fg(effort_color)));
    right.push(Span::styled(effort_name, Style::default().fg(SUBTEXT)));
    right.push(Span::styled(" · /effort ", theme::muted()));

    let left_w: usize = left.iter().map(Span::width).sum();
    let right_w: usize = right.iter().map(Span::width).sum();
    let total_w = area.width as usize;

    let mut spans = Vec::new();
    if left_w + right_w < total_w {
        spans.extend(left);
        spans.push(Span::raw(" ".repeat(total_w - left_w - right_w)));
        spans.extend(right);
    } else {
        // Keep right effort pill intact if terminal is narrow
        let pad = total_w.saturating_sub(right_w);
        spans.push(Span::raw(" ".repeat(pad)));
        spans.extend(right);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_composer(frame: &mut Frame, area: Rect, app: &App, wrapped: &[String], cur_row: usize, cur_col: usize) {
    let view_h = area.height as usize;
    let scroll_row = if cur_row >= view_h { cur_row + 1 - view_h } else { 0 };
    let caret_color = if app.pending_approval.is_some() { WARN } else { ACCENT_BRIGHT };

    let mut lines = Vec::with_capacity(view_h);
    if app.input.is_empty() {
        let placeholder = if app.blocks.is_empty() {
            "Try \"explain this repository\"  ·  / for commands  ·  @ for files"
        } else {
            "Reply…  (shift+enter for newline, / for commands, @ for files)"
        };
        let avail = area.width.saturating_sub(4) as usize;
        lines.push(Line::from(vec![
            Span::styled(" ❯ ", Style::default().fg(caret_color).add_modifier(Modifier::BOLD)),
            Span::styled(truncate_display(placeholder, avail), theme::muted()),
        ]));
    } else {
        for (idx, row) in wrapped.iter().skip(scroll_row).take(view_h).enumerate() {
            let prefix = if scroll_row + idx == 0 {
                Span::styled(" ❯ ", Style::default().fg(caret_color).add_modifier(Modifier::BOLD))
            } else {
                Span::styled(" · ", theme::muted())
            };
            lines.push(Line::from(vec![prefix, Span::styled(row.clone(), theme::ink())]));
        }
    }
    frame.render_widget(Paragraph::new(lines), area);

    // Place the terminal cursor inside the composer when no modal or approval bar owns focus.
    if app.overlay.is_none() && app.pending_approval.is_none() {
        let cx = area.x + 3 + (cur_col as u16).min(area.width.saturating_sub(4));
        let cy = area.y + (cur_row.saturating_sub(scroll_row) as u16).min(area.height.saturating_sub(1));
        frame.set_cursor_position((cx, cy));
    }
}

/// Renders the footer line below the composer divider, mirroring Claude Code's mode hint + live speed.
fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let (icon, mode_name, mode_color) = app.mode.label();
    let mut left = vec![
        Span::raw("  "),
        Span::styled(format!("{icon} {mode_name}"), Style::default().fg(mode_color).add_modifier(Modifier::BOLD)),
        Span::styled(" (shift+tab to cycle)", theme::muted()),
    ];
    if area.width >= 76 {
        left.push(Span::styled(" · /model · /help", theme::muted()));
    }

    let mut right: Vec<Span<'static>> = Vec::new();
    if area.width >= 60 {
        let max_model = if area.width >= 110 { 36 } else { 24 };
        let model_short = truncate_display(&app.model, max_model);
        right.push(Span::styled(model_short, theme::subtext()));
        let tps = if app.last_tps > 0.0 { app.last_tps } else { app.current_model_entry().map_or(0.0, |m| m.tps) };
        if tps > 0.0 {
            right.push(Span::styled(format!(" · {tps:.0} t/s"), theme::accent()));
        }
        right.push(Span::raw(" "));
    }

    // What left this machine, always in view; on a narrow footer it shrinks to fit, down to its icon.
    let (badge, left_machine) = crate::egress::badge(&crate::egress::tally());
    let room = (area.width as usize)
        .saturating_sub(left.iter().map(Span::width).sum::<usize>() + right.iter().map(Span::width).sum::<usize>() + 4);
    if room > 0 {
        let fit = badge.width() <= room || room >= 12;
        let badge = if fit { truncate_display(&badge, room) } else { badge.chars().take(1).collect() };
        let style = if left_machine { theme::warn() } else { theme::accent() };
        let sep = if right.is_empty() { " " } else { " · " };
        right.splice(0..0, [Span::styled(badge, style), Span::styled(sep, theme::muted())]);
    }

    let left_w: usize = left.iter().map(Span::width).sum();
    let right_w: usize = right.iter().map(Span::width).sum();
    let total_w = area.width as usize;

    let mut spans = left;
    if left_w + right_w < total_w {
        spans.push(Span::raw(" ".repeat(total_w - left_w - right_w)));
        spans.extend(right);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// Renders the floating `/` command or `@` file autocomplete palette right above the composer.
fn render_autocomplete(frame: &mut Frame, full: Rect, top_rule_y: u16, app: &App) {
    if top_rule_y < 4 {
        return;
    }

    if let Some(q) = app.input.slash_query() {
        let matches = filter_commands(q);
        if matches.is_empty() {
            return;
        }
        let shown = matches.len().min(MAX_POPUP_ITEMS);
        let box_h = (shown + 2) as u16;
        let box_w = full.width.saturating_sub(4).clamp(32, 72);
        let popup = Rect { x: full.x + 2, y: top_rule_y.saturating_sub(box_h), width: box_w, height: box_h };
        let block = WidgetBlock::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT))
            .style(Style::default().bg(SURFACE))
            .title(Span::styled(" Commands · tab complete · enter run ", theme::accent()));
        let inner = block.inner(popup);
        frame.render_widget(Clear, popup);
        frame.render_widget(block, popup);

        let sel = app.popup_selected.min(matches.len().saturating_sub(1));
        let start = if sel >= shown { sel + 1 - shown } else { 0 };
        let mut lines = Vec::with_capacity(shown);
        for (i, cmd) in matches.iter().enumerate().skip(start).take(shown) {
            let active = i == sel;
            let bg = if active { SURFACE_HI } else { SURFACE };
            let name_col =
                if cmd.args.is_empty() { format!("/{}", cmd.name) } else { format!("/{} {}", cmd.name, cmd.args) };
            let fitted_name = truncate_display(&name_col, 24);
            let name_w = UnicodeWidthStr::width(fitted_name.as_str());
            let gutter = 26usize.saturating_sub(name_w);
            let desc_w = (inner.width as usize).saturating_sub(3 + name_w + gutter + 1);
            let desc = truncate_display(cmd.desc, desc_w);
            let used = 3 + name_w + gutter + UnicodeWidthStr::width(desc.as_str());
            let pad = (inner.width as usize).saturating_sub(used);
            lines.push(Line::from(vec![
                Span::styled(if active { " ▸ " } else { "   " }, Style::default().fg(ACCENT_BRIGHT).bg(bg)),
                Span::styled(
                    fitted_name,
                    Style::default().fg(if active { ACCENT_BRIGHT } else { INK }).bg(bg).add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(" ".repeat(gutter), Style::default().bg(bg)),
                Span::styled(desc, Style::default().fg(if active { INK } else { SUBTEXT }).bg(bg)),
                Span::styled(" ".repeat(pad), Style::default().bg(bg)),
            ]));
        }
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    if let Some((_, q)) = app.input.mention_query() {
        let matches = filter_files(&app.workspace_files, q);
        if matches.is_empty() {
            return;
        }
        let shown = matches.len().min(MAX_POPUP_ITEMS);
        let box_h = (shown + 2) as u16;
        let box_w = full.width.saturating_sub(4).clamp(32, 68);
        let popup = Rect { x: full.x + 2, y: top_rule_y.saturating_sub(box_h), width: box_w, height: box_h };
        let block = WidgetBlock::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(ACCENT_SOFT))
            .style(Style::default().bg(SURFACE))
            .title(Span::styled(" Workspace files · tab / enter to insert ", theme::accent_soft()));
        let inner = block.inner(popup);
        frame.render_widget(Clear, popup);
        frame.render_widget(block, popup);

        let sel = app.popup_selected.min(matches.len().saturating_sub(1));
        let mut lines = Vec::with_capacity(shown);
        for (i, path) in matches.iter().enumerate().take(shown) {
            let active = i == sel;
            let bg = if active { SURFACE_HI } else { SURFACE };
            let shown_path = truncate_display(path, inner.width.saturating_sub(5) as usize);
            let pad = (inner.width as usize).saturating_sub(3 + UnicodeWidthStr::width(shown_path.as_str()));
            lines.push(Line::from(vec![
                Span::styled(if active { " ▸ " } else { "   " }, Style::default().fg(ACCENT_SOFT).bg(bg)),
                Span::styled(
                    shown_path,
                    Style::default().fg(if active { ACCENT_BRIGHT } else { INK }).bg(bg).add_modifier(if active {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::styled(" ".repeat(pad), Style::default().bg(bg)),
            ]));
        }
        frame.render_widget(Paragraph::new(lines), inner);
    }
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

fn render_help_modal(frame: &mut Frame, area: Rect) {
    let modal = centered_rect(area, 82, 80, 22);
    let block = WidgetBlock::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_SOFT))
        .style(Style::default().bg(SURFACE))
        .title(Span::styled(
            " lair TUI · Shortcuts & Commands ",
            Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(modal);
    frame.render_widget(Clear, modal);
    frame.render_widget(block, modal);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(inner);

    let row = |k: &str, v: &str| {
        Line::from(vec![
            Span::styled(format!(" {:<14}", k), theme::bold_accent()),
            Span::styled(v.to_owned(), theme::subtext()),
        ])
    };

    let keys = vec![
        Line::from(Span::styled(" Keybindings", theme::bold_ink())),
        Line::default(),
        row("Enter", "Send message / run command"),
        row("Shift+Enter", "Insert newline (also Ctrl+J)"),
        row("Shift+Tab", "Cycle Agent / Auto / Chat mode"),
        row("Alt+E", "Cycle reasoning effort"),
        row("Ctrl+P", "Switch model (/model)"),
        row("Ctrl+R", "Resume saved chat (/resume)"),
        row("Ctrl+T", "Expand / collapse thinking"),
        row("Ctrl+Y", "Copy last reply (OSC 52)"),
        row("Ctrl+N", "Start a new conversation"),
        row("Ctrl+L", "Redraw terminal screen"),
        row("PgUp / PgDn", "Scroll transcript (or mouse wheel)"),
        row("Esc", "Stop generation / close modal"),
        row("Ctrl+D", "Exit when input is empty"),
    ];

    let cmds = vec![
        Line::from(Span::styled(" Slash Commands", theme::bold_ink())),
        Line::default(),
        row("/model [id]", "Switch local or peer model"),
        row("/effort [lvl]", "Set none, low, medium or high thinking"),
        row("/mode [m]", "Set agent, auto, or chat mode"),
        row("/new", "Start a fresh conversation"),
        row("/resume", "Open conversation history"),
        row("/think", "Toggle thinking & tool outputs"),
        row("/copy", "Copy last answer to clipboard"),
        row("/tools", "List workspace & MCP tools"),
        row("/skills", "Show loaded skills & triggers"),
        row("/status", "Inspect hardware & loaded models"),
        row("/verify [cmd]", "Check agent edits; off to stop"),
        row("/escalate", "Retry last prompt on a bigger model"),
        row("/machine [n]", "List machines / use one's model"),
        row("/undo [N]", "Revert the agent's last file edits"),
        row("/timeline", "List undoable file edits"),
        row("/prompt", "Inspect what the model last received"),
        row("/exit", "Quit lair cleanly"),
        Line::default(),
        Line::from(Span::styled(" Type @ to autocomplete workspace files.", theme::muted())),
        Line::from(Span::styled(" Press Esc or Enter to close.", theme::muted())),
    ];

    frame.render_widget(Paragraph::new(keys), cols[0]);
    frame.render_widget(Paragraph::new(cmds), cols[1]);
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
    let width = |parts: &[(u8, Vec<Span>)]| -> usize {
        parts.iter().flat_map(|(_, s)| s).map(Span::width).sum::<usize>() + 3 * parts.len().saturating_sub(1)
    };
    while width(&parts) > max_w {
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
    spans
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
mod tests {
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

    #[test]
    fn renders_welcome_transcript_and_modals_across_terminal_sizes() {
        let lair = dummy_lair();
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

        // 1. Welcome state
        let mut term = Terminal::new(TestBackend::new(100, 28)).unwrap();
        term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        let screen = buffer_text(&term);
        assert!(screen.contains("lair"), "hero header missing");
        assert!(screen.contains("Qwen2.5-Coder-7B-Q4_K_M"), "model name missing");
        assert!(screen.contains("high · /effort"), "effort pill missing");
        assert!(screen.contains("auto mode on"), "footer mode indicator missing");
        assert!(screen.contains("◆ atlas · RAM 12.0/32.0 GB · 20/28 GPU layers · 48 tok/s · ⇄ 2 peers"), "{screen}");

        // HUD degrades on narrow terminals: where the model runs and its speed stay.
        for (w, gone) in [(60, "⇄"), (80, "GPU layers"), (120, "")] {
            let mut t = Terminal::new(TestBackend::new(w, 24)).unwrap();
            t.draw(|f| draw(f, &mut app, &lair)).unwrap();
            let s = buffer_text(&t);
            assert!(s.contains("◆ atlas") && s.contains("48 tok/s"), "{w} cols:\n{s}");
            assert!(gone.is_empty() || !s.contains(gone), "{w} cols:\n{s}");
        }

        // 2. Slash popup
        app.input.set("/mod");
        term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        assert!(buffer_text(&term).contains("/model"));
        app.input.clear();

        // 3. Conversation + models modal + status modal + help modal
        app.push_block(Block::User { content: "Write a test".into() });
        app.push_block(Block::Assistant {
            thinking: "Checking files".into(),
            think_elapsed: Some(std::time::Duration::from_millis(800)),
            content: "Here is a **test**:\n```rust\nfn ok() {}\n```".into(),
            streaming: false,
            stats: None,
        });
        term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        let chat_screen = buffer_text(&term);
        assert!(chat_screen.contains("Write a test"));
        assert!(chat_screen.contains("╭─ rust"));
        assert!(chat_screen.contains("◆ atlas · RAM 12.0/32.0 GB"), "{chat_screen}");
        for w in [60, 80, 120] {
            let mut t = Terminal::new(TestBackend::new(w, 24)).unwrap();
            t.draw(|f| draw(f, &mut app, &lair)).unwrap();
            assert!(buffer_text(&t).contains("◆ atlas"), "{w} cols");
        }
        app.last_tokens = 13_763;
        term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        assert!(buffer_text(&term).contains("ctx ▰▰▰▱▱ 42%"), "context bar missing");

        app.conv_id = Some("c".into());
        let prompt =
            vec![crate::generation::Msg { role: "user".into(), content: "x\n".repeat(5000), ..Default::default() }];
        lair.remember_prompt("c", crate::turn::Sent { model: "m".into(), prompt, params: Params::default() });
        app.overlay = Some(Overlay::Prompt { scroll: 0 });
        term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        assert!(buffer_text(&term).contains("≈3333 tokens"));

        for overlay in [
            Overlay::Models { filter: String::new(), selected: 0 },
            Overlay::History { filter: String::new(), selected: 0, items: vec![] },
            Overlay::Status,
            Overlay::Help,
            Overlay::Prompt { scroll: usize::MAX },
        ] {
            app.overlay = Some(overlay);
            term.draw(|f| draw(f, &mut app, &lair)).unwrap();
        }

        // 4. Tiny terminal gracefully degrades without panicking
        app.overlay = None;
        let mut tiny = Terminal::new(TestBackend::new(16, 6)).unwrap();
        tiny.draw(|f| draw(f, &mut app, &lair)).unwrap();
        assert!(buffer_text(&tiny).contains("Resize terminal"));
    }
}
