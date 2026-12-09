//! Fast streaming Markdown renderer, syntax highlighter, and Unicode-aware line wrapper.
//!
//! Designed for incremental TUI rendering: unclosed code fences and inline spans degrade cleanly
//! while tokens stream in, and all wrapping uses `unicode-width` so accents, emojis, and wide CJK
//! characters align accurately without overflowing the viewport.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

use super::theme::{
    self, ACCENT, ACCENT_BRIGHT, ACCENT_SOFT, DANGER, INK, MUTED, OK, RULE, SUBTEXT, SURFACE, SURFACE_HI, WARN,
};

/// Renders Markdown `src` into styled, wrapped Ratatui lines fitting within `width` columns,
/// indented by `left_pad` spaces on the left.
pub fn render_markdown(src: &str, width: usize, left_pad: usize) -> Vec<Line<'static>> {
    let width = width.max(left_pad + 12);
    let inner = width - left_pad;
    let pad = " ".repeat(left_pad);

    let mut out = Vec::new();
    let lines: Vec<&str> = src.split('\n').collect();
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i].trim_end_matches('\r');
        let trimmed = raw.trim_start();

        // Fenced code block (``` or ~~~)
        if let Some((fence_ch, fence_len, lang)) = parse_fence_open(trimmed) {
            i += 1;
            let mut code_lines = Vec::new();
            let mut closed = false;
            while i < lines.len() {
                let l = lines[i].trim_end_matches('\r');
                if is_fence_close(l.trim_start(), fence_ch, fence_len) {
                    closed = true;
                    i += 1;
                    break;
                }
                code_lines.push(l);
                i += 1;
            }
            render_code_block(&mut out, &code_lines, lang, closed, inner, &pad);
            continue;
        }

        // Blank line — collapse consecutive blanks into a single visual separator.
        if trimmed.is_empty() {
            if out.last().is_some_and(|l: &Line| !l.spans.is_empty()) {
                out.push(Line::default());
            }
            i += 1;
            continue;
        }

        // Horizontal rule
        if is_hr(trimmed) {
            let rule = "─".repeat(inner.min(72));
            out.push(Line::from(vec![Span::raw(pad.clone()), Span::styled(rule, Style::default().fg(RULE))]));
            i += 1;
            continue;
        }

        // Markdown table (header row + separator row)
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_sep(lines[i + 1].trim()) {
            let mut rows = vec![split_table_row(trimmed)];
            i += 2;
            while i < lines.len() {
                let t = lines[i].trim();
                if t.is_empty() || !t.contains('|') {
                    break;
                }
                rows.push(split_table_row(t));
                i += 1;
            }
            render_table(&mut out, &rows, inner, &pad);
            continue;
        }

        // Headings (# .. ####)
        if let Some((level, rest)) = parse_heading(trimmed) {
            let (base_style, marker) = match level {
                1 => (Style::default().fg(ACCENT_BRIGHT).add_modifier(Modifier::BOLD), "▎ "),
                2 => (Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD), ""),
                3 => (Style::default().fg(INK).add_modifier(Modifier::BOLD), ""),
                _ => (Style::default().fg(SUBTEXT).add_modifier(Modifier::BOLD), ""),
            };
            let first = if marker.is_empty() {
                vec![Span::raw(pad.clone())]
            } else {
                vec![Span::raw(pad.clone()), Span::styled(marker, Style::default().fg(ACCENT))]
            };
            let cont = vec![Span::raw(" ".repeat(left_pad + marker.chars().count()))];
            let spans = parse_inline(rest, base_style);
            out.extend(wrap_spans(spans, width, first, cont));
            i += 1;
            continue;
        }

        // Blockquote
        if let Some(rest) = trimmed.strip_prefix('>') {
            let body = rest.strip_prefix(' ').unwrap_or(rest);
            let style = Style::default().fg(SUBTEXT).add_modifier(Modifier::ITALIC);
            let spans = parse_inline(body, style);
            let prefix = vec![Span::raw(pad.clone()), Span::styled("│ ", Style::default().fg(theme::ACCENT_DIM))];
            out.extend(wrap_spans(spans, width, prefix.clone(), prefix));
            i += 1;
            continue;
        }

        // Unordered list item (-, *, +)
        if let Some((indent_cols, rest)) = parse_unordered_item(raw) {
            let depth = (indent_cols / 2).min(3);
            let bullet = match depth {
                0 => "• ",
                1 => "◦ ",
                _ => "▪ ",
            };
            let lead = " ".repeat(left_pad + depth * 2);
            let first = vec![Span::raw(lead.clone()), Span::styled(bullet, Style::default().fg(ACCENT))];
            let cont = vec![Span::raw(format!("{lead}  "))];
            let spans = parse_inline(rest, theme::ink());
            out.extend(wrap_spans(spans, width, first, cont));
            i += 1;
            continue;
        }

        // Ordered list item (1. / 2) )
        if let Some((indent_cols, num, rest)) = parse_ordered_item(raw) {
            let depth = (indent_cols / 2).min(3);
            let lead = " ".repeat(left_pad + depth * 2);
            let num_str = format!("{num}. ");
            let cont_pad = " ".repeat(left_pad + depth * 2 + num_str.len());
            let first = vec![Span::raw(lead), Span::styled(num_str, Style::default().fg(ACCENT))];
            let cont = vec![Span::raw(cont_pad)];
            let spans = parse_inline(rest, theme::ink());
            out.extend(wrap_spans(spans, width, first, cont));
            i += 1;
            continue;
        }

        // Plain paragraph line
        let spans = parse_inline(raw, theme::ink());
        let prefix = vec![Span::raw(pad.clone())];
        out.extend(wrap_spans(spans, width, prefix.clone(), prefix));
        i += 1;
    }

    out
}

