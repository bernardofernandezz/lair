//! Lair Obsidian + Iridescent Pearl visual system for the terminal UI.
//!
//! Colors match `web/src/palette.ts`, `web/src/styles.css`, and `scripts/demo.tape` while keeping the
//! main canvas background transparent (`Color::Reset`) so the user's terminal theme and transparency
//! remain untouched.

use std::path::Path;
use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::generation::Reasoning;

// Core Obsidian + Pearl palette
pub const TEAL: Color = Color::Rgb(64, 184, 176); // #40b8b0 — primary pearl accent
pub const TEAL_BRIGHT: Color = Color::Rgb(102, 217, 209); // #66d9d1 — luminous highlight
pub const VIOLET: Color = Color::Rgb(122, 92, 214); // #7a5cd6 — secondary iridescent accent
pub const LAVENDER: Color = Color::Rgb(177, 151, 252); // #b197fc — soft violet highlight
pub const GOLD: Color = Color::Rgb(227, 184, 87); // #e3b857 — auto mode, warnings, approvals
pub const GOLD_BRIGHT: Color = Color::Rgb(242, 211, 136); // #f2d388
pub const CORAL: Color = Color::Rgb(229, 138, 138); // #e58a8a — errors, removals, deny
pub const MINT: Color = Color::Rgb(110, 231, 183); // #6ee7b7 — additions, loaded, high tok/s

pub const INK: Color = Color::Rgb(236, 233, 242); // #ece9f2 — crisp primary text
pub const SUBTEXT: Color = Color::Rgb(154, 149, 166); // #9a95a6 — metadata, paths
pub const MUTED: Color = Color::Rgb(111, 106, 123); // #6f6a7b — placeholders, dim hints
pub const RULE: Color = Color::Rgb(69, 64, 84); // #454054 — thin hairline dividers
pub const EYE_DARK: Color = Color::Rgb(20, 18, 26); // #14121a — mascot eyes

// Subtle elevated surfaces (never applied to the full canvas)
pub const SURFACE: Color = Color::Rgb(28, 25, 36); // #1c1924 — code blocks & modals
pub const SURFACE_HI: Color = Color::Rgb(42, 38, 54); // #2a2636 — active selection / inline code
pub const DIFF_ADD_BG: Color = Color::Rgb(22, 46, 39);
pub const DIFF_DEL_BG: Color = Color::Rgb(54, 26, 32);

/// Braille spinner frames for model loading and tool execution.
pub const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Subtle Pearl pulse glyph sequence for active streaming.
pub const PULSE: &[&str] = &["✦", "✧", "✶", "✷", "✸", "✷", "✶", "✧"];

pub fn ink() -> Style {
    Style::default().fg(INK)
}

pub fn bold_ink() -> Style {
    Style::default().fg(INK).add_modifier(Modifier::BOLD)
}

pub fn subtext() -> Style {
    Style::default().fg(SUBTEXT)
}

pub fn muted() -> Style {
    Style::default().fg(MUTED)
}

pub fn teal() -> Style {
    Style::default().fg(TEAL)
}

pub fn bold_teal() -> Style {
    Style::default().fg(TEAL_BRIGHT).add_modifier(Modifier::BOLD)
}

pub fn violet() -> Style {
    Style::default().fg(LAVENDER)
}

pub fn gold() -> Style {
    Style::default().fg(GOLD)
}

pub fn bold_gold() -> Style {
    Style::default().fg(GOLD_BRIGHT).add_modifier(Modifier::BOLD)
}

pub fn coral() -> Style {
    Style::default().fg(CORAL)
}

pub fn rule_style(focused_approval: bool, streaming: bool) -> Style {
    let color = if focused_approval {
        GOLD
    } else if streaming {
        TEAL
    } else {
        RULE
    };
    Style::default().fg(color)
}

pub fn effort_badge(effort: Reasoning) -> (&'static str, &'static str, Color) {
    match effort {
        Reasoning::Off => ("○", "none", MUTED),
        Reasoning::Light => ("◐", "low", GOLD),
        Reasoning::Deep => ("●", "high", LAVENDER),
    }
}

