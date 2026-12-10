//! Application state, incremental per-block layout cache, slash commands, modals, and turn reducer.
//!
//! Each transcript item caches its pre-rendered `Vec<Line<'static>>` keyed by `(width, expanded)`.
//! Streaming tokens invalidate only the active tail block, and the viewport renderer slices only the
//! visible lines — keeping frame rendering O(viewport_height) even in very long sessions.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use crate::generation::{Finish, Reasoning};
use crate::hw::Hardware;
use crate::models::{AUTO, ModelEntry};
use crate::store::{Conversation, Message, ToolStatus};
use crate::turn::Out;

use super::input::InputBox;
use super::markdown::{render_markdown, render_mini_diff, truncate_display, wrap_plain};
use super::theme::{
    self, ACCENT, ACCENT_BRIGHT, ACCENT_SOFT, DANGER, INK, MUTED, OK, RAISED, SPINNER, SUBTEXT, SURFACE_HI, WARN,
};

/// Maximum autocomplete rows shown in the floating `/` or `@` popup.
pub const MAX_POPUP_ITEMS: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Agent mode with only the read-only tools, asked for a plan the user approves before it runs.
    Plan,
    /// Agent mode with inline confirmation before writes, commands, network, and MCP calls.
    Agent,
    /// Agent mode with automatic tool approval for the active session (like Claude Code's auto mode).
    Auto,
    /// Pure chat mode without tool prompts.
    Chat,
}

impl Mode {
    pub fn cycle(self) -> Self {
        match self {
            Self::Plan => Self::Agent,
            Self::Agent => Self::Auto,
            Self::Auto => Self::Chat,
            Self::Chat => Self::Plan,
        }
    }

    pub fn uses_agent(self) -> bool {
        matches!(self, Self::Plan | Self::Agent | Self::Auto)
    }

    pub fn label(self) -> (&'static str, &'static str, ratatui::style::Color) {
        match self {
            Self::Plan => ("◈", "plan mode · read-only", ACCENT_BRIGHT),
            Self::Auto => ("▸▸", "auto mode on", WARN),
            Self::Agent => ("▸", "agent · ask", ACCENT),
            Self::Chat => ("◇", "chat mode", ACCENT_SOFT),
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "plan" => Some(Self::Plan),
            "auto" => Some(Self::Auto),
            "agent" | "ask" => Some(Self::Agent),
            "chat" | "off" => Some(Self::Chat),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SlashCommand {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub args: &'static str,
    pub desc: &'static str,
}

pub static COMMANDS: &[SlashCommand] = &[
    SlashCommand { name: "model", aliases: &["m"], args: "[name|auto]", desc: "Switch local or peer model" },
    SlashCommand {
        name: "effort",
        aliases: &["reasoning"],
        args: "[none|low|medium|high]",
        desc: "Set reasoning effort",
    },
    SlashCommand { name: "mode", aliases: &[], args: "[plan|agent|auto|chat]", desc: "Switch interaction mode" },
    SlashCommand { name: "approve", aliases: &[], args: "", desc: "Approve the plan and run it in agent mode" },
    SlashCommand { name: "new", aliases: &["clear", "reset"], args: "", desc: "Start a new conversation" },
    SlashCommand { name: "resume", aliases: &["history"], args: "", desc: "Browse & resume saved chats" },
    SlashCommand { name: "think", aliases: &[], args: "", desc: "Toggle expanded thinking & tool details" },
    SlashCommand { name: "copy", aliases: &[], args: "", desc: "Copy last assistant reply to clipboard" },
    SlashCommand { name: "tools", aliases: &[], args: "", desc: "Show workspace & MCP tools" },
    SlashCommand { name: "skills", aliases: &[], args: "", desc: "Show loaded skills and triggers" },
    SlashCommand { name: "status", aliases: &["hw"], args: "", desc: "Hardware, GPU offload & memory status" },
    SlashCommand { name: "verify", aliases: &[], args: "[command|off]", desc: "Check agent edits with a command" },
    SlashCommand { name: "escalate", aliases: &["bigger"], args: "", desc: "Retry the last prompt on a bigger model" },
    SlashCommand { name: "best", aliases: &[], args: "[N] <prompt>|apply|discard", desc: "Best of N tries by verify" },
    SlashCommand {
        name: "task",
        aliases: &["tasks"],
        args: "[@machine] <prompt>|list|show|apply|discard",
        desc: "Run a task in the background, then apply its diff",
    },
    SlashCommand { name: "privacy", aliases: &[], args: "", desc: "What left this machine & what the agent did" },
    SlashCommand { name: "cost", aliases: &[], args: "", desc: "Tokens & cost this session, cloud and local" },
    SlashCommand {
        name: "offline",
        aliases: &["airplane"],
        args: "[on|off]",
        desc: "Airplane mode: refuse all outbound requests",
    },
    SlashCommand { name: "machine", aliases: &[], args: "[name]", desc: "List machines or switch to one's model" },
    SlashCommand { name: "undo", aliases: &[], args: "[N]", desc: "Revert the agent's last N file edits" },
    SlashCommand { name: "timeline", aliases: &["checkpoints"], args: "", desc: "List undoable file edits" },
    SlashCommand { name: "prompt", aliases: &[], args: "", desc: "Inspect what the model last received" },
    SlashCommand { name: "compact", aliases: &[], args: "[focus]", desc: "Summarize older turns to free context" },
    SlashCommand { name: "help", aliases: &["?"], args: "", desc: "Keyboard shortcuts & commands" },
    SlashCommand { name: "exit", aliases: &["quit", "q"], args: "", desc: "Exit lair" },
];

/// Custom slash commands (`crate::commands`), listed after the built-in ones; set once at start.
pub static CUSTOM: std::sync::OnceLock<Vec<SlashCommand>> = std::sync::OnceLock::new();

/// Lists custom commands in the palette. Their names are leaked: it happens once per run.
pub fn set_custom(commands: Vec<crate::commands::Command>) {
    let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let builtin = |name: &str| COMMANDS.iter().any(|c| c.name == name || c.aliases.contains(&name));
    let list = commands
        .into_iter()
        .filter(|c| !builtin(&c.name))
        .map(|c| SlashCommand {
            name: leak(c.name),
            aliases: &[],
            args: leak(c.argument_hint),
            desc: leak(c.description),
        })
        .collect();
    let _ = CUSTOM.set(list);
}

pub fn filter_commands(query: &str) -> Vec<&'static SlashCommand> {
    let q = query.trim().to_ascii_lowercase();
    let all = || COMMANDS.iter().chain(CUSTOM.get().into_iter().flatten());
    if q.is_empty() {
        return all().collect();
    }
    let mut matches: Vec<(&'static SlashCommand, usize)> = all()
        .filter_map(|cmd| {
            if cmd.name.starts_with(&q) {
                Some((cmd, 0))
            } else if cmd.aliases.iter().any(|a| a.starts_with(&q)) {
                Some((cmd, 1))
            } else if cmd.name.contains(&q) || cmd.desc.to_ascii_lowercase().contains(&q) {
                Some((cmd, 2))
            } else {
                None
            }
        })
        .collect();
    matches.sort_by_key(|&(_, rank)| rank);
    matches.into_iter().map(|(c, _)| c).collect()
}

/// Whether `line` (without its `/`) starts with a command's name.
pub fn is_command(line: &str) -> bool {
    let name = line.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    let mut all = COMMANDS.iter().chain(CUSTOM.get().into_iter().flatten());
    all.any(|c| c.name == name || c.aliases.contains(&name.as_str()))
}

/// Fuzzy-filters workspace file paths for `@` mentions, prioritizing filename prefix matches.
pub fn filter_files<'a>(files: &'a [String], query: &str) -> Vec<&'a str> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return files.iter().take(MAX_POPUP_ITEMS).map(String::as_str).collect();
    }
    let mut scored: Vec<(&'a str, usize)> = files
        .iter()
        .filter_map(|p| {
            let low = p.to_ascii_lowercase();
            let fname = low.rsplit('/').next().unwrap_or(&low);
            if fname.starts_with(&q) {
                Some((p.as_str(), 0))
            } else if low.starts_with(&q) {
                Some((p.as_str(), 1))
            } else if low.contains(&q) {
                Some((p.as_str(), 2))
            } else if subseq(&low, &q) {
                Some((p.as_str(), 3))
            } else {
                None
            }
        })
        .collect();
    scored.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.len().cmp(&b.0.len())).then_with(|| a.0.cmp(b.0)));
    scored.into_iter().take(MAX_POPUP_ITEMS).map(|(p, _)| p).collect()
}