/// Wraps plain unstyled text cleanly into lines with a shared style and prefix.
pub fn wrap_plain(
    text: &str,
    width: usize,
    style: Style,
    first_prefix: Vec<Span<'static>>,
    cont_prefix: Vec<Span<'static>>,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for (idx, raw) in text.split('\n').enumerate() {
        let raw = raw.trim_end_matches('\r');
        let fp = if idx == 0 { first_prefix.clone() } else { cont_prefix.clone() };
        if raw.is_empty() {
            out.push(Line::from(fp));
        } else {
            out.extend(wrap_spans(vec![Span::styled(raw.to_owned(), style)], width, fp, cont_prefix.clone()));
        }
    }
    if out.is_empty() {
        out.push(Line::from(first_prefix));
    }
    out
}

/// Wraps styled `spans` to `width` columns using `unicode-width`, keeping word boundaries where
/// possible and breaking oversized tokens cleanly at character boundaries.
pub fn wrap_spans(
    spans: Vec<Span<'static>>,
    width: usize,
    first_prefix: Vec<Span<'static>>,
    cont_prefix: Vec<Span<'static>>,
) -> Vec<Line<'static>> {
    let width = width.max(8);
    let prefix_width = |ps: &[Span]| -> usize { ps.iter().map(Span::width).sum() };

    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut cur: Vec<Span<'static>> = first_prefix;
    let mut cur_w = prefix_width(&cur);
    let mut max_w = width.max(cur_w + 4);

    // Split spans into alternating whitespace/non-whitespace styled tokens.
    let mut tokens: Vec<(String, Style, bool)> = Vec::new();
    for span in spans {
        let style = span.style;
        let text = span.content.as_ref();
        let mut buf = String::new();
        let mut in_ws: Option<bool> = None;
        for ch in text.chars() {
            let ws = ch.is_whitespace();
            if in_ws == Some(ws) {
                buf.push(ch);
            } else {
                if !buf.is_empty() {
                    tokens.push((std::mem::take(&mut buf), style, in_ws.unwrap_or(false)));
                }
                buf.push(ch);
                in_ws = Some(ws);
            }
        }
        if !buf.is_empty() {
            tokens.push((buf, style, in_ws.unwrap_or(false)));
        }
    }

    let push_span = |line: &mut Vec<Span<'static>>, text: String, style: Style| {
        if let Some(last) = line.last_mut()
            && last.style == style
        {
            last.content.to_mut().push_str(&text);
        } else {
            line.push(Span::styled(text, style));
        }
    };

    for (tok, style, is_ws) in tokens {
        let tok_w: usize = tok.chars().map(char_w).sum();
        if is_ws {
            if cur_w == prefix_width(&cont_prefix) && !lines.is_empty() {
                // Swallow leading space right after a soft line wrap.
                continue;
            }
            if cur_w + tok_w <= max_w {
                push_span(&mut cur, tok, style);
                cur_w += tok_w;
            }
            continue;
        }

        if cur_w + tok_w <= max_w {
            push_span(&mut cur, tok, style);
            cur_w += tok_w;
            continue;
        }

        // Start a fresh line if we already placed content on this line.
        let line_start_w = if lines.is_empty() {
            // Check if current line already has something past first_prefix.
            cur_w
        } else {
            prefix_width(&cont_prefix)
        };
        let has_content = if lines.is_empty() { cur.len() > 1 || cur_w > 0 } else { cur_w > line_start_w };
        if has_content && cur_w + tok_w > max_w {
            let next_pref_w = prefix_width(&cont_prefix);
            let avail_next = width.saturating_sub(next_pref_w).max(4);
            if tok_w <= avail_next {
                lines.push(Line::from(std::mem::replace(&mut cur, cont_prefix.clone())));
                cur_w = next_pref_w;
                max_w = width.max(cur_w + 4);
                push_span(&mut cur, tok, style);
                cur_w += tok_w;
                continue;
            }
        }

        // Token wider than a full line (e.g., long URL or path): split by character width.
        let mut chunk = String::new();
        for ch in tok.chars() {
            let cw = char_w(ch);
            if cur_w + cw > max_w && (!chunk.is_empty() || cur_w > prefix_width(&cont_prefix)) {
                if !chunk.is_empty() {
                    push_span(&mut cur, std::mem::take(&mut chunk), style);
                }
                lines.push(Line::from(std::mem::replace(&mut cur, cont_prefix.clone())));
                cur_w = prefix_width(&cur);
                max_w = width.max(cur_w + 4);
            }
            chunk.push(ch);
            cur_w += cw;
        }
        if !chunk.is_empty() {
            push_span(&mut cur, chunk, style);
        }
    }

    lines.push(Line::from(cur));
    lines
}

