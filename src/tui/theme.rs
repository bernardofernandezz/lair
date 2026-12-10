//! Graphite + indigo visual system for the terminal UI (canonical tokens: `docs/brand.md`).
//!
//! The dark-mode values of the shared palette, as truecolor, while keeping the main canvas background
//! transparent (`Color::Reset`) so the user's terminal theme and transparency remain untouched.

use std::path::Path;
use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::generation::Reasoning;

// One indigo accent in four strengths, plus three strictly semantic hues.
pub const ACCENT: Color = Color::Rgb(124, 133, 224); // #7c85e0 — primary accent
pub const ACCENT_BRIGHT: Color = Color::Rgb(169, 176, 240); // #a9b0f0 — luminous highlight
pub const ACCENT_DIM: Color = Color::Rgb(94, 106, 210); // #5e6ad2 — quote and thinking bars
pub const ACCENT_SOFT: Color = Color::Rgb(192, 196, 244); // #c0c4f4 — secondary: thinking, chat mode, keywords
pub const WARN: Color = Color::Rgb(242, 181, 68); // #f2b544 — auto mode, warnings, approvals
pub const WARN_BRIGHT: Color = Color::Rgb(247, 205, 122); // #f7cd7a
pub const DANGER: Color = Color::Rgb(235, 87, 87); // #eb5757 — errors, removals, deny
pub const OK: Color = Color::Rgb(64, 184, 132); // #40b884 — additions, loaded, high tok/s

pub const INK: Color = Color::Rgb(247, 248, 248); // #f7f8f8 — primary text
pub const SUBTEXT: Color = Color::Rgb(138, 143, 152); // #8a8f98 — metadata, paths
pub const MUTED: Color = Color::Rgb(90, 94, 102); // #5a5e66 — placeholders, dim hints
pub const RULE: Color = Color::Rgb(52, 54, 59); // #34363b — thin hairline dividers

// Subtle elevated surfaces (never applied to the full canvas)
pub const SURFACE: Color = Color::Rgb(20, 21, 23); // #141517 — code blocks & modals
pub const RAISED: Color = Color::Rgb(26, 27, 30); // #1a1b1e — the user's turns in the transcript
pub const SURFACE_HI: Color = Color::Rgb(35, 36, 39); // #232427 — active selection / inline code
pub const DIFF_ADD_BG: Color = Color::Rgb(17, 42, 32); // #112a20
pub const DIFF_DEL_BG: Color = Color::Rgb(52, 22, 24); // #341618

/// Braille spinner frames for model loading and tool execution.
pub const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Subtle pulse glyph sequence for active streaming.
pub const PULSE: &[&str] = &["✦", "✧", "✶", "✷", "✸", "✷", "✶", "✧"];

/// What the activity line says while a reply streams; one every few seconds.
pub const VERBS: &[&str] =
    &["Working", "Burrowing", "Digging", "Foraging", "Tunneling", "Sifting", "Mulling", "Rummaging", "Nesting"];

/// How the dark-tuned truecolor tokens reach the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Palette {
    Dark,
    /// The brand's light values, for terminals with a light background.
    Light,
    /// `NO_COLOR`: modifiers only.
    Mono,
}

impl Palette {
    /// `NO_COLOR` wins; then `LAIR_THEME=light|dark`; then the terminal's `COLORFGBG` (bg 7 or 15 is light).
    fn detect() -> Self {
        let var = |k| std::env::var(k).ok().filter(|v: &String| !v.is_empty());
        if var("NO_COLOR").is_some() {
            return Self::Mono;
        }
        match var("LAIR_THEME").as_deref() {
            Some("light") => return Self::Light,
            Some("dark") => return Self::Dark,
            _ => {}
        }
        match var("COLORFGBG").as_deref().and_then(|v| v.rsplit(';').next()) {
            Some("7" | "15") => Self::Light,
            _ => Self::Dark,
        }
    }

    pub fn current() -> Self {
        static P: std::sync::OnceLock<Palette> = std::sync::OnceLock::new();
        *P.get_or_init(Self::detect)
    }
}

/// The light-background value of a dark token (`docs/brand.md`, Light column); other colors pass through.
fn light(c: Color) -> Color {
    match c {
        INK => Color::Rgb(19, 20, 23),
        SUBTEXT => Color::Rgb(92, 96, 104),
        MUTED => Color::Rgb(112, 116, 124),
        RULE => Color::Rgb(200, 202, 207),
        ACCENT => Color::Rgb(79, 91, 196),
        ACCENT_BRIGHT => Color::Rgb(67, 78, 176),
        ACCENT_DIM | ACCENT_SOFT => Color::Rgb(94, 106, 210),
        OK => Color::Rgb(5, 104, 71),
        WARN | WARN_BRIGHT => Color::Rgb(135, 90, 8),
        DANGER => Color::Rgb(196, 43, 43),
        SURFACE => Color::Rgb(240, 240, 239),
        RAISED => Color::Rgb(236, 236, 235),
        SURFACE_HI => Color::Rgb(226, 226, 225),
        DIFF_ADD_BG => Color::Rgb(227, 244, 234),
        DIFF_DEL_BG => Color::Rgb(251, 228, 228),
        other => other,
    }
}