fn subseq(haystack: &str, needle: &str) -> bool {
    let mut chars = needle.chars();
    let Some(mut cur) = chars.next() else { return true };
    for h in haystack.chars() {
        if h == cur {
            match chars.next() {
                Some(n) => cur = n,
                None => return true,
            }
        }
    }
    false
}

#[derive(Clone, Debug)]
pub struct PendingApproval {
    pub id: String,
    pub name: String,
    pub label: String,
    pub subject: String,
    pub arguments: Value,
}

#[derive(Clone, Debug)]
pub enum Overlay {
    Models { filter: String, selected: usize },
    History { filter: String, selected: usize, items: Vec<Conversation> },
    Status,
    Help { scroll: usize },
    Prompt { scroll: usize },
}

impl Overlay {
    /// The scroll position of an overlay that has one; drawing it keeps the value inside the text.
    pub fn scroll(&mut self) -> Option<&mut usize> {
        match self {
            Overlay::Help { scroll } | Overlay::Prompt { scroll } => Some(scroll),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WarmStatus {
    Idle,
    Loading(String),
    Ready,
    Error(String),
}

#[derive(Clone, Debug)]
pub struct TurnStats {
    pub model: String,
    pub tps: f32,
    pub tokens: usize,
    pub ctx: u32,
    pub elapsed: Duration,
    pub finish: Finish,
}

#[derive(Clone, Debug)]
pub enum ToolRunState {
    Running,
    Done(ToolStatus),
}

#[derive(Clone, Debug)]
pub enum Block {
    User {
        content: String,
    },
    Assistant {
        thinking: String,
        think_elapsed: Option<Duration>,
        content: String,
        streaming: bool,
        stats: Option<TurnStats>,
    },
    Tool {
        id: String,
        name: String,
        subject: String,
        arguments: Value,
        state: ToolRunState,
        output: String,
    },
    Notice {
        icon: &'static str,
        text: String,
        accent: ratatui::style::Color,
    },
    Error {
        message: String,
    },
    /// What an agent turn changed and ran (see `crate::agent::receipt`), collapsed until `ctrl+o`.
    Receipt(Box<crate::agent::receipt::Receipt>),
}

struct BlockCache {
    width: usize,
    expanded: bool,
    spinner_frame: Option<usize>,
    lines: Vec<Line<'static>>,
}

pub struct CachedBlock {
    pub block: Block,
    /// Shown expanded even while `App::expand_thinking` is off (`ctrl+o` on the latest tool call).
    pub expanded: bool,
    cache: Option<BlockCache>,
}

impl CachedBlock {
    pub fn new(block: Block) -> Self {
        Self { block, expanded: false, cache: None }
    }

    pub fn invalidate(&mut self) {
        self.cache = None;
    }

    fn is_animated(&self) -> bool {
        matches!(
            &self.block,
            Block::Assistant { streaming: true, .. } | Block::Tool { state: ToolRunState::Running, .. }
        )
    }

    /// Returns cached rendered lines for `(width, expanded)`, recomputing only when dirty.
    pub fn lines(&mut self, width: usize, expanded: bool, tick: u64) -> &[Line<'static>] {
        let expanded = expanded || self.expanded;
        let frame = self.is_animated().then_some((tick as usize) % SPINNER.len());
        let valid =
            self.cache.as_ref().is_some_and(|c| c.width == width && c.expanded == expanded && c.spinner_frame == frame);
        if !valid {
            let rendered = render_block(&self.block, width, expanded, tick);
            self.cache = Some(BlockCache { width, expanded, spinner_frame: frame, lines: rendered });
        }
        &self.cache.as_ref().unwrap().lines
    }
}

/// Active generation telemetry used for the live status bar while streaming.
pub struct ActiveTurn {
    pub started: Instant,
    pub first_token: Option<Instant>,
    pub think_started: Option<Instant>,
    pub thinking_now: bool,
    pub chars_received: usize,
    pub running_tool: Option<String>,
}

impl ActiveTurn {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            first_token: None,
            think_started: None,
            thinking_now: false,
            chars_received: 0,
            running_tool: None,
        }
    }

    /// Rough live tokens/s estimate while streaming (~3.8 chars per token).
    pub fn live_tps(&self) -> f32 {
        let Some(first) = self.first_token else { return 0.0 };
        let secs = first.elapsed().as_secs_f32();
        if secs < 0.25 || self.chars_received < 12 {
            return 0.0;
        }
        (self.chars_received as f32 / 3.8) / secs
    }
}

/// Outcome of handling one `turn::Out` event inside `App::apply_turn_event`.
pub enum TurnEffect {
    None,
    AutoApprove(String),
    TurnFinished,
}

/// Transient toast notification shown in the status bar for a few seconds.
pub struct Toast {
    pub text: String,
    pub color: ratatui::style::Color,
    pub expires: Instant,
}

pub struct App {
    pub conv_id: Option<String>,
    pub conv_title: String,
    pub model: String,
    pub effort: Reasoning,
    pub mode: Mode,
    pub system: Option<String>,
    pub workspace_short: String,
    pub git_branch: Option<String>,
    /// Three tasks the welcome box offers for this folder ([`crate::project`]).
    pub project_tips: Vec<String>,
    pub hw: Hardware,
    pub models_cache: Vec<ModelEntry>,
    pub loaded_ctx: u32,
    pub last_tokens: usize,
    pub last_tps: f32,
    pub peer_count: usize,
    pub sandbox_summary: String,
    pub warm: WarmStatus,