fn char_w(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

fn parse_fence_open(trimmed: &str) -> Option<(char, usize, &str)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let len = trimmed.chars().take_while(|&c| c == first).count();
    if len < 3 {
        return None;
    }
    let rest = trimmed[len..].trim();
    if first == '`' && rest.contains('`') {
        return None;
    }
    let lang = rest.split_whitespace().next().unwrap_or("");
    Some((first, len, lang))
}

fn is_fence_close(trimmed: &str, ch: char, min_len: usize) -> bool {
    let len = trimmed.chars().take_while(|&c| c == ch).count();
    len >= min_len && trimmed[len..].trim().is_empty()
}

fn is_hr(trimmed: &str) -> bool {
    let chars: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3 && matches!(chars[0], '-' | '*' | '_') && chars.iter().all(|&c| c == chars[0])
}

fn parse_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed[hashes..].strip_prefix(' ')?;
    Some((hashes, rest.trim()))
}

fn parse_unordered_item(raw: &str) -> Option<(usize, &str)> {
    let indent = raw.bytes().take_while(|&b| b == b' ').count();
    let rest = &raw[indent..];
    let first = rest.as_bytes().first().copied()?;
    if !matches!(first, b'-' | b'*' | b'+') {
        return None;
    }
    let after = rest.get(1..)?;
    let body = after.strip_prefix(' ')?;
    Some((indent, body))
}