/// Renders the 3-row × 10-column half-block iridescent Pearl mascot.
/// When `active` is true, gently shifts the iridescent sheen with `tick`.
pub fn mascot_lines(active: bool, tick: u64) -> [Line<'static>; 3] {
    // Subtle iridescent gradient shift across the 3 rows when active.
    let phase = if active { (tick / 4) % 4 } else { 0 };
    let (top, upper, mid, lower, accent) = match phase {
        1 => (
            Color::Rgb(86, 206, 200),
            Color::Rgb(74, 174, 198),
            Color::Rgb(118, 114, 214),
            Color::Rgb(152, 108, 224),
            Color::Rgb(218, 176, 108),
        ),
        2 => (
            Color::Rgb(110, 186, 218),
            Color::Rgb(116, 140, 218),
            Color::Rgb(144, 106, 222),
            Color::Rgb(176, 128, 226),
            Color::Rgb(227, 184, 87),
        ),
        3 => (
            Color::Rgb(82, 196, 196),
            Color::Rgb(92, 158, 210),
            Color::Rgb(126, 104, 216),
            Color::Rgb(144, 98, 218),
            Color::Rgb(196, 162, 140),
        ),
        _ => (
            Color::Rgb(64, 184, 176),
            Color::Rgb(76, 162, 196),
            Color::Rgb(106, 114, 212),
            Color::Rgb(132, 96, 216),
            Color::Rgb(176, 146, 228),
        ),
    };

    // 6 virtual pixel rows × 10 columns packed into 3 terminal lines via half-blocks.
    // Row 0..1: rounded crown + upper head
    // Row 2..3: little side ears + obsidian eyes + pearl body
    // Row 4..5: rounded lower body + 4 tiny pixel feet
    let px = |c: Option<Color>| c;
    let grid: [[Option<Color>; 10]; 6] = [
        [
            None,
            None,
            px(Some(top)),
            px(Some(top)),
            px(Some(TEAL_BRIGHT)),
            px(Some(top)),
            px(Some(top)),
            px(Some(top)),
            None,
            None,
        ],
        [
            None,
            px(Some(top)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(mid)),
            None,
        ],
        [
            px(Some(top)),
            px(Some(upper)),
            px(Some(EYE_DARK)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(upper)),
            px(Some(EYE_DARK)),
            px(Some(mid)),
            px(Some(mid)),
        ],
        [
            px(Some(mid)),
            px(Some(mid)),
            px(Some(EYE_DARK)),
            px(Some(mid)),
            px(Some(mid)),
            px(Some(mid)),
            px(Some(mid)),
            px(Some(EYE_DARK)),
            px(Some(lower)),
            px(Some(lower)),
        ],
        [
            None,
            px(Some(lower)),
            px(Some(lower)),
            px(Some(lower)),
            px(Some(lower)),
            px(Some(lower)),
            px(Some(lower)),
            px(Some(lower)),
            px(Some(lower)),
            None,
        ],
        [None, px(Some(accent)), None, px(Some(accent)), None, None, px(Some(accent)), None, px(Some(accent)), None],
    ];

    let row = |r: usize| {
        let mut spans = Vec::with_capacity(10);
        for (&top_px, &bot_px) in grid[r * 2].iter().zip(&grid[r * 2 + 1]) {
            let span = match (top_px, bot_px) {
                (None, None) => Span::raw(" "),
                (Some(t), None) => Span::styled("▀", Style::default().fg(t)),
                (None, Some(b)) => Span::styled("▄", Style::default().fg(b)),
                (Some(t), Some(b)) if t == b => Span::styled("█", Style::default().fg(t)),
                (Some(t), Some(b)) => Span::styled("▀", Style::default().fg(t).bg(b)),
            };
            spans.push(span);
        }
        Line::from(spans)
    };

    [row(0), row(1), row(2)]
}