    pub blocks: Vec<CachedBlock>,
    pub input: InputBox,
    pub active_turn: Option<ActiveTurn>,
    pub pending_approval: Option<PendingApproval>,
    /// Highlighted choice in the approval box: 0 allow once, 1 allow for this chat, 2 deny.
    pub approval_selected: usize,
    pub overlay: Option<Overlay>,
    pub popup_selected: usize,
    pub workspace_files: Vec<String>,

    /// Scroll offset measured in lines from the top of the flattened transcript.
    pub scroll: usize,
    /// When true, viewport stays pinned to the latest line as tokens stream in.
    pub auto_follow: bool,
    /// Cached viewport metrics from the last frame for accurate keyboard & mouse scrolling.
    pub last_viewport_h: usize,
    pub last_total_lines: usize,

    pub expand_thinking: bool,
    pub tick: u64,
    pub toast: Option<Toast>,
    pub ctrl_c_armed: Option<Instant>,
    pub should_quit: bool,
    pub dirty: bool,
    pub force_full_redraw: bool,
    /// A `/best` run waiting for `/best apply` or `/best discard`.
    pub best: Option<super::best::Run>,
    /// A plan-mode turn ended with a plan the user can approve (ctrl+g, `/approve`).
    pub plan_ready: bool,
    /// This node's name, for the HUD.
    pub node_name: String,
    /// `(model, gpu_layers, layers)` of each locally loaded model, refreshed in the background.
    pub loaded_layers: Vec<(String, u32, u32)>,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        conv_id: Option<String>,
        conv_title: String,
        model: String,
        effort: Reasoning,
        mode: Mode,
        system: Option<String>,
        workspace: PathBuf,
        hw: Hardware,
        models_cache: Vec<ModelEntry>,
        sandbox_summary: String,
    ) -> Self {
        let workspace_short = theme::shorten_home(&workspace);
        let git_branch = theme::detect_git_branch(&workspace);
        let project_tips = crate::project::detect(&workspace).suggestions.iter().map(|s| s.line()).collect();
        let loaded_ctx = models_cache.iter().find(|m| m.id == model).map_or(8192, |m| m.ctx.max(8192));
        Self {
            conv_id,
            conv_title,
            model,
            effort,
            mode,
            system,
            workspace_short,
            git_branch,
            project_tips,
            hw,
            models_cache,
            loaded_ctx,
            last_tokens: 0,
            last_tps: 0.0,
            peer_count: 0,
            sandbox_summary,
            warm: WarmStatus::Idle,
            blocks: Vec::new(),
            input: InputBox::default(),
            active_turn: None,
            pending_approval: None,
            approval_selected: 0,
            overlay: None,
            popup_selected: 0,
            workspace_files: Vec::new(),
            scroll: 0,
            auto_follow: true,
            last_viewport_h: 20,
            last_total_lines: 0,
            expand_thinking: false,
            tick: 0,
            toast: None,
            ctrl_c_armed: None,
            should_quit: false,
            dirty: true,
            force_full_redraw: false,
            best: None,
            plan_ready: false,
            node_name: String::new(),
            loaded_layers: Vec::new(),
        }
    }

    pub fn is_busy(&self) -> bool {
        self.active_turn.is_some()
    }

    pub fn needs_animation(&self) -> bool {
        self.active_turn.is_some() || matches!(self.warm, WarmStatus::Loading(_))
    }

    pub fn set_toast(&mut self, text: impl Into<String>, color: ratatui::style::Color) {
        self.toast = Some(Toast { text: text.into(), color, expires: Instant::now() + Duration::from_secs(3) });
        self.dirty = true;
    }

    pub fn active_toast(&self) -> Option<(&str, ratatui::style::Color)> {
        self.toast.as_ref().filter(|t| Instant::now() < t.expires).map(|t| (t.text.as_str(), t.color))
    }

    pub fn push_block(&mut self, block: Block) {
        self.blocks.push(CachedBlock::new(block));
        self.dirty = true;
    }

    pub fn push_notice(&mut self, icon: &'static str, text: impl Into<String>, accent: ratatui::style::Color) {
        self.push_block(Block::Notice { icon, text: text.into(), accent });
    }