fn parse_ordered_item(raw: &str) -> Option<(usize, &str, &str)> {
    let indent = raw.bytes().take_while(|&b| b == b' ').count();
    let rest = &raw[indent..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 4 {
        return None;
    }
    let after = &rest[digits..];
    let body = after.strip_prefix(". ").or_else(|| after.strip_prefix(") "))?;
    Some((indent, &rest[..digits], body))
}

fn is_table_sep(trimmed: &str) -> bool {
    if !trimmed.contains('-') || !trimmed.contains('|') {
        return false;
    }
    trimmed.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn split_table_row(trimmed: &str) -> Vec<String> {
    let trimmed = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('|').unwrap_or(trimmed);
    trimmed.split('|').map(|c| c.trim().to_owned()).collect()
}

fn render_table(out: &mut Vec<Line<'static>>, rows: &[Vec<String>], inner: usize, pad: &str) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    if cols == 0 {
        return;
    }
    let mut widths = vec![3usize; cols];
    for row in rows {
        for (c, cell) in row.iter().enumerate() {
            let w: usize = cell.chars().map(char_w).sum();
            widths[c] = widths[c].max(w);
        }
    }
    // Clamp total width to inner if the table is wide.
    let overhead = cols * 3 + 1;
    let budget = inner.saturating_sub(overhead).max(cols * 3);
    let total: usize = widths.iter().sum();
    if total > budget {
        for w in &mut widths {
            *w = ((*w * budget) / total.max(1)).max(3);
        }
    }

    let border = |left: &str, mid: &str, right: &str| {
        let mut s = String::from(left);
        for (idx, &w) in widths.iter().enumerate() {
            s.push_str(&"─".repeat(w + 2));
            s.push_str(if idx + 1 == cols { right } else { mid });
        }
        Line::from(vec![Span::raw(pad.to_owned()), Span::styled(s, Style::default().fg(RULE))])
    };

    out.push(border("╭", "┬", "╮"));
    for (r_idx, row) in rows.iter().enumerate() {
        let mut spans = vec![Span::raw(pad.to_owned()), Span::styled("│", Style::default().fg(RULE))];
        let cell_style = if r_idx == 0 { theme::bold_accent() } else { theme::ink() };
        for (c, &w) in widths.iter().enumerate() {
            let text = row.get(c).map(String::as_str).unwrap_or("");
            let fitted = truncate_display(text, w);
            let fw: usize = fitted.chars().map(char_w).sum();
            let trail = " ".repeat(w.saturating_sub(fw));
            spans.push(Span::styled(format!(" {fitted}{trail} "), cell_style));
            spans.push(Span::styled("│", Style::default().fg(RULE)));
        }
        out.push(Line::from(spans));
        if r_idx == 0 {
            out.push(border("├", "┼", "┤"));
        }
    }
    out.push(border("╰", "┴", "╯"));
}

/// Truncates a string to at most `max_w` display columns, adding `…` when cut.
pub fn truncate_display(s: &str, max_w: usize) -> String {
    if max_w == 0 {
        return String::new();
    }
    let total: usize = s.chars().map(char_w).sum();
    if total <= max_w {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut used = 0;
    let limit = max_w.saturating_sub(1);
    for ch in s.chars() {
        let cw = char_w(ch);
        if used + cw > limit {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.push('…');
    out
}

/// Parses inline Markdown (`code`, **bold**, *italic*, ~~strike~~, [label](url)).
fn parse_inline(src: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let bytes = src.as_bytes();
    let mut i = 0;

    let flush = |spans: &mut Vec<Span<'static>>, buf: &mut String, style: Style| {
        if !buf.is_empty() {
            spans.push(Span::styled(std::mem::take(buf), style));
        }
    };

    while i < bytes.len() {
        let rest = &src[i..];

        // Inline code: `...`
        if rest.starts_with('`')
            && let Some(end) = rest[1..].find('`')
        {
            flush(&mut spans, &mut buf, base);
            let code = &rest[1..1 + end];
            let style = Style::default().fg(ACCENT_BRIGHT).bg(SURFACE_HI);
            spans.push(Span::styled(format!(" {code} "), style));
            i += end + 2;
            continue;
        }

        // Bold: **...**
        if rest.starts_with("**")
            && let Some(end) = rest[2..].find("**")
            && end > 0
        {
            flush(&mut spans, &mut buf, base);
            spans.push(Span::styled(rest[2..2 + end].to_owned(), base.add_modifier(Modifier::BOLD)));
            i += end + 4;
            continue;
        }

        // Strikethrough: ~~...~~
        if rest.starts_with("~~")
            && let Some(end) = rest[2..].find("~~")
            && end > 0
        {
            flush(&mut spans, &mut buf, base);
            spans.push(Span::styled(
                rest[2..2 + end].to_owned(),
                Style::default().fg(MUTED).add_modifier(Modifier::CROSSED_OUT),
            ));
            i += end + 4;
            continue;
        }

        // Link: [label](url)
        if rest.starts_with('[')
            && let Some(close_br) = rest[1..].find("](")
            && let Some(close_par) = rest[close_br + 3..].find(')')
        {
            let label = &rest[1..1 + close_br];
            let url = &rest[close_br + 3..close_br + 3 + close_par];
            if !label.is_empty() && !url.contains(' ') {
                flush(&mut spans, &mut buf, base);
                spans.push(Span::styled(
                    label.to_owned(),
                    Style::default().fg(ACCENT_BRIGHT).add_modifier(Modifier::UNDERLINED),
                ));
                i += close_br + close_par + 4;
                continue;
            }
        }

        // Italic: *...* (only when not preceded/followed by space directly inside)
        if rest.starts_with('*')
            && !rest.starts_with("**")
            && rest.as_bytes().get(1).is_some_and(|&b| b != b' ')
            && let Some(end) = rest[1..].find('*')
            && end > 0
            && !rest[1..1 + end].ends_with(' ')
        {
            flush(&mut spans, &mut buf, base);
            spans.push(Span::styled(rest[1..1 + end].to_owned(), base.add_modifier(Modifier::ITALIC)));
            i += end + 2;
            continue;
        }

        let ch = rest.chars().next().unwrap();
        buf.push(ch);
        i += ch.len_utf8();
    }

    flush(&mut spans, &mut buf, base);
    spans
}

fn render_code_block(
    out: &mut Vec<Line<'static>>,
    code_lines: &[&str],
    lang: &str,
    closed: bool,
    inner: usize,
    pad: &str,
) {
    let box_w = inner.max(16);
    let inner_w = box_w.saturating_sub(4); // "│ " + content + " │"
    let border_style = Style::default().fg(RULE);
    let code_bg = Style::default().bg(SURFACE);

    // Top bar: ╭─ lang ───────────╮
    let label = if lang.is_empty() { "code" } else { lang };
    let label_w: usize = label.chars().map(char_w).sum();
    let dashes = box_w.saturating_sub(label_w + 5);
    out.push(Line::from(vec![
        Span::raw(pad.to_owned()),
        Span::styled("╭─ ", border_style),
        Span::styled(label.to_owned(), Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
        Span::styled(format!(" {}╮", "─".repeat(dashes)), border_style),
    ]));

    let lang_norm = normalize_lang(lang);
    for &raw in code_lines {
        let highlighted = highlight_line(raw, lang_norm);
        let wrapped = wrap_code_spans(highlighted, inner_w);
        for wline in wrapped {
            let line_w: usize = wline.iter().map(Span::width).sum();
            let fill = inner_w.saturating_sub(line_w);
            let mut row = Vec::with_capacity(wline.len() + 4);
            row.push(Span::raw(pad.to_owned()));
            row.push(Span::styled("│", border_style));
            row.push(Span::styled(" ", code_bg));
            for mut s in wline {
                s.style = s.style.bg(SURFACE);
                row.push(s);
            }
            if fill > 0 {
                row.push(Span::styled(" ".repeat(fill), code_bg));
            }
            row.push(Span::styled(" ", code_bg));
            row.push(Span::styled("│", border_style));
            out.push(Line::from(row));
        }
    }

    if code_lines.is_empty() {
        out.push(Line::from(vec![
            Span::raw(pad.to_owned()),
            Span::styled("│", border_style),
            Span::styled(" ".repeat(box_w.saturating_sub(2)), code_bg),
            Span::styled("│", border_style),
        ]));
    }

    // Bottom bar
    let footer = if closed {
        format!("╰{}╯", "─".repeat(box_w.saturating_sub(2)))
    } else {
        format!("╰{}⋯", "─".repeat(box_w.saturating_sub(2)))
    };
    out.push(Line::from(vec![Span::raw(pad.to_owned()), Span::styled(footer, border_style)]));
}

fn wrap_code_spans(spans: Vec<Span<'static>>, max_w: usize) -> Vec<Vec<Span<'static>>> {
    let max_w = max_w.max(8);
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;

    for span in spans {
        let style = span.style;
        let mut buf = String::new();
        for ch in span.content.chars() {
            // Expand tabs cleanly to 4 spaces inside code blocks.
            if ch == '\t' {
                for _ in 0..4 {
                    if cur_w + 1 > max_w {
                        if !buf.is_empty() {
                            cur.push(Span::styled(std::mem::take(&mut buf), style));
                        }
                        rows.push(std::mem::take(&mut cur));
                        cur_w = 0;
                    }
                    buf.push(' ');
                    cur_w += 1;
                }
                continue;
            }
            let cw = char_w(ch);
            if cur_w + cw > max_w && (cur_w > 0 || !buf.is_empty()) {
                if !buf.is_empty() {
                    cur.push(Span::styled(std::mem::take(&mut buf), style));
                }
                rows.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            buf.push(ch);
            cur_w += cw;
        }
        if !buf.is_empty() {
            cur.push(Span::styled(buf, style));
        }
    }
    if !cur.is_empty() || rows.is_empty() {
        rows.push(cur);
    }
    rows
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    Js,
    Python,
    Go,
    C,
    Shell,
    Json,
    Config,
    Sql,
    Diff,
    Plain,
}

fn normalize_lang(raw: &str) -> Lang {
    match raw.to_ascii_lowercase().as_str() {
        "rs" | "rust" => Lang::Rust,
        "js" | "jsx" | "ts" | "tsx" | "javascript" | "typescript" | "mjs" => Lang::Js,
        "py" | "python" => Lang::Python,
        "go" | "golang" => Lang::Go,
        "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "java" | "cs" | "zig" | "swift" => Lang::C,
        "sh" | "bash" | "zsh" | "fish" | "shell" | "powershell" | "ps1" => Lang::Shell,
        "json" | "jsonc" => Lang::Json,
        "toml" | "yaml" | "yml" | "ini" | "env" => Lang::Config,
        "sql" => Lang::Sql,
        "diff" | "patch" => Lang::Diff,
        _ => Lang::Plain,
    }
}

/// Fast single-pass syntax highlighter using the brand palette.
fn highlight_line(line: &str, lang: Lang) -> Vec<Span<'static>> {
    if line.is_empty() {
        return vec![Span::raw("")];
    }

    if lang == Lang::Diff {
        let style = if line.starts_with('+') && !line.starts_with("+++") {
            Style::default().fg(OK).bg(theme::DIFF_ADD_BG)
        } else if line.starts_with('-') && !line.starts_with("---") {
            Style::default().fg(DANGER).bg(theme::DIFF_DEL_BG)
        } else if line.starts_with("@@") {
            Style::default().fg(ACCENT_SOFT)
        } else {
            Style::default().fg(SUBTEXT)
        };
        return vec![Span::styled(line.to_owned(), style)];
    }

    let comment_prefix = match lang {
        Lang::Python | Lang::Shell | Lang::Config => Some("#"),
        Lang::Sql => Some("--"),
        Lang::Rust | Lang::Js | Lang::Go | Lang::C | Lang::Json => Some("//"),
        Lang::Diff | Lang::Plain => None,
    };

    let kw_style = Style::default().fg(ACCENT_SOFT);
    let str_style = Style::default().fg(WARN);
    let num_style = Style::default().fg(ACCENT_BRIGHT);
    let type_style = Style::default().fg(ACCENT);
    let comment_style = Style::default().fg(MUTED).add_modifier(Modifier::ITALIC);
    let plain_style = Style::default().fg(INK);

    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;

    let push = |spans: &mut Vec<Span<'static>>, text: &str, style: Style| {
        if text.is_empty() {
            return;
        }
        if let Some(last) = spans.last_mut()
            && last.style == style
        {
            last.content.to_mut().push_str(text);
        } else {
            spans.push(Span::styled(text.to_owned(), style));
        }
    };

    while i < bytes.len() {
        let rest = &line[i..];

        // Line comment to end of line
        if let Some(pfx) = comment_prefix
            && rest.starts_with(pfx)
        {
            push(&mut spans, rest, comment_style);
            break;
        }

        // Quoted string ("..." or '...')
        let b = bytes[i];
        if b == b'"' || (b == b'\'' && lang != Lang::Rust) {
            let quote = b;
            let start = i;
            i += 1;
            let mut escaped = false;
            while i < bytes.len() {
                let c = bytes[i];
                i += 1;
                if escaped {
                    escaped = false;
                } else if c == b'\\' {
                    escaped = true;
                } else if c == quote {
                    break;
                }
            }
            // JSON keys before ':' get the accent; regular strings get warn.
            let after = line[i..].trim_start();
            let style = if lang == Lang::Json && after.starts_with(':') { type_style } else { str_style };
            push(&mut spans, &line[start..i], style);
            continue;
        }

        // Number literal
        if b.is_ascii_digit() && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_' | b'x' | b'X'))
            {
                i += 1;
            }
            push(&mut spans, &line[start..i], num_style);
            continue;
        }

        // Identifier / keyword
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let style = if is_keyword(lang, word) {
                kw_style
            } else if (word.starts_with(|c: char| c.is_ascii_uppercase())
                && matches!(lang, Lang::Rust | Lang::Js | Lang::Go | Lang::C | Lang::Python))
                || (lang == Lang::Config && line[i..].trim_start().starts_with(['=', ':']))
            {
                type_style
            } else {
                plain_style
            };
            push(&mut spans, word, style);
            continue;
        }

        // Single UTF-8 char fallback
        let ch = rest.chars().next().unwrap();
        let end = i + ch.len_utf8();
        let style = if matches!(ch, '{' | '}' | '(' | ')' | '[' | ']' | ':' | ';' | ',' | '=' | '>' | '<') {
            Style::default().fg(SUBTEXT)
        } else {
            plain_style
        };
        push(&mut spans, &line[i..end], style);
        i = end;
    }

    spans
}

fn is_keyword(lang: Lang, w: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            w,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "async"
                | "await"
                | "use"
                | "mod"
                | "const"
                | "static"
                | "type"
                | "where"
                | "ref"
                | "move"
                | "true"
                | "false"
                | "self"
                | "Self"
                | "crate"
                | "super"
                | "unsafe"
                | "break"
                | "continue"
        ),
        Lang::Js => matches!(
            w,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "import"
                | "export"
                | "from"
                | "default"
                | "async"
                | "await"
                | "class"
                | "extends"
                | "interface"
                | "type"
                | "new"
                | "try"
                | "catch"
                | "throw"
                | "true"
                | "false"
                | "null"
                | "undefined"
        ),
        Lang::Python => matches!(
            w,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "async"
                | "await"
                | "yield"
                | "pass"
                | "break"
                | "continue"
                | "and"
                | "or"
                | "not"
                | "is"
                | "None"
                | "True"
                | "False"
                | "lambda"
        ),
        Lang::Go => matches!(
            w,
            "func"
                | "package"
                | "import"
                | "type"
                | "struct"
                | "interface"
                | "var"
                | "const"
                | "return"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "go"
                | "defer"
                | "chan"
                | "select"
                | "map"
                | "true"
                | "false"
                | "nil"
        ),
        Lang::C => matches!(
            w,
            "int"
                | "void"
                | "char"
                | "bool"
                | "float"
                | "double"
                | "const"
                | "static"
                | "struct"
                | "enum"
                | "class"
                | "public"
                | "private"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "true"
                | "false"
                | "null"
                | "nullptr"
                | "auto"
                | "namespace"
                | "using"
        ),
        Lang::Shell => matches!(
            w,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "function"
                | "export"
                | "local"
                | "return"
                | "exit"
                | "set"
                | "echo"
                | "cd"
                | "true"
                | "false"
        ),
        Lang::Json | Lang::Config => matches!(w, "true" | "false" | "null"),
        Lang::Sql => matches!(
            w.to_ascii_uppercase().as_str(),
            "SELECT"
                | "FROM"
                | "WHERE"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "CREATE"
                | "TABLE"
                | "INDEX"
                | "JOIN"
                | "LEFT"
                | "ON"
                | "ORDER"
                | "BY"
                | "GROUP"
                | "LIMIT"
                | "AND"
                | "OR"
                | "NOT"
                | "AS"
                | "NULL"
        ),
        Lang::Diff | Lang::Plain => false,
    }
}