/// Formats byte counts cleanly for header & status views (`4.7 GB`, `512 MB`).
pub fn format_bytes(bytes: u64) -> String {
    const GB: f64 = 1_073_741_824.0;
    const MB: f64 = 1_048_576.0;
    if bytes as f64 >= GB {
        format!("{:.1} GB", bytes as f64 / GB)
    } else if bytes as f64 >= MB {
        format!("{:.0} MB", bytes as f64 / MB)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// Formats token context counts concisely (`8k`, `32k`, `1,284`).
pub fn format_ctx(ctx: u32) -> String {
    if ctx >= 1024 && ctx.is_multiple_of(1024) {
        format!("{}k", ctx / 1024)
    } else if ctx >= 1000 {
        format!("{:.1}k", ctx as f32 / 1000.0)
    } else {
        ctx.to_string()
    }
}

/// Context fill as a 5-cell bar (`▰▰▰▱▱ 42%`); any use lights the first cell.
pub fn ctx_bar(pct: u8) -> String {
    let filled = usize::from(pct.min(100)).div_ceil(20);
    format!("{}{} {pct}%", "▰".repeat(filled), "▱".repeat(5 - filled))
}

/// Memory the models run in, used / total: VRAM when there is a GPU, else RAM. `None` when unknown.
pub fn mem_label(hw: &crate::hw::Hardware) -> Option<String> {
    const GB: f64 = 1_073_741_824.0;
    let (kind, total, free) =
        if hw.gpus.is_empty() { ("RAM", hw.ram, hw.ram_free) } else { ("VRAM", hw.vram, hw.vram_free) };
    match (total, free) {
        (0, _) => None,
        // macOS doesn't say how much RAM is free.
        (t, 0) => Some(format!("{kind} {:.1} GB", t as f64 / GB)),
        (t, f) => Some(format!("{kind} {:.1}/{:.1} GB", t.saturating_sub(f) as f64 / GB, t as f64 / GB)),
    }
}

/// Formats an integer with thousands separators (`1,284`).
pub fn format_count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats elapsed duration cleanly (`0.4s`, `12.3s`, `1m 04s`).
pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs_f32();
    if secs < 60.0 {
        format!("{secs:.1}s")
    } else {
        let mins = d.as_secs() / 60;
        let rem = d.as_secs() % 60;
        format!("{mins}m {rem:02}s")
    }
}

/// Replaces `$HOME` with `~` for clean display of working directories.
pub fn shorten_home(path: &Path) -> String {
    let display = path.to_string_lossy();
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    if let Some(home) = home {
        let home = home.to_string_lossy();
        if !home.is_empty() && display.as_ref() == home.as_ref() {
            return "~".into();
        }
        if let Some(rest) = display.strip_prefix(home.as_ref())
            && (rest.starts_with('/') || rest.starts_with('\\'))
        {
            return format!("~{rest}");
        }
    }
    display.into_owned()
}

/// Reads the current git branch quickly by inspecting `.git/HEAD` up the directory tree (no subprocess).
pub fn detect_git_branch(start: &Path) -> Option<String> {
    let mut dir = Some(start);
    while let Some(cur) = dir {
        let git = cur.join(".git");
        let head_path = if git.is_dir() {
            git.join("HEAD")
        } else if git.is_file() {
            let pointer = std::fs::read_to_string(&git).ok()?;
            let rel = pointer.trim().strip_prefix("gitdir:")?.trim();
            let resolved = if Path::new(rel).is_absolute() { Path::new(rel).to_path_buf() } else { cur.join(rel) };
            resolved.join("HEAD")
        } else {
            dir = cur.parent();
            continue;
        };
        let head = std::fs::read_to_string(head_path).ok()?;
        let line = head.lines().next()?.trim();
        if let Some(branch) = line.strip_prefix("ref: refs/heads/") {
            return Some(branch.to_owned());
        }
        if line.len() >= 7 {
            return Some(line[..7].to_owned());
        }
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mascot_renders_three_fixed_width_lines() {
        for active in [false, true] {
            for tick in [0, 4, 8, 12] {
                let lines = mascot_lines(active, tick);
                assert_eq!(lines.len(), 3);
                for line in &lines {
                    assert_eq!(line.width(), 10);
                }
            }
        }
    }

    #[test]
    fn formatters_produce_compact_human_strings() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(256 * 1024 * 1024), "256 MB");
        assert_eq!(format_bytes(4_831_838_208), "4.5 GB");
        assert_eq!(format_ctx(8192), "8k");
        assert_eq!(format_ctx(32768), "32k");
        assert_eq!(format_ctx(512), "512");
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(1284), "1,284");
        assert_eq!(format_count(1_234_567), "1,234,567");
        assert_eq!(format_duration(Duration::from_millis(1450)), "1.5s");
        assert_eq!(format_duration(Duration::from_secs(75)), "1m 15s");
    }

    #[test]
    fn hud_formatters() {
        assert_eq!(ctx_bar(0), "▱▱▱▱▱ 0%");
        assert_eq!(ctx_bar(1), "▰▱▱▱▱ 1%");
        assert_eq!(ctx_bar(42), "▰▰▰▱▱ 42%");
        assert_eq!(ctx_bar(100), "▰▰▰▰▰ 100%");
        let gb = 1_073_741_824;
        let mut hw = crate::hw::Hardware { ram: 32 * gb, ram_free: 20 * gb, ..Default::default() };
        assert_eq!(mem_label(&hw).as_deref(), Some("RAM 12.0/32.0 GB"));
        hw.gpus.push(crate::hw::Gpu::default());
        hw.vram = 8 * gb;
        hw.vram_free = 3 * gb;
        assert_eq!(mem_label(&hw).as_deref(), Some("VRAM 5.0/8.0 GB"));
        hw.vram = 0;
        assert_eq!(mem_label(&hw), None);
    }

    #[test]
    fn detect_git_branch_reads_current_repo() {
        let cwd = std::env::current_dir().unwrap();
        let branch = detect_git_branch(&cwd);
        assert!(branch.is_some(), "repo should expose a branch or short commit SHA");
    }
}