    /// Populates the transcript from stored SQLite messages (for `/resume` or `--continue`).
    pub fn hydrate_messages(&mut self, messages: &[Message]) {
        self.blocks.clear();
        // A receipt is shown at the end of its turn, after the steps saved after its reply.
        let mut receipt = None;
        for m in messages {
            if m.role == "user"
                && let Some(r) = receipt.take()
            {
                self.push_block(Block::Receipt(r));
            }
            match m.role.as_str() {
                "user" => self.push_block(Block::User { content: m.content.clone() }),
                "assistant" => {
                    if let Some(skill) = &m.skill {
                        self.push_notice("✦", format!("skill · {}", skill.name), ACCENT_SOFT);
                    }
                    receipt = m.receipt.clone().map(Box::new).or(receipt);
                    if m.content.is_empty() && m.reasoning.is_none() {
                        continue;
                    }
                    self.push_block(Block::Assistant {
                        thinking: m.reasoning.clone().unwrap_or_default(),
                        think_elapsed: None,
                        content: m.content.clone(),
                        streaming: false,
                        stats: None,
                    });
                }
                "summary" => self.push_notice("◇", "older turns compacted into a summary", SUBTEXT),
                "tool" => {
                    if let Some(t) = &m.tool {
                        self.push_block(Block::Tool {
                            id: t.id.clone(),
                            name: t.name.clone(),
                            subject: t.subject.clone(),
                            arguments: t.arguments.clone(),
                            state: ToolRunState::Done(t.status),
                            output: m.content.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        if let Some(r) = receipt {
            self.push_block(Block::Receipt(r));
        }
        self.auto_follow = true;
        self.dirty = true;
    }

    /// Starts a new outgoing user turn locally in the transcript.
    pub fn begin_turn(&mut self, prompt: String) {
        if self.conv_title.is_empty() {
            let line = prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
            self.conv_title = truncate_display(line, 56);
        }
        self.push_block(Block::User { content: prompt });
        self.active_turn = Some(ActiveTurn::new());
        self.auto_follow = true;
        self.dirty = true;
    }

    /// Applies one streamed `turn::Out` event incrementally, invalidating only the modified tail block.
    pub fn apply_turn_event(&mut self, ev: Out) -> TurnEffect {
        self.dirty = true;
        match ev {
            Out::Model { id, why } => {
                self.push_notice("◇", format!("auto → {id} ({why})"), ACCENT);
                TurnEffect::None
            }
            Out::Routed { id, why } => {
                self.push_notice("◇", format!("→ {id} ({why})"), ACCENT);
                TurnEffect::None
            }
            Out::Skill(s) => {
                self.push_notice("✦", format!("skill · {}", s.name), ACCENT_SOFT);
                TurnEffect::None
            }
            Out::Compacted { covered, tokens } => {
                self.compacted(covered, tokens);
                TurnEffect::None
            }
            Out::Recalled { notes } => {
                if !notes.is_empty() {
                    let noun = if notes.len() == 1 { "note" } else { "notes" };
                    self.push_notice("◈", format!("recalled {} {noun} from local memory", notes.len()), SUBTEXT);
                }
                TurnEffect::None
            }
            Out::Thinking { text } => {
                if let Some(turn) = &mut self.active_turn {
                    if turn.first_token.is_none() {
                        turn.first_token = Some(Instant::now());
                    }
                    if turn.think_started.is_none() {
                        turn.think_started = Some(Instant::now());
                    }
                    turn.thinking_now = true;
                    turn.chars_received += text.len();
                }
                self.ensure_streaming_assistant();
                if let Some(last) = self.blocks.last_mut() {
                    if let Block::Assistant { thinking, .. } = &mut last.block {
                        thinking.push_str(&text);
                    }
                    last.invalidate();
                }
                TurnEffect::None
            }
            Out::Answer { text } => {
                let think_dur = if let Some(turn) = &mut self.active_turn {
                    if turn.first_token.is_none() {
                        turn.first_token = Some(Instant::now());
                    }
                    turn.chars_received += text.len();
                    if turn.thinking_now {
                        turn.thinking_now = false;
                        turn.think_started.map(|s| s.elapsed())
                    } else {
                        None
                    }
                } else {
                    None
                };
                self.ensure_streaming_assistant();
                if let Some(last) = self.blocks.last_mut() {
                    if let Block::Assistant { content, think_elapsed, .. } = &mut last.block {
                        if let Some(d) = think_dur {
                            *think_elapsed = Some(d);
                        }
                        content.push_str(&text);
                    }
                    last.invalidate();
                }
                TurnEffect::None
            }
            Out::ToolCall { id, name, label, subject, arguments, needs_approval } => {
                self.finalize_streaming_assistant(None);
                if let Some(turn) = &mut self.active_turn {
                    turn.thinking_now = false;
                    turn.running_tool = Some(label.clone());
                }
                self.push_block(Block::Tool {
                    id: id.clone(),
                    name: name.clone(),
                    subject: subject.clone(),
                    arguments: arguments.clone(),
                    state: ToolRunState::Running,
                    output: String::new(),
                });
                if needs_approval {
                    if self.mode == Mode::Auto {
                        return TurnEffect::AutoApprove(id);
                    }
                    self.pending_approval = Some(PendingApproval { id, name, label, subject, arguments });
                    self.approval_selected = 0;
                }
                TurnEffect::None
            }
            Out::ToolResult { id, status, output } => {
                if self.pending_approval.as_ref().is_some_and(|p| p.id == id) {
                    self.pending_approval = None;
                }
                if let Some(turn) = &mut self.active_turn {
                    turn.running_tool = None;
                }
                for item in self.blocks.iter_mut().rev() {
                    if let Block::Tool { id: tid, state, output: out, .. } = &mut item.block
                        && *tid == id
                    {
                        *state = ToolRunState::Done(status);
                        *out = output;
                        item.invalidate();
                        break;
                    }
                }
                TurnEffect::None
            }
            Out::Done { finish_reason, tokens, model, tps, .. } => {
                let elapsed = self.active_turn.take().map_or(Duration::ZERO, |t| t.started.elapsed());
                self.pending_approval = None;
                if tokens > 0 {
                    self.last_tokens = tokens;
                }
                if tps > 0.0 {
                    self.last_tps = tps;
                }
                let ctx = self.models_cache.iter().find(|m| m.id == model).map_or(self.loaded_ctx, |m| m.ctx.max(1));
                self.loaded_ctx = ctx;
                self.finalize_streaming_assistant(Some(TurnStats {
                    model,
                    tps,
                    tokens,
                    ctx,
                    elapsed,
                    finish: finish_reason,
                }));
                TurnEffect::TurnFinished
            }
            Out::Receipt(r) => {
                // Pushed after the reply, which `Done` (right after) finalizes with its stats.
                self.push_block(Block::Receipt(Box::new(r)));
                TurnEffect::None
            }
            Out::Error { message } => {
                self.active_turn = None;
                self.pending_approval = None;
                self.finalize_streaming_assistant(None);
                self.push_block(Block::Error { message });
                TurnEffect::TurnFinished
            }
            Out::Stopped {} => {
                self.active_turn = None;
                self.pending_approval = None;
                self.finalize_streaming_assistant(None);
                self.push_notice("⏹", "generation stopped", WARN);
                TurnEffect::TurnFinished
            }
        }
    }

    pub fn cancel_active_turn(&mut self) {
        if self.active_turn.is_some() {
            self.active_turn = None;
            self.pending_approval = None;
            self.finalize_streaming_assistant(None);
            self.push_notice("⏹", "stopped by user", WARN);
            self.dirty = true;
        }
    }

    fn ensure_streaming_assistant(&mut self) {
        let already = matches!(self.blocks.last().map(|b| &b.block), Some(Block::Assistant { streaming: true, .. }));
        if !already {
            self.push_block(Block::Assistant {
                thinking: String::new(),
                think_elapsed: None,
                content: String::new(),
                streaming: true,
                stats: None,
            });
        }
    }

    fn finalize_streaming_assistant(&mut self, stats: Option<TurnStats>) {
        // The reply is last, or just before the turn's receipt.
        let from = self.blocks.len().saturating_sub(2);
        let reply = self.blocks[from..].iter_mut().rev().find(|b| matches!(b.block, Block::Assistant { .. }));
        if let Some(last) = reply
            && let Block::Assistant { streaming, stats: slot, .. } = &mut last.block
            && *streaming
        {
            *streaming = false;
            if stats.is_some() {
                *slot = stats;
            }
            last.invalidate();
        }
    }

    /// Returns the last non-empty assistant answer for `/copy` (`Ctrl+Y`).
    pub fn last_assistant_reply(&self) -> Option<&str> {
        self.blocks.iter().rev().find_map(|b| match &b.block {
            Block::Assistant { content, .. } if !content.trim().is_empty() => Some(content.as_str()),
            _ => None,
        })
    }

    /// Toggles the latest receipt or tool call's full output (or reply with thinking); `false` when there is none.
    pub fn toggle_last_expanded(&mut self) -> bool {
        let tool = self.blocks.iter().rposition(|b| matches!(b.block, Block::Tool { .. } | Block::Receipt(_)));
        let thought = || {
            self.blocks
                .iter()
                .rposition(|b| matches!(&b.block, Block::Assistant { thinking, .. } if !thinking.is_empty()))
        };
        let Some(b) = tool.or_else(thought).map(|i| &mut self.blocks[i]) else { return false };
        b.expanded = !b.expanded;
        self.dirty = true;
        true
    }

    /// Computes total lines across `header` and all cached blocks and extracts ONLY the visible window
    /// `[scroll .. scroll + viewport_h]`, keeping per-frame work strictly O(viewport_h).
    pub fn visible_transcript(
        &mut self,
        width: usize,
        viewport_h: usize,
        header: Vec<Line<'static>>,
    ) -> (Vec<Line<'static>>, usize, usize) {
        let expanded = self.expand_thinking;
        let tick = self.tick;
        let mut total = header.len();
        for b in &mut self.blocks {
            total += b.lines(width, expanded, tick).len();
        }
        let max_scroll = total.saturating_sub(viewport_h);
        if self.auto_follow {
            self.scroll = max_scroll;
        } else if self.scroll > max_scroll {
            self.scroll = max_scroll;
            self.auto_follow = true;
        }
        self.last_viewport_h = viewport_h;
        self.last_total_lines = total;

        let start = self.scroll;
        let end = (start + viewport_h).min(total);
        let mut out = Vec::with_capacity(end.saturating_sub(start));
        let mut cursor = header.len();
        out.extend(header.into_iter().skip(start).take(end.saturating_sub(start)));
        for b in &mut self.blocks {
            if cursor >= end {
                break;
            }
            let blines = b.lines(width, expanded, tick);
            let blen = blines.len();
            let b_end = cursor + blen;
            if b_end > start && cursor < end {
                let lo = start.saturating_sub(cursor);
                let hi = (end - cursor).min(blen);
                out.extend_from_slice(&blines[lo..hi]);
            }
            cursor = b_end;
            if cursor >= end {
                break;
            }
        }
        (out, total, max_scroll)
    }

    pub fn scroll_up(&mut self, lines: usize) {
        self.auto_follow = false;
        self.scroll = self.scroll.saturating_sub(lines);
        self.dirty = true;
    }

    pub fn scroll_down(&mut self, lines: usize) {
        let max_scroll = self.last_total_lines.saturating_sub(self.last_viewport_h);
        self.scroll = (self.scroll + lines).min(max_scroll);
        if self.scroll >= max_scroll {
            self.auto_follow = true;
        }
        self.dirty = true;
    }

    pub fn scroll_to_bottom(&mut self) {
        self.auto_follow = true;
        self.scroll = self.last_total_lines.saturating_sub(self.last_viewport_h);
        self.dirty = true;
    }

    /// Older messages were summarized: says so, and the context meter shows the smaller history.
    pub fn compacted(&mut self, covered: usize, tokens: usize) {
        self.push_notice("◇", format!("compacted {covered} older messages into a summary"), SUBTEXT);
        self.last_tokens = tokens;
    }

    /// Context fill percentage (0..=100) for the active conversation.
    pub fn context_pct(&self) -> u8 {
        if self.loaded_ctx == 0 || self.last_tokens == 0 {
            return 0;
        }
        ((self.last_tokens as f64 / f64::from(self.loaded_ctx)) * 100.0).round().clamp(0.0, 100.0) as u8
    }

    /// Filtered model list for the `/model` modal (`auto` first, then local/peer chat models).
    pub fn filtered_models(&self, filter: &str) -> Vec<ModelPickerRow> {
        let q = filter.trim().to_ascii_lowercase();
        let mut rows = Vec::new();
        let auto_desc = "Automatic — picks the biggest fast model across your machines";
        if q.is_empty() || AUTO.contains(&q) || auto_desc.to_ascii_lowercase().contains(&q) {
            rows.push(ModelPickerRow {
                id: AUTO.to_owned(),
                loaded: false,
                thinks: false,
                vision: false,
                size: 0,
                ctx: 0,
                quant: String::new(),
                tps: 0.0,
                measured: false,
                is_auto: true,
            });
        }
        for m in &self.models_cache {
            if !m.chats() {
                continue;
            }
            if !q.is_empty()
                && !m.id.to_ascii_lowercase().contains(&q)
                && !m.family.to_ascii_lowercase().contains(&q)
                && !m.quant.to_ascii_lowercase().contains(&q)
            {
                continue;
            }
            rows.push(ModelPickerRow {
                id: m.id.clone(),
                loaded: m.loaded,
                thinks: m.thinks,
                vision: m.vision,
                size: m.size,
                ctx: m.ctx,
                quant: m.quant.clone(),
                tps: m.tps,
                measured: m.measured,
                is_auto: false,
            });
        }
        rows
    }

    /// Selected model metadata from the catalog (when not `auto`).
    pub fn current_model_entry(&self) -> Option<&ModelEntry> {
        self.models_cache.iter().find(|m| m.id == self.model)
    }

    /// The largest chat model bigger than the current one (by parameters, then file size); any is bigger than `auto`.
    pub fn bigger_model(&self) -> Option<&ModelEntry> {
        crate::models::bigger(&self.models_cache, &self.model)
    }

    /// The concrete model behind `model`: itself, or what `auto` last routed to.
    pub fn running_model(&self) -> &str {
        if self.model != AUTO {
            return &self.model;
        }
        self.blocks
            .iter()
            .rev()
            .find_map(|b| match &b.block {
                Block::Assistant { stats: Some(s), .. } => Some(s.model.as_str()),
                _ => None,
            })
            .unwrap_or(AUTO)
    }
}

#[derive(Clone, Debug)]
pub struct ModelPickerRow {
    pub id: String,
    pub loaded: bool,
    pub thinks: bool,
    pub vision: bool,
    pub size: u64,
    pub ctx: u32,
    pub quant: String,
    pub tps: f32,
    pub measured: bool,
    pub is_auto: bool,
}

/// The model `/machine` switches to on `node` (`None` is this one): its loaded chat model, else its largest.
pub fn machine_model<'a>(models: &'a [ModelEntry], node: Option<&str>) -> Option<&'a ModelEntry> {
    models.iter().filter(|m| m.chats() && m.node.as_deref() == node).max_by_key(|m| (m.loaded, m.params, m.size))
}

/// Encodes `text` as an OSC 52 clipboard escape sequence supported by modern terminals, tmux, and SSH.
pub fn osc52_sequence(text: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    format!("\x1b]52;c;{encoded}\x07")
}

/// Renders one transcript `Block` into wrapped `Line<'static>`s for caching.
fn render_block(block: &Block, width: usize, expanded: bool, tick: u64) -> Vec<Line<'static>> {
    let width = width.max(20);
    let mut lines = Vec::new();
    match block {
        Block::User { content } => {
            lines.push(Line::default());
            let bg = Style::default().bg(RAISED);
            let first = vec![Span::styled(" ❯ ", bg.fg(ACCENT_BRIGHT).add_modifier(Modifier::BOLD))];
            let cont = vec![Span::styled("   ", bg)];
            for line in wrap_plain(content, width.saturating_sub(1), bg.fg(INK), first, cont) {
                lines.push(pad_to(line, width, bg));
            }
        }
        Block::Assistant { thinking, think_elapsed, content, streaming, stats } => {
            lines.push(Line::default());

            // Collapsible thinking / reasoning block
            if !thinking.is_empty() {
                let think_style = Style::default().fg(MUTED).add_modifier(Modifier::ITALIC);
                let is_thinking_live = *streaming && content.is_empty();
                let header = if is_thinking_live {
                    let spin = SPINNER[(tick as usize) % SPINNER.len()];
                    let chars = thinking.chars().count();
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(format!("{spin} "), Style::default().fg(ACCENT_SOFT)),
                        Span::styled("Thinking", Style::default().fg(ACCENT_SOFT).add_modifier(Modifier::BOLD)),
                        Span::styled(format!(" · {chars} chars"), theme::muted()),
                    ])
                } else {
                    let arrow = if expanded { "▾" } else { "▸" };
                    let dur = think_elapsed.map(|d| format!(" for {}", theme::format_duration(d))).unwrap_or_default();
                    let hint = if expanded { "ctrl+t to collapse" } else { "ctrl+t to expand" };
                    Line::from(vec![
                        Span::raw(" "),
                        Span::styled(format!("{arrow} Thought{dur}"), Style::default().fg(ACCENT_SOFT)),
                        Span::styled(format!(" ({hint})"), theme::muted()),
                    ])
                };
                lines.push(header);

                if expanded || is_thinking_live {
                    let pref = vec![Span::raw(" "), Span::styled("│ ", Style::default().fg(theme::ACCENT_DIM))];
                    let body = wrap_plain(thinking.trim(), width, think_style, pref.clone(), pref);
                    if expanded {
                        lines.extend(body);
                    } else {
                        // Show a compact 3-line live tail preview while thinking so the viewport stays serene.
                        let skip = body.len().saturating_sub(3);
                        if skip > 0 {
                            lines.push(Line::from(vec![
                                Span::raw(" "),
                                Span::styled("│ ", Style::default().fg(theme::ACCENT_DIM)),
                                Span::styled(format!("… ({skip} earlier lines · ctrl+t to expand)"), theme::muted()),
                            ]));
                        }
                        lines.extend(body.into_iter().skip(skip));
                    }
                }
            }

            // Assistant Markdown reply
            if !content.is_empty() {
                if !thinking.is_empty() {
                    lines.push(Line::default());
                }
                let mut md = render_markdown(content, width, 3);
                // Add a crisp accent bullet on the first visible content line.
                if let Some(first) = md.first_mut()
                    && let Some(first_span) = first.spans.first_mut()
                    && first_span.content.starts_with("   ")
                {
                    let rest = first_span.content[3..].to_owned();
                    first_span.content = rest.into();
                    let dot = if *streaming {
                        Span::styled(" ✦ ", Style::default().fg(ACCENT_BRIGHT))
                    } else {
                        Span::styled(" ● ", Style::default().fg(ACCENT))
                    };
                    first.spans.insert(0, dot);
                }
                lines.extend(md);
            } else if *streaming && thinking.is_empty() {
                let spin = SPINNER[(tick as usize) % SPINNER.len()];
                lines.push(Line::from(vec![
                    Span::styled(format!(" {spin} "), Style::default().fg(ACCENT_BRIGHT)),
                    Span::styled("Generating…", theme::subtext()),
                ]));
            }

            // Discreet telemetry footer after turn completion
            if let Some(st) = stats {
                let mut meta = vec![Span::raw("   ")];
                let tps_color = if st.tps >= 25.0 {
                    OK
                } else if st.tps >= 10.0 {
                    ACCENT
                } else {
                    SUBTEXT
                };
                if st.tps > 0.0 {
                    meta.push(Span::styled(format!("{:.1} tok/s", st.tps), Style::default().fg(tps_color)));
                    meta.push(Span::styled(" · ", theme::muted()));
                }
                if st.tokens > 0 {
                    let pct = ((st.tokens as f64 / f64::from(st.ctx.max(1))) * 100.0).round() as u32;
                    meta.push(Span::styled(format!("{} ctx ({pct}%)", theme::format_count(st.tokens)), theme::muted()));
                    meta.push(Span::styled(" · ", theme::muted()));
                }
                meta.push(Span::styled(theme::format_duration(st.elapsed), theme::muted()));
                if st.finish == Finish::Length {
                    meta.push(Span::styled(" · length limit", Style::default().fg(WARN)));
                }
                if !st.model.is_empty() {
                    meta.push(Span::styled(format!(" · {}", truncate_display(&st.model, 28)), theme::muted()));
                }
                lines.push(Line::from(meta));
            }
        }
        Block::Tool { name, subject, arguments, state, output, .. } => {
            lines.push(Line::default());
            let (badge, badge_color) = match state {
                ToolRunState::Running => (SPINNER[(tick as usize) % SPINNER.len()], WARN),
                ToolRunState::Done(ToolStatus::Ok) => ("●", OK),
                ToolRunState::Done(ToolStatus::Error) => ("✗", DANGER),
                ToolRunState::Done(ToolStatus::Denied) => ("⊘", WARN),
            };
            let mut header = vec![
                Span::raw(" "),
                Span::styled(format!("{badge} "), Style::default().fg(badge_color)),
                Span::styled(name.clone(), Style::default().fg(INK).add_modifier(Modifier::BOLD)),
            ];
            if !subject.is_empty() {
                let room = width.saturating_sub(name.chars().count() + 5).max(8);
                let shown = truncate_display(&subject.replace('\n', " "), room);
                header.push(Span::styled(format!("({shown})"), theme::subtext()));
            }
            // Errors a language server found in the file just written (see agent::lsp).
            match crate::agent::lsp::errors_in(output) {
                0 => {}
                n => header.push(Span::styled(
                    format!(" · {n} error{}", if n == 1 { "" } else { "s" }),
                    Style::default().fg(DANGER),
                )),
            }
            lines.push(Line::from(header));
            lines.extend(elbow(tool_body(name, arguments, state, output, width.saturating_sub(6), expanded)));
        }
        Block::Notice { icon, text, accent } => {
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled(format!("{icon} "), Style::default().fg(*accent)),
                Span::styled(truncate_display(text, width.saturating_sub(6)), theme::subtext()),
            ]));
        }
        Block::Receipt(r) => lines.extend(super::receipt::render(r, width, expanded)),
        Block::Error { message } => {
            lines.push(Line::default());
            let first =
                vec![Span::raw(" "), Span::styled("✗ ", Style::default().fg(DANGER).add_modifier(Modifier::BOLD))];
            let cont = vec![Span::raw("   ")];
            lines.extend(wrap_plain(message, width, Style::default().fg(DANGER).bg(SURFACE_HI), first, cont));
        }
    }
    lines
}