/// Renders an inline unified diff preview (`find` vs `replace`) for `edit_file` tool steps.
pub fn render_mini_diff(
    find: &str,
    replace: &str,
    width: usize,
    left_pad: usize,
    max_lines: usize,
) -> Vec<Line<'static>> {
    let pad = " ".repeat(left_pad);
    let inner = width.saturating_sub(left_pad + 3).max(12);
    let mut out = Vec::new();

    for (count, l) in find.lines().enumerate() {
        if count >= max_lines {
            out.push(Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled(format!("  … ({} more removed lines)", find.lines().count() - count), theme::muted()),
            ]));
            break;
        }
        let body = truncate_display(l, inner);
        out.push(Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled(format!("- {body}"), Style::default().fg(DANGER).bg(theme::DIFF_DEL_BG)),
        ]));
    }
    for (count, l) in replace.lines().enumerate() {
        if count >= max_lines {
            out.push(Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled(format!("  … ({} more added lines)", replace.lines().count() - count), theme::muted()),
            ]));
            break;
        }
        let body = truncate_display(l, inner);
        out.push(Line::from(vec![
            Span::raw(pad.clone()),
            Span::styled(format!("+ {body}"), Style::default().fg(OK).bg(theme::DIFF_ADD_BG)),
        ]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    #[test]
    fn renders_headings_lists_inline_code_and_fenced_blocks() {
        let md = "# Title\n\nHello **world** with `code`.\n\n- item one\n- item two\n\n```rust\nfn main() {\n    let x = 42;\n}\n```";
        let lines = render_markdown(md, 60, 2);
        let text = plain_text(&lines);
        assert!(text.iter().any(|l| l.contains("Title")));
        assert!(text.iter().any(|l| l.contains("Hello world with  code .")));
        assert!(text.iter().any(|l| l.contains("• item one")));
        assert!(text.iter().any(|l| l.contains("╭─ rust")));
        assert!(text.iter().any(|l| l.contains("fn main()")));
        assert!(text.iter().any(|l| l.contains("╰───")));
        assert!(lines.iter().all(|l| l.width() <= 60), "no line may overflow target width");
    }

    #[test]
    fn handles_streaming_unclosed_code_fence_and_unicode_wrapping() {
        let md = "Ação rápida com acentuação e palavras muito longas:\n```python\ndef olá():\n    return \"café\"";
        let lines = render_markdown(md, 32, 2);
        let text = plain_text(&lines);
        assert!(text.iter().any(|l| l.contains("╭─ python")));
        assert!(text.iter().any(|l| l.contains("⋯")), "unclosed fence marks streaming end");
        assert!(lines.iter().all(|l| l.width() <= 32), "unicode lines must fit within width");
    }

    #[test]
    fn renders_tables_and_mini_diffs_cleanly() {
        let md = "| Model | Tok/s |\n| --- | --- |\n| Qwen3 | 48.2 |\n| Llama | 31.0 |";
        let lines = render_markdown(md, 50, 2);
        let text = plain_text(&lines);
        assert!(text.iter().any(|l| l.contains("╭") && l.contains("╮")));
        assert!(text.iter().any(|l| l.contains("Qwen3") && l.contains("48.2")));
        assert!(text.iter().any(|l| l.contains("╰") && l.contains("╯")));

        let diff = render_mini_diff("old line", "new line", 50, 4, 4);
        let diff_text = plain_text(&diff);
        assert_eq!(diff_text.len(), 2);
        assert!(diff_text[0].contains("- old line"));
        assert!(diff_text[1].contains("+ new line"));
    }

    #[test]
    fn highlights_rust_keywords_strings_and_comments() {
        let spans = highlight_line("let name = \"lair\"; // fast", Lang::Rust);
        assert!(spans.iter().any(|s| s.content == "let" && s.style.fg == Some(ACCENT_SOFT)));
        assert!(spans.iter().any(|s| s.content == "\"lair\"" && s.style.fg == Some(WARN)));
        assert!(spans.iter().any(|s| s.content == "// fast" && s.style.fg == Some(MUTED)));
    }
}