/// Repaints a finished frame for the detected palette: one pass over the cells, a no-op on dark.
pub fn adapt(buf: &mut ratatui::buffer::Buffer) {
    adapt_with(buf, Palette::current());
}

pub fn adapt_with(buf: &mut ratatui::buffer::Buffer, palette: Palette) {
    if palette == Palette::Dark {
        return;
    }
    for cell in &mut buf.content {
        if palette == Palette::Light {
            cell.fg = light(cell.fg);
            cell.bg = light(cell.bg);
        } else {
            cell.fg = Color::Reset;
            cell.bg = Color::Reset;
        }
    }
}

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

pub fn accent() -> Style {
    Style::default().fg(ACCENT)
}

pub fn bold_accent() -> Style {
    Style::default().fg(ACCENT_BRIGHT).add_modifier(Modifier::BOLD)
}

pub fn accent_soft() -> Style {
    Style::default().fg(ACCENT_SOFT)
}

pub fn warn() -> Style {
    Style::default().fg(WARN)
}

pub fn bold_warn() -> Style {
    Style::default().fg(WARN_BRIGHT).add_modifier(Modifier::BOLD)
}

pub fn danger() -> Style {
    Style::default().fg(DANGER)
}

pub fn rule_style(focused_approval: bool, streaming: bool) -> Style {
    let color = if focused_approval {
        WARN
    } else if streaming {
        ACCENT
    } else {
        RULE
    };
    Style::default().fg(color)
}

pub fn effort_badge(effort: Reasoning) -> (&'static str, &'static str, Color) {
    match effort {
        Reasoning::Off => ("○", "none", MUTED),
        Reasoning::Light => ("◔", "low", WARN),
        Reasoning::Medium => ("◑", "medium", WARN),
        Reasoning::Deep => ("●", "high", ACCENT_SOFT),
    }
}

/// Renders the brand emblem (chamfered octagon around a lit indigo core, as in `web/src/Brand.tsx`)
/// in half-blocks: 3 rows × 10 columns. When `active` is true the core pulses with `tick`.
pub fn mascot_lines(active: bool, tick: u64) -> [Line<'static>; 3] {
    let core = if active && (tick / 4) % 2 == 1 { ACCENT_BRIGHT } else { ACCENT };
    // 6 virtual pixel rows × 8 columns: F = frame, C = core; padded to 10 columns.
    const GRID: [&str; 6] = ["..FFFF..", ".F....F.", "F.CCCC.F", "F.CCCC.F", ".F....F.", "..FFFF.."];
    let px = |r: usize, c: usize| match GRID[r].as_bytes()[c] {
        b'F' => Some(INK),
        b'C' => Some(core),
        _ => None,
    };
    let row = |r: usize| {
        let mut spans = vec![Span::raw(" ")];
        for c in 0..8 {
            spans.push(match (px(r * 2, c), px(r * 2 + 1, c)) {
                (None, None) => Span::raw(" "),
                (Some(t), None) => Span::styled("▀", Style::default().fg(t)),
                (None, Some(b)) => Span::styled("▄", Style::default().fg(b)),
                (Some(t), Some(b)) if t == b => Span::styled("█", Style::default().fg(t)),
                (Some(t), Some(b)) => Span::styled("▀", Style::default().fg(t).bg(b)),
            });
        }
        spans.push(Span::raw(" "));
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
    fn light_and_mono_palettes_repaint_tokens() {
        use ratatui::buffer::Buffer;
        use ratatui::layout::Rect;
        let paint = |palette| {
            let mut buf = Buffer::empty(Rect::new(0, 0, 2, 1));
            buf[(0, 0)].set_fg(INK).set_bg(SURFACE);
            buf[(1, 0)].set_fg(Color::Reset);
            adapt_with(&mut buf, palette);
            (buf[(0, 0)].fg, buf[(0, 0)].bg, buf[(1, 0)].fg)
        };
        assert_eq!(paint(Palette::Dark), (INK, SURFACE, Color::Reset));
        assert_eq!(paint(Palette::Light), (Color::Rgb(19, 20, 23), Color::Rgb(240, 240, 239), Color::Reset));
        assert_eq!(paint(Palette::Mono), (Color::Reset, Color::Reset, Color::Reset));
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