/// Indents a tool call's body under its header, the first line behind a `⎿`.
fn elbow(body: Vec<Line<'static>>) -> Vec<Line<'static>> {
    body.into_iter()
        .enumerate()
        .map(|(i, mut line)| {
            let lead = if i == 0 { "   ⎿  " } else { "      " };
            line.spans.insert(0, Span::styled(lead, Style::default().fg(MUTED)));
            line
        })
        .collect()
}

/// Pads `line` to `width` columns with `fill`, so a background reads as one band.
fn pad_to(mut line: Line<'static>, width: usize, fill: Style) -> Line<'static> {
    let gap = width.saturating_sub(line.width());
    if gap > 0 {
        line.spans.push(Span::styled(" ".repeat(gap), fill));
    }
    line
}

/// Lines a collapsed tool call shows of its output; expanded shows up to `EXPANDED_LINES`.
const COLLAPSED_LINES: usize = 3;
const EXPANDED_LINES: usize = 400;

/// A tool call's result summary (first lines and `+N lines`), plus a compact diff for file edits.
fn tool_body(
    name: &str,
    arguments: &Value,
    state: &ToolRunState,
    output: &str,
    w: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let mut body = Vec::new();
    let max_show = if expanded { EXPANDED_LINES } else { COLLAPSED_LINES };
    if name == "update_plan" {
        for line in output.lines() {
            let (mark, style) = if line.starts_with("- [x] ") {
                ("✓ ", Style::default().fg(OK))
            } else if line.starts_with("- [ ] ") {
                ("○ ", theme::subtext())
            } else {
                ("  ", theme::subtext())
            };
            let text = line.strip_prefix("- [x] ").or_else(|| line.strip_prefix("- [ ] ")).unwrap_or(line);
            body.push(Line::from(vec![
                Span::styled(mark, style),
                Span::styled(truncate_display(text, w.saturating_sub(2)), style),
            ]));
        }
    } else if !output.is_empty() {
        let style = match state {
            ToolRunState::Done(ToolStatus::Error) => theme::danger(),
            ToolRunState::Done(ToolStatus::Denied) => theme::warn(),
            _ => theme::subtext(),
        };
        let out_lines: Vec<&str> = output.trim_end().lines().collect();
        for &l in out_lines.iter().take(max_show) {
            body.push(Line::from(Span::styled(truncate_display(l, w), style)));
        }
        if out_lines.len() > max_show {
            let hint = format!("… +{} lines (ctrl+t to expand)", out_lines.len() - max_show);
            body.push(Line::from(Span::styled(hint, theme::muted())));
        }
    }

    let limit = if expanded { 40 } else { 4 };
    let str_arg = |k: &str| arguments.get(k).and_then(Value::as_str);
    let diff = match (name, str_arg("find"), str_arg("replace"), str_arg("content")) {
        ("edit_file", Some(find), Some(replace), _) => render_mini_diff(find, replace, w, 0, limit),
        ("write_file", _, _, Some(content)) => render_mini_diff("", content, w, 0, limit),
        _ => Vec::new(),
    };
    for line in diff {
        let fill =
            line.spans.last().map_or_else(Style::default, |s| Style::default().bg(s.style.bg.unwrap_or_default()));
        body.push(pad_to(line, w, fill));
    }

    if body.is_empty() && matches!(state, ToolRunState::Running) {
        body.push(Line::from(Span::styled("running…", theme::muted())));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_app() -> App {
        let models = vec![
            ModelEntry {
                id: "Qwen3-8B-Q4_K_M".into(),
                thinks: true,
                loaded: true,
                size: 5_000_000_000,
                ctx: 32768,
                quant: "Q4_K_M".into(),
                tps: 45.0,
                measured: true,
                ..Default::default()
            },
            ModelEntry { id: "bge-m3-Q4_K_M".into(), embedding: true, ..Default::default() },
        ];
        App::new(
            Some("conv1".into()),
            String::new(),
            "Qwen3-8B-Q4_K_M".into(),
            Reasoning::Deep,
            Mode::Agent,
            None,
            PathBuf::from("/tmp/ws"),
            Hardware::default(),
            models,
            "bubblewrap (auto)".into(),
        )
    }

    #[test]
    fn mode_cycles_in_clean_order_and_parses() {
        assert_eq!(Mode::Plan.cycle(), Mode::Agent);
        assert_eq!(Mode::Agent.cycle(), Mode::Auto);
        assert_eq!(Mode::Auto.cycle(), Mode::Chat);
        assert_eq!(Mode::Chat.cycle(), Mode::Plan);
        assert_eq!(Mode::parse("plan"), Some(Mode::Plan));
        assert!(Mode::Plan.uses_agent() && !Mode::Chat.uses_agent());
        assert_eq!(Mode::parse("auto"), Some(Mode::Auto));
        assert_eq!(Mode::parse("chat"), Some(Mode::Chat));
        assert_eq!(Mode::parse("agent"), Some(Mode::Agent));
        assert_eq!(Mode::parse("nope"), None);
    }

    #[test]
    fn turn_reducer_handles_streaming_tools_auto_approve_and_completion() {
        let mut app = sample_app();
        app.mode = Mode::Auto;
        app.begin_turn("Inspect files".into());
        assert!(app.is_busy());

        assert!(matches!(app.apply_turn_event(Out::Thinking { text: "plan".into() }), TurnEffect::None));
        assert!(matches!(app.apply_turn_event(Out::Answer { text: "Checking.".into() }), TurnEffect::None));

        let eff = app.apply_turn_event(Out::ToolCall {
            id: "t1".into(),
            name: "run_command".into(),
            label: "Run command".into(),
            subject: "ls".into(),
            arguments: json!({"command": "ls"}),
            needs_approval: true,
        });
        assert!(matches!(eff, TurnEffect::AutoApprove(id) if id == "t1"), "auto mode approves immediately");
        assert!(app.pending_approval.is_none());

        app.apply_turn_event(Out::ToolResult { id: "t1".into(), status: ToolStatus::Ok, output: "Cargo.toml".into() });
        app.apply_turn_event(Out::Answer { text: "Found Cargo.toml.".into() });
        let receipt = crate::agent::receipt::Receipt { why: "no check ran".into(), ..Default::default() };
        app.apply_turn_event(Out::Receipt(receipt));
        let done = app.apply_turn_event(Out::Done {
            message: 1,
            finish_reason: Finish::Stop,
            tokens: 1638,
            model: "Qwen3-8B-Q4_K_M".into(),
            tps: 52.4,
            usage: Default::default(),
        });
        assert!(matches!(done, TurnEffect::TurnFinished));
        let n = app.blocks.len();
        assert!(
            matches!(&app.blocks[n - 2].block, Block::Assistant { streaming: false, stats: Some(_), .. }),
            "the reply before the receipt still gets its stats"
        );
        assert!(app.toggle_last_expanded() && app.blocks[n - 1].expanded, "ctrl+o opens the receipt");
        assert!(!app.is_busy());
        assert_eq!(app.last_assistant_reply(), Some("Found Cargo.toml."));
        assert_eq!(app.context_pct(), 5);
    }

    #[test]
    fn ask_mode_queues_pending_approval_instead_of_auto_approving() {
        let mut app = sample_app();
        app.mode = Mode::Agent;
        app.begin_turn("Write test".into());
        let eff = app.apply_turn_event(Out::ToolCall {
            id: "t2".into(),
            name: "write_file".into(),
            label: "Write file".into(),
            subject: "a.txt".into(),
            arguments: json!({"path": "a.txt", "content": "hi"}),
            needs_approval: true,
        });
        assert!(matches!(eff, TurnEffect::None));
        assert_eq!(app.pending_approval.as_ref().unwrap().id, "t2");
    }

    #[test]
    fn cached_viewport_slices_only_visible_window() {
        let mut app = sample_app();
        for i in 0..20 {
            app.push_block(Block::User { content: format!("Question number {i}") });
            app.push_block(Block::Assistant {
                thinking: String::new(),
                think_elapsed: None,
                content: format!("Answer number {i} with some markdown **bold** text."),
                streaming: false,
                stats: None,
            });
        }
        let (vis, total, max_scroll) = app.visible_transcript(60, 10, Vec::new());
        assert_eq!(vis.len(), 10);
        assert!(total > 40);
        assert_eq!(app.scroll, max_scroll);

        app.scroll_up(15);
        assert!(!app.auto_follow);
        let (vis_up, _, _) = app.visible_transcript(60, 10, Vec::new());
        assert_eq!(vis_up.len(), 10);
        assert_ne!(vis, vis_up);

        app.scroll_to_bottom();
        assert!(app.auto_follow);
    }

    #[test]
    fn model_picker_excludes_embedding_models_and_includes_auto() {
        let app = sample_app();
        let all = app.filtered_models("");
        assert_eq!(all.len(), 2);
        assert!(all[0].is_auto);
        assert_eq!(all[1].id, "Qwen3-8B-Q4_K_M");
        assert_eq!(app.filtered_models("bge").len(), 0);
        assert_eq!(app.filtered_models("qwen").len(), 1);
    }

    #[test]
    fn escalating_picks_the_largest_bigger_chat_model() {
        let mut app = sample_app();
        let chat = |id: &str, params: u64, size: u64| ModelEntry { id: id.into(), params, size, ..Default::default() };
        app.models_cache = vec![
            chat("small", 1, 9),
            chat("mid", 8, 5),
            chat("big@node", 14, 8),
            ModelEntry { id: "huge-embed".into(), params: 99, embedding: true, ..Default::default() },
        ];
        app.model = "mid".into();
        assert_eq!(app.bigger_model().map(|m| m.id.as_str()), Some("big@node"));
        app.model = "big@node".into();
        assert!(app.bigger_model().is_none(), "nothing bigger");
        app.model = AUTO.into();
        assert_eq!(app.bigger_model().map(|m| m.id.as_str()), Some("big@node"));
    }

    #[test]
    fn filters_commands_files_and_encodes_osc52() {
        assert_eq!(filter_commands("mod")[0].name, "model");
        assert_eq!(filter_commands("quit")[0].name, "exit");

        let files = vec!["src/main.rs".into(), "src/tui/ui.rs".into(), "Cargo.toml".into()];
        assert_eq!(filter_files(&files, "main"), vec!["src/main.rs"]);
        assert_eq!(filter_files(&files, "ui"), vec!["src/tui/ui.rs"]);

        let seq = osc52_sequence("hi");
        assert_eq!(seq, "\x1b]52;c;aGk=\x07");
    }

    #[test]
    fn machine_model_prefers_loaded_then_largest_chat_model() {
        let m = |id: &str, node: Option<&str>, loaded: bool, params: u64, size: u64, embedding: bool| ModelEntry {
            id: id.into(),
            node: node.map(Into::into),
            loaded,
            params,
            size,
            embedding,
            ..Default::default()
        };
        let mut models = vec![
            m("small", None, false, 1, 9, false),
            m("big", None, false, 8, 5, false),
            m("big-q8", None, false, 8, 8, false),
            m("embed", None, false, 99, 99, true),
            m("far@box", Some("box"), false, 70, 40, false),
        ];
        assert_eq!(machine_model(&models, None).unwrap().id, "big-q8");
        assert_eq!(machine_model(&models, Some("box")).unwrap().id, "far@box");
        assert!(machine_model(&models, Some("gone")).is_none());
        models[0].loaded = true;
        assert_eq!(machine_model(&models, None).unwrap().id, "small");
    }
}
