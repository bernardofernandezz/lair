//! Interactive terminal UI (`lair chat`, alias `run`/`tui`, in an interactive terminal).
//!
//! Connects directly to [`Lair`] and [`crate::turn::run`] for local GGUF / Ollama / Tailscale peer
//! inference, agent workspace tools, inline approvals, SQLite persistence, and local memory — with
//! adaptive 60 fps synchronized rendering, zero idle CPU, and panic-safe terminal restoration.

mod best;
pub mod input;
pub mod markdown;
mod receipt;
pub mod state;
mod tasks;
pub mod theme;
pub mod ui;

use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture, Event, KeyCode,
    KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen, LeaveAlternateScreen,
    disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use tokio::sync::mpsc;

use crate::agent::{Decision, tools};
use crate::generation::Reasoning;
use crate::lair::Lair;
use crate::models::AUTO;
use crate::store::Settings;
use crate::turn::{self, Out};

use input::Shortcut;
use state::{App, Mode, Overlay, TurnEffect, WarmStatus, filter_commands, filter_files, osc52_sequence};
use theme::{ACCENT, ACCENT_SOFT, DANGER, MUTED, OK, WARN};

/// Maximum redraw cadence during rapid token streaming (~60 fps).
const STREAM_FRAME: Duration = Duration::from_millis(16);
/// Spinner & status pulse cadence while generating or loading (~12.5 fps).
const ANIM_TICK: Duration = Duration::from_millis(80);
/// Workspace file cap for `@` mention autocomplete.
const MAX_WORKSPACE_FILES: usize = 2000;
/// How often the HUD re-reads memory and GPU offload.
const HW_REFRESH: Duration = Duration::from_secs(3);

#[derive(Clone, Debug)]
pub enum Resume {
    Latest,
    ById(String),
}

pub struct TuiOpts {
    pub model: String,
    pub system: Option<String>,
    pub mode: Mode,
    pub effort: Reasoning,
    pub resume: Option<Resume>,
}

enum BgEvent {
    WarmDone {
        model: String,
        err: Option<String>,
    },
    WorkspaceFiles(Vec<String>),
    PeersUpdated,
    ModelsRescanned,
    Best(best::Event),
    /// A `/task` started, on the server or here, or didn't.
    TaskStarted(Result<(crate::tasks::Task, bool), String>),
    Hardware(crate::hw::Hardware, Vec<crate::engine::LoadedInfo>),
    /// A `!command` the user ran finished.
    Shell {
        command: String,
        output: String,
    },
    Compacted(Result<Option<crate::compact::Compacted>, String>),
}

/// Restores terminal state unconditionally on drop or panic.
struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        enable_raw_mode()?;
        let mut out = io::stdout();
        execute!(out, EnterAlternateScreen, Clear(ClearType::All), EnableBracketedPaste, EnableMouseCapture)?;
        Ok(Self)
    }

    fn restore() {
        let _ = disable_raw_mode();
        let mut out = io::stdout();
        let _ = execute!(
            out,
            EndSynchronizedUpdate,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show
        );
        let _ = out.flush();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        Self::restore();
    }
}

/// Launches the full-screen interactive TUI backed directly by `lair`.
pub async fn run(lair: Arc<Lair>, opts: TuiOpts) -> Result<()> {
    let result = run_inner(lair, opts).await;
    // Servers the agent started in the background end with the session.
    crate::agent::process::stop_all();
    result
}

async fn run_inner(lair: Arc<Lair>, opts: TuiOpts) -> Result<()> {
    // Hydrate an existing conversation when resuming; fresh sessions persist lazily on first prompt.
    let (conv, initial_messages) = open_conversation(&lair, &opts)?;
    let initial_model = conv.as_ref().and_then(|c| c.model.clone()).unwrap_or_else(|| opts.model.clone());
    let initial_effort = conv.as_ref().and_then(|c| c.effort).unwrap_or(opts.effort);
    let conv_id = conv.as_ref().map(|c| c.id.clone());
    let conv_title = conv.map_or_else(String::new, |c| c.title);

    let hw = crate::hw::hardware();
    let models_cache = lair.models.list();
    let sandbox_st = crate::agent::sandbox::status(lair.config().sandbox());
    let sandbox_summary = match sandbox_st.backend {
        Some(b) if sandbox_st.active => format!("{b} ({})", sandbox_st.mode),
        _ => format!("inactive ({})", sandbox_st.mode),
    };

    let mut app = App::new(
        conv_id,
        conv_title,
        initial_model,
        initial_effort,
        opts.mode,
        opts.system,
        lair.workspace.clone(),
        hw,
        models_cache,
        sandbox_summary,
    );
    if !initial_messages.is_empty() {
        app.hydrate_messages(&initial_messages);
    }
    app.node_name = lair.node_name();
    state::set_custom(crate::commands::list(&lair.workspace));
    if let Some(hint) = crate::import::hint() {
        app.push_notice("↪", hint, ACCENT_SOFT);
    }

    // Install a panic hook that restores the user's terminal before printing a panic message.
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        TerminalGuard::restore();
        prev_hook(info);
    }));

    let _guard = TerminalGuard::enter()?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;

    // Dedicated OS thread for blocking terminal event reads (zero idle CPU, works across all OSes).
    let stop_reader = Arc::new(AtomicBool::new(false));
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Event>();
    let reader_handle = spawn_event_reader(ev_tx, stop_reader.clone());

    let (bg_tx, mut bg_rx) = mpsc::unbounded_channel::<BgEvent>();

    // Background tasks: workspace file index, Tailscale peer discovery, local memory, and model warm-up.
    spawn_workspace_scan(lair.workspace.clone(), bg_tx.clone());
    let peer_task = spawn_peer_discovery(lair.clone(), bg_tx.clone());
    let mem_task = tokio::spawn(crate::memory::run(lair.clone()));
    let mut warm_task = start_model_warmup(&lair, &mut app, &bg_tx);
    let hw_task = spawn_hw_refresh(lair.clone(), bg_tx.clone());

    let mut turn_rx: Option<mpsc::UnboundedReceiver<Out>> = None;
    let mut anim_interval = tokio::time::interval(ANIM_TICK);
    anim_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    // Initial render right away (<15ms startup!).
    draw_synced(&mut terminal, &mut app, &lair)?;
    app.dirty = false;
    let mut last_draw = Instant::now();

    loop {
        if app.should_quit {
            break;
        }

        // Only tick the animation timer when a spinner/toast is actually active -> 0% idle CPU.
        let need_timer = app.needs_animation() || app.toast.is_some();
        let pending_frame = app.dirty && last_draw.elapsed() < STREAM_FRAME;
        let frame_wait =
            if pending_frame { STREAM_FRAME.saturating_sub(last_draw.elapsed()) } else { Duration::from_secs(3600) };

        let mut immediate_draw = false;

        tokio::select! {
            biased;

            Some(ev) = ev_rx.recv() => {
                handle_term_event(ev, &mut app, &lair, &mut turn_rx, &bg_tx, &mut warm_task, &mut terminal);
                // Drain any queued input events (e.g. fast mouse wheel or rapid typing) in one batch.
                while let Ok(more) = ev_rx.try_recv() {
                    if app.should_quit {
                        break;
                    }
                    handle_term_event(more, &mut app, &lair, &mut turn_rx, &bg_tx, &mut warm_task, &mut terminal);
                }
                immediate_draw = true;
            }

            Some(out) = recv_turn(&mut turn_rx) => {
                process_turn_event(out, &mut app, &lair, &mut turn_rx);
                // Batch-drain bursts of tokens so 200+ tok/s streaming stays silky smooth and cheap.
                let mut drained = 0;
                while drained < 64 {
                    let next = turn_rx.as_mut().and_then(|rx| rx.try_recv().ok());
                    match next {
                        Some(more) => {
                            process_turn_event(more, &mut app, &lair, &mut turn_rx);
                            drained += 1;
                        }
                        None => break,
                    }
                }
            }

            Some(bg) = bg_rx.recv() => {
                handle_bg_event(bg, &mut app, &lair);
            }

            _ = tokio::time::sleep(frame_wait), if pending_frame => {}

            _ = anim_interval.tick(), if need_timer => {
                app.tick = app.tick.wrapping_add(1);
                if app.toast.as_ref().is_some_and(|t| Instant::now() >= t.expires) {
                    app.toast = None;
                    app.dirty = true;
                }
                if app.needs_animation() {
                    app.dirty = true;
                }
            }
        }

        if app.should_quit {
            break;
        }

        if app.force_full_redraw {
            app.force_full_redraw = false;
            // Clear via crossterm + fresh buffer without querying cursor position (avoids stdin race).
            execute!(terminal.backend_mut(), Clear(ClearType::All))?;
            terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
            app.dirty = true;
            immediate_draw = true;
        }

        if app.dirty && (immediate_draw || last_draw.elapsed() >= STREAM_FRAME) {
            draw_synced(&mut terminal, &mut app, &lair)?;
            app.dirty = false;
            last_draw = Instant::now();
        }
    }

    // Graceful teardown: restore terminal first, save newly measured benchmarks, stop reader.
    let was_blocking = turn_rx.is_some() || matches!(app.warm, WarmStatus::Loading(_));
    drop(turn_rx);
    if let Some(t) = warm_task {
        t.abort();
    }
    peer_task.abort();
    mem_task.abort();
    hw_task.abort();
    lair.stopping.send_replace(true);
    if let Some(run) = app.best.take() {
        run.close();
    }
    if let Some(measured) = lair.models.unsaved_bench() {
        let _ = measured.save(&lair.store);
    }
    stop_reader.store(true, Ordering::Relaxed);
    let _ = reader_handle.join();
    drop(terminal);
    drop(_guard);
    // Avoid waiting for a detached llama.cpp `spawn_blocking` load/decode thread on runtime shutdown.
    if was_blocking {
        crate::agent::process::stop_all();
        std::process::exit(0);
    }
    Ok(())
}

async fn recv_turn(rx: &mut Option<mpsc::UnboundedReceiver<Out>>) -> Option<Out> {
    match rx.as_mut() {
        Some(channel) => channel.recv().await,
        None => std::future::pending().await,
    }
}

fn draw_synced(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App, lair: &Lair) -> Result<()> {
    let _ = execute!(terminal.backend_mut(), BeginSynchronizedUpdate);
    let res = terminal.draw(|frame| ui::draw(frame, app, lair)).map(|_| ());
    let _ = execute!(terminal.backend_mut(), EndSynchronizedUpdate);
    let _ = terminal.backend_mut().flush();
    res?;
    Ok(())
}

fn open_conversation(
    lair: &Lair,
    opts: &TuiOpts,
) -> Result<(Option<crate::store::Conversation>, Vec<crate::store::Message>)> {
    if let Some(resume) = &opts.resume {
        let found = match resume {
            Resume::Latest => lair.store.list()?.into_iter().next(),
            Resume::ById(id) => {
                if let Some(exact) = lair.store.get(id)? {
                    Some(exact)
                } else {
                    lair.store.list()?.into_iter().find(|c| c.id.starts_with(id))
                }
            }
        };
        if let Some(conv) = found {
            let msgs = lair.store.messages(&conv.id)?;
            return Ok((Some(conv), msgs));
        }
    }
    Ok((None, Vec::new()))
}

fn spawn_event_reader(tx: mpsc::UnboundedSender<Event>, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match event::poll(Duration::from_millis(40)) {
                Ok(true) => match event::read() {
                    Ok(ev) => {
                        if tx.send(ev).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
                Ok(false) => {}
                Err(_) => break,
            }
        }
    })
}

fn spawn_workspace_scan(workspace: std::path::PathBuf, tx: mpsc::UnboundedSender<BgEvent>) {
    tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        walk_workspace(&workspace, &workspace, &mut files);
        files.sort();
        let _ = tx.send(BgEvent::WorkspaceFiles(files));
    });
}

fn walk_workspace(root: &Path, dir: &Path, out: &mut Vec<String>) {
    if out.len() >= MAX_WORKSPACE_FILES {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if out.len() >= MAX_WORKSPACE_FILES {
            return;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            if !matches!(name.as_str(), "target" | "node_modules" | "dist" | "build" | "__pycache__" | "vendor") {
                walk_workspace(root, &path, out);
            }
        } else if let Ok(rel) = path.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

fn spawn_peer_discovery(lair: Arc<Lair>, tx: mpsc::UnboundedSender<BgEvent>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            lair.peers.refresh(&lair.node_name(), &lair.config().peers).await;
            let _ = tx.send(BgEvent::PeersUpdated);
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    })
}

/// Re-reads memory and loaded models off the UI thread: both can block (driver calls, the engine's slot lock).
fn spawn_hw_refresh(lair: Arc<Lair>, tx: mpsc::UnboundedSender<BgEvent>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(HW_REFRESH).await;
            let l = lair.clone();
            let Ok((hw, loaded)) = tokio::task::spawn_blocking(move || (crate::hw::now(), l.models.ps())).await else {
                continue;
            };
            if tx.send(BgEvent::Hardware(hw, loaded)).is_err() {
                break;
            }
        }
    })
}

fn start_model_warmup(
    lair: &Arc<Lair>,
    app: &mut App,
    tx: &mpsc::UnboundedSender<BgEvent>,
) -> Option<tokio::task::JoinHandle<()>> {
    // Only pre-load concrete local models that aren't already in VRAM/RAM.
    let target = if app.model == AUTO {
        lair.models.resolve(Some(AUTO), false).ok().map(|r| r.id)
    } else {
        Some(app.model.clone())
    }?;
    let entry = app.models_cache.iter().find(|m| m.id == target)?;
    if entry.node.is_some() || entry.loaded {
        app.warm = WarmStatus::Ready;
        return None;
    }
    app.warm = WarmStatus::Loading(target.clone());
    let lair = lair.clone();
    let tx = tx.clone();
    Some(tokio::spawn(async move {
        let err = lair.models.load(&target).await.err().map(|e| format!("{e:#}"));
        let _ = tx.send(BgEvent::WarmDone { model: target, err });
    }))
}

fn handle_bg_event(bg: BgEvent, app: &mut App, lair: &Lair) {
    match bg {
        BgEvent::WarmDone { model, err } => {
            app.models_cache = lair.models.list();
            if let Some(m) = app.models_cache.iter().find(|m| m.id == app.model) {
                app.loaded_ctx = m.ctx.max(8192);
            }
            match err {
                None => {
                    app.warm = WarmStatus::Ready;
                    if app.model == model {
                        app.set_toast(format!("● {model} loaded"), OK);
                    }
                }
                Some(e) => {
                    app.warm = WarmStatus::Error(e);
                }
            }
            app.dirty = true;
        }
        BgEvent::WorkspaceFiles(files) => {
            app.workspace_files = files;
        }
        BgEvent::PeersUpdated => {
            app.models_cache = lair.models.list();
            app.peer_count = lair.peers.found().len();
            app.dirty = true;
        }
        BgEvent::ModelsRescanned => {
            app.models_cache = lair.models.list();
            app.set_toast("Models rescanned", ACCENT);
        }
        BgEvent::Best(ev) => best::handle(ev, app),
        BgEvent::TaskStarted(result) => tasks::started(result, app),
        BgEvent::Compacted(Ok(Some(done))) => app.compacted(done.covered, done.tokens),
        BgEvent::Compacted(Ok(None)) => app.set_toast("Nothing older than the latest turn to compact", WARN),
        BgEvent::Compacted(Err(e)) => app.push_block(state::Block::Error { message: format!("compact failed: {e}") }),
        BgEvent::Hardware(hw, loaded) => {
            let layers: Vec<_> = loaded.into_iter().map(|l| (l.id, l.gpu_layers, l.layers)).collect();
            let node = lair.node_name();
            // Redraw only when something on screen changes: free memory moves on every read.
            let changed = theme::mem_label(&hw) != theme::mem_label(&app.hw)
                || layers != app.loaded_layers
                || node != app.node_name
                || matches!(app.overlay, Some(Overlay::Status));
            app.hw = hw;
            app.loaded_layers = layers;
            app.node_name = node;
            app.dirty |= changed;
        }
        BgEvent::Shell { command, output } => {
            app.push_notice("!", output.trim_end().to_owned(), theme::SUBTEXT);
            // Saved as the user's words, so the model sees what ran next to the next question.
            if let Some(conv) = ensure_conv(app, lair) {
                let content = format!("I ran `{command}`:\n```\n{}\n```", output.trim_end());
                let message = crate::store::Message { role: "user".into(), content, ..Default::default() };
                if let Err(e) = lair.store.append(&conv, &message) {
                    app.set_toast(format!("Could not save the output: {e:#}"), DANGER);
                }
            }
        }
    }
}

fn process_turn_event(out: Out, app: &mut App, lair: &Arc<Lair>, turn_rx: &mut Option<mpsc::UnboundedReceiver<Out>>) {
    match app.apply_turn_event(out) {
        TurnEffect::None => {}
        TurnEffect::AutoApprove(id) => {
            let lair = lair.clone();
            tokio::spawn(async move { lair.approvals.answer_when_asked(&id, Decision::ALLOW).await });
        }
        TurnEffect::TurnFinished => {
            *turn_rx = None;
            app.models_cache = lair.models.list();
            app.warm = WarmStatus::Ready;
            let failed = matches!(app.blocks.last().map(|b| &b.block), Some(state::Block::Error { .. }));
            if app.mode == Mode::Plan && !failed {
                app.plan_ready = true;
                app.push_notice("◈", "plan ready — ctrl+g or /approve runs it in agent mode", ACCENT);
            }
        }
    }
}

fn handle_term_event(
    ev: Event,
    app: &mut App,
    lair: &Arc<Lair>,
    turn_rx: &mut Option<mpsc::UnboundedReceiver<Out>>,
    bg_tx: &mpsc::UnboundedSender<BgEvent>,
    warm_task: &mut Option<tokio::task::JoinHandle<()>>,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) {
    match ev {
        Event::Resize(_, _) => {
            app.dirty = true;
        }
        Event::Paste(text) => {
            if let Some(Overlay::Models { filter, selected }) = &mut app.overlay {
                filter.push_str(&text.replace(['\r', '\n'], ""));
                *selected = 0;
            } else if let Some(Overlay::History { filter, selected, .. }) = &mut app.overlay {
                filter.push_str(&text.replace(['\r', '\n'], ""));
                *selected = 0;
            } else if app.pending_approval.is_none() {
                app.input.insert_paste(&text);
                app.popup_selected = 0;
            }
            app.dirty = true;
        }
        Event::Mouse(m) => {
            let up = match m.kind {
                MouseEventKind::ScrollUp => true,
                MouseEventKind::ScrollDown => false,
                _ => return,
            };
            // The wheel moves what is on top.
            match app.overlay.as_mut().and_then(Overlay::scroll) {
                Some(scroll) => {
                    *scroll = if up { scroll.saturating_sub(3) } else { scroll.saturating_add(3) };
                    app.dirty = true;
                }
                None if up => app.scroll_up(3),
                None => app.scroll_down(3),
            }
        }
        Event::Key(key) => {
            // Ignore key release events on terminals with enhanced keyboard reporting.
            if key.kind == KeyEventKind::Release {
                return;
            }
            handle_key(key, app, lair, turn_rx, bg_tx, warm_task, terminal);
        }
        _ => {}
    }
}

fn handle_key(
    key: KeyEvent,
    app: &mut App,
    lair: &Arc<Lair>,
    turn_rx: &mut Option<mpsc::UnboundedReceiver<Out>>,
    bg_tx: &mpsc::UnboundedSender<BgEvent>,
    warm_task: &mut Option<tokio::task::JoinHandle<()>>,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);

    // 1. Modal overlays capture keystrokes first.
    if app.overlay.is_some() {
        handle_overlay_key(key, app, lair, bg_tx, warm_task);
        return;
    }

    // 2. Inline tool approval bar captures decision keys while still letting the user scroll!
    if let Some(pending) = app.pending_approval.clone() {
        match key.code {
            KeyCode::PageUp => {
                app.scroll_up(app.last_viewport_h.saturating_sub(2).max(4));
                return;
            }
            KeyCode::PageDown => {
                app.scroll_down(app.last_viewport_h.saturating_sub(2).max(4));
                return;
            }
            KeyCode::Char('c') if ctrl => {
                lair.approvals.answer(&pending.id, Decision { allow: false, always: false });
                *turn_rx = None;
                app.cancel_active_turn();
                return;
            }
            KeyCode::Up | KeyCode::BackTab => {
                app.approval_selected = (app.approval_selected + 2) % 3;
                app.dirty = true;
                return;
            }
            KeyCode::Down | KeyCode::Tab => {
                app.approval_selected = (app.approval_selected + 1) % 3;
                app.dirty = true;
                return;
            }
            _ => {}
        }
        let choice = match key.code {
            KeyCode::Enter => app.approval_selected,
            KeyCode::Char('1' | 'y' | 'Y') => 0,
            KeyCode::Char('2' | 'a' | 'A') => 1,
            KeyCode::Char('3' | 'n' | 'N') | KeyCode::Esc => 2,
            _ => return,
        };
        let decision = Decision { allow: choice < 2, always: choice == 1 };
        lair.approvals.answer(&pending.id, decision);
        app.pending_approval = None;
        app.approval_selected = 0;
        app.dirty = true;
        if choice == 1 {
            app.set_toast(format!("Allowed {} for this chat", pending.name), ACCENT);
        }
        return;
    }

    // Reset double Ctrl+C exit arming on any other key.
    if !(ctrl && matches!(key.code, KeyCode::Char('c'))) {
        app.ctrl_c_armed = None;
    }

    // 3. Global shortcuts
    match (key.code, ctrl, alt, shift) {
        (KeyCode::BackTab, _, _, _) => {
            app.mode = app.mode.cycle();
            let (icon, label, color) = app.mode.label();
            app.set_toast(format!("{icon} {label}"), color);
            return;
        }
        (KeyCode::Char('g'), true, false, _) => {
            approve_plan(app, lair, turn_rx);
            return;
        }
        (KeyCode::Char('e') | KeyCode::Char('E'), false, true, _) => {
            app.effort = cycle_effort(app.effort);
            let (dot, name, color) = theme::effort_badge(app.effort);
            app.set_toast(format!("{dot} effort: {name}"), color);
            return;
        }
        (KeyCode::Char('p'), true, false, _) => {
            app.models_cache = lair.models.list();
            app.overlay = Some(Overlay::Models { filter: String::new(), selected: 0 });
            app.dirty = true;
            return;
        }
        (KeyCode::Char('r'), true, false, _) => {
            let items = lair.store.list().unwrap_or_default();
            app.overlay = Some(Overlay::History { filter: String::new(), selected: 0, items });
            app.dirty = true;
            return;
        }
        (KeyCode::Char('t'), true, false, _) => {
            app.expand_thinking = !app.expand_thinking;
            app.set_toast(
                if app.expand_thinking {
                    "Expanded thinking & tool outputs"
                } else {
                    "Collapsed thinking & tool outputs"
                },
                ACCENT_SOFT,
            );
            return;
        }
        (KeyCode::Char('o'), true, false, _) => {
            if !app.toggle_last_expanded() {
                app.set_toast("No tool output to expand yet", WARN);
            }
            return;
        }
        (KeyCode::Char('?'), false, false, _) if app.input.is_empty() => {
            app.overlay = Some(Overlay::Help { scroll: 0 });
            app.dirty = true;
            return;
        }
        (KeyCode::Char('y'), true, false, _) => {
            copy_last_reply(app, terminal);
            return;
        }
        (KeyCode::Char('n'), true, false, _) => {
            start_new_conversation(app, lair, turn_rx);
            return;
        }
        (KeyCode::Char('l'), true, false, _) => {
            app.force_full_redraw = true;
            return;
        }
        (KeyCode::F(1), _, _, _) => {
            app.overlay = Some(Overlay::Help { scroll: 0 });
            app.dirty = true;
            return;
        }
        (KeyCode::Char('c'), true, false, _) => {
            if app.is_busy() {
                *turn_rx = None;
                app.cancel_active_turn();
            } else if !app.input.is_empty() {
                app.input.clear();
                app.dirty = true;
            } else if app.ctrl_c_armed.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                app.should_quit = true;
            } else {
                app.ctrl_c_armed = Some(Instant::now());
                app.set_toast("Press Ctrl+C again or Ctrl+D to exit", WARN);
            }
            return;
        }
        (KeyCode::Char('d'), true, false, _) => {
            if app.input.is_empty() {
                app.should_quit = true;
            } else {
                app.input.delete();
                app.dirty = true;
            }
            return;
        }
        (KeyCode::Esc, _, _, _) => {
            if app.is_busy() {
                *turn_rx = None;
                app.cancel_active_turn();
            } else if app.input.slash_query().is_some() || app.input.mention_query().is_some() {
                app.input.clear();
                app.dirty = true;
            }
            return;
        }
        (KeyCode::PageUp, _, _, _) => {
            app.scroll_up(app.last_viewport_h.saturating_sub(2).max(4));
            return;
        }
        (KeyCode::PageDown, _, _, _) => {
            app.scroll_down(app.last_viewport_h.saturating_sub(2).max(4));
            return;
        }
        (KeyCode::End, true, _, _) => {
            app.scroll_to_bottom();
            return;
        }
        (KeyCode::End, false, false, false) if app.input.is_empty() && !app.auto_follow => {
            app.scroll_to_bottom();
            return;
        }
        _ => {}
    }

    // 4. Autocomplete navigation for `/` commands and `@` workspace files
    if let Some(q) = app.input.slash_query().map(str::to_owned) {
        let matches = filter_commands(&q);
        if !matches.is_empty() {
            match key.code {
                KeyCode::Up => {
                    app.popup_selected = app.popup_selected.checked_sub(1).unwrap_or(matches.len() - 1);
                    app.dirty = true;
                    return;
                }
                KeyCode::Down => {
                    app.popup_selected = (app.popup_selected + 1) % matches.len();
                    app.dirty = true;
                    return;
                }
                KeyCode::Tab => {
                    let cmd = matches[app.popup_selected.min(matches.len() - 1)];
                    let suffix = if cmd.args.is_empty() { "" } else { " " };
                    app.input.set(format!("/{}{suffix}", cmd.name));
                    app.popup_selected = 0;
                    app.dirty = true;
                    return;
                }
                KeyCode::Enter if !shift && !alt => {
                    let cmd = matches[app.popup_selected.min(matches.len() - 1)];
                    let exact = matches.iter().any(|c| c.name == q || c.aliases.contains(&q.as_str()));
                    let line = if exact {
                        app.input.submit()
                    } else {
                        app.input.clear();
                        format!("/{}", cmd.name)
                    };
                    app.popup_selected = 0;
                    execute_slash(&line, app, lair, turn_rx, bg_tx, warm_task, terminal);
                    return;
                }
                _ => {}
            }
        }
    } else if let Some((at_start, q)) = app.input.mention_query().map(|(s, q)| (s, q.to_owned())) {
        let matches = filter_files(&app.workspace_files, &q);
        if !matches.is_empty() {
            match key.code {
                KeyCode::Up => {
                    app.popup_selected = app.popup_selected.checked_sub(1).unwrap_or(matches.len() - 1);
                    app.dirty = true;
                    return;
                }
                KeyCode::Down => {
                    app.popup_selected = (app.popup_selected + 1) % matches.len();
                    app.dirty = true;
                    return;
                }
                KeyCode::Tab | KeyCode::Enter if !shift && !alt => {
                    let chosen = matches[app.popup_selected.min(matches.len() - 1)].to_owned();
                    app.input.replace_before_cursor(at_start, &format!("{chosen} "));
                    app.popup_selected = 0;
                    app.dirty = true;
                    return;
                }
                _ => {}
            }
        }
    }

    // 5. Standard multi-line composer editing & submit
    match (key.code, ctrl, alt, shift) {
        (KeyCode::Enter, false, false, false) => {
            // Read before the pastes expand: only what the user typed is a shortcut.
            let shortcut = app.input.shortcut();
            let text = app.input.submit();
            let trimmed = text.trim();
            if trimmed.is_empty() {
                app.dirty = true;
                return;
            }
            match shortcut {
                Some(Shortcut::Command) => execute_slash(trimmed, app, lair, turn_rx, bg_tx, warm_task, terminal),
                Some(Shortcut::Shell) => run_shell(trimmed[1..].trim().to_owned(), app, lair, bg_tx),
                Some(Shortcut::Note) => match crate::commands::remember(&lair.workspace, trimmed[1..].trim()) {
                    Ok(path) => app.push_notice("#", format!("added to {}", theme::shorten_home(&path)), OK),
                    Err(e) => app.set_toast(format!("Could not write the instructions file: {e}"), DANGER),
                },
                None => submit_prompt(trimmed.to_owned(), app, lair, turn_rx),
            }
        }
        (KeyCode::Enter, _, true, _) | (KeyCode::Enter, _, _, true) | (KeyCode::Char('j'), true, false, _) => {
            app.input.insert_char('\n');
            app.dirty = true;
        }
        (KeyCode::Backspace, false, true, _) | (KeyCode::Char('w'), true, false, _) => {
            app.input.delete_word_back();
            app.popup_selected = 0;
            app.dirty = true;
        }
        (KeyCode::Backspace, _, _, _) => {
            app.input.backspace();
            app.popup_selected = 0;
            app.dirty = true;
        }
        (KeyCode::Delete, _, _, _) => {
            app.input.delete();
            app.dirty = true;
        }
        (KeyCode::Char('a'), true, false, _) | (KeyCode::Home, false, false, _) => {
            app.input.move_line_start();
            app.dirty = true;
        }
        (KeyCode::Char('e'), true, false, _) | (KeyCode::End, false, false, _) => {
            app.input.move_line_end();
            app.dirty = true;
        }
        (KeyCode::Char('u'), true, false, _) => {
            app.input.kill_to_start();
            app.dirty = true;
        }
        (KeyCode::Char('k'), true, false, _) => {
            app.input.kill_to_end();
            app.dirty = true;
        }
        (KeyCode::Left, true, _, _) | (KeyCode::Left, _, true, _) => {
            app.input.move_word_left();
            app.dirty = true;
        }
        (KeyCode::Right, true, _, _) | (KeyCode::Right, _, true, _) => {
            app.input.move_word_right();
            app.dirty = true;
        }
        (KeyCode::Left, _, _, _) => {
            app.input.move_left();
            app.dirty = true;
        }
        (KeyCode::Right, _, _, _) => {
            app.input.move_right();
            app.dirty = true;
        }
        (KeyCode::Up, _, _, _) => {
            if !app.input.move_up() {
                app.input.history_prev();
            }
            app.dirty = true;
        }
        (KeyCode::Down, _, _, _) => {
            if !app.input.move_down() {
                app.input.history_next();
            }
            app.dirty = true;
        }
        (KeyCode::Char(c), false, false, _) => {
            app.input.insert_char(c);
            app.popup_selected = 0;
            app.dirty = true;
        }
        _ => {}
    }
}

fn handle_overlay_key(
    key: KeyEvent,
    app: &mut App,
    lair: &Arc<Lair>,
    bg_tx: &mpsc::UnboundedSender<BgEvent>,
    warm_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if matches!(key.code, KeyCode::Esc) || (ctrl && matches!(key.code, KeyCode::Char('c'))) {
        app.overlay = None;
        app.dirty = true;
        return;
    }

    match app.overlay.clone() {
        Some(Overlay::Status) => {
            if matches!(key.code, KeyCode::Enter | KeyCode::Char('q')) {
                app.overlay = None;
                app.dirty = true;
            }
        }
        Some(Overlay::Help { .. } | Overlay::Prompt { .. }) => {
            let page = app.last_viewport_h.max(1);
            let Some(scroll) = app.overlay.as_mut().and_then(Overlay::scroll) else { return };
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => *scroll = scroll.saturating_add(1),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(page),
                KeyCode::PageDown | KeyCode::Char(' ') => *scroll = scroll.saturating_add(page),
                KeyCode::Home => *scroll = 0,
                KeyCode::End => *scroll = usize::MAX,
                KeyCode::Enter | KeyCode::Char('q') => app.overlay = None,
                _ => return,
            }
            app.dirty = true;
        }
        Some(Overlay::Models { mut filter, mut selected }) => {
            let rows = app.filtered_models(&filter);
            match key.code {
                KeyCode::Up => {
                    if !rows.is_empty() {
                        selected = selected.checked_sub(1).unwrap_or(rows.len() - 1);
                    }
                    app.overlay = Some(Overlay::Models { filter, selected });
                }
                KeyCode::Down => {
                    if !rows.is_empty() {
                        selected = (selected + 1) % rows.len();
                    }
                    app.overlay = Some(Overlay::Models { filter, selected });
                }
                KeyCode::Enter => {
                    if let Some(chosen) = rows.get(selected.min(rows.len().saturating_sub(1))) {
                        switch_model(chosen.id.clone(), app, lair, bg_tx, warm_task);
                    }
                    app.overlay = None;
                }
                KeyCode::Char('u') if filter.is_empty() => {
                    if let Some(chosen) = rows.get(selected.min(rows.len().saturating_sub(1)))
                        && !chosen.is_auto
                        && lair.models.unload(&chosen.id)
                    {
                        app.models_cache = lair.models.list();
                        app.set_toast(format!("Unloaded {}", chosen.id), WARN);
                    }
                    app.overlay = Some(Overlay::Models { filter, selected });
                }
                KeyCode::Char('r') if filter.is_empty() => {
                    let l = lair.clone();
                    let tx = bg_tx.clone();
                    tokio::spawn(async move {
                        l.models.refresh().await;
                        let _ = tx.send(BgEvent::ModelsRescanned);
                    });
                    app.set_toast("Rescanning models…", ACCENT);
                    app.overlay = Some(Overlay::Models { filter, selected });
                }
                KeyCode::Backspace => {
                    filter.pop();
                    selected = 0;
                    app.overlay = Some(Overlay::Models { filter, selected });
                }
                KeyCode::Char(c) if !ctrl => {
                    filter.push(c);
                    selected = 0;
                    app.overlay = Some(Overlay::Models { filter, selected });
                }
                _ => {}
            }
            app.dirty = true;
        }
        Some(Overlay::History { mut filter, mut selected, mut items }) => {
            let q = filter.trim().to_ascii_lowercase();
            let filtered: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, c)| q.is_empty() || c.title.to_ascii_lowercase().contains(&q) || c.id.contains(&q))
                .map(|(i, _)| i)
                .collect();
            match key.code {
                KeyCode::Up => {
                    if !filtered.is_empty() {
                        selected = selected.checked_sub(1).unwrap_or(filtered.len() - 1);
                    }
                    app.overlay = Some(Overlay::History { filter, selected, items });
                }
                KeyCode::Down => {
                    if !filtered.is_empty() {
                        selected = (selected + 1) % filtered.len();
                    }
                    app.overlay = Some(Overlay::History { filter, selected, items });
                }
                KeyCode::Enter => {
                    if let Some(&idx) = filtered.get(selected.min(filtered.len().saturating_sub(1))) {
                        let chosen = &items[idx];
                        if let Ok(msgs) = lair.store.messages(&chosen.id) {
                            app.conv_id = Some(chosen.id.clone());
                            app.conv_title = chosen.title.clone();
                            if let Some(m) = &chosen.model {
                                app.model = m.clone();
                            }
                            if let Some(e) = chosen.effort {
                                app.effort = e;
                            }
                            app.hydrate_messages(&msgs);
                            app.set_toast(
                                format!("Resumed {}", if chosen.title.is_empty() { &chosen.id } else { &chosen.title }),
                                ACCENT_SOFT,
                            );
                        }
                    }
                    app.overlay = None;
                }
                KeyCode::Char('d') if filter.is_empty() => {
                    if let Some(&idx) = filtered.get(selected.min(filtered.len().saturating_sub(1))) {
                        let target_id = items[idx].id.clone();
                        if app.conv_id.as_deref() == Some(target_id.as_str()) {
                            app.set_toast("Cannot delete the currently open conversation", WARN);
                        } else if lair.store.delete(&target_id).unwrap_or(false) {
                            items.remove(idx);
                            selected = selected.min(items.len().saturating_sub(1));
                            app.set_toast("Deleted conversation", DANGER);
                        }
                    }
                    app.overlay = Some(Overlay::History { filter, selected, items });
                }
                KeyCode::Backspace => {
                    filter.pop();
                    selected = 0;
                    app.overlay = Some(Overlay::History { filter, selected, items });
                }
                KeyCode::Char(c) if !ctrl => {
                    filter.push(c);
                    selected = 0;
                    app.overlay = Some(Overlay::History { filter, selected, items });
                }
                _ => {}
            }
            app.dirty = true;
        }
        None => {}
    }
}

/// What the model reads when the user approves its plan: the plan itself is the turn before.
const APPROVED: &str = "The plan is approved. Carry it out now, step by step, marking each step done with update_plan.";

/// Switches to agent mode and runs the plan the last plan-mode turn made.
fn approve_plan(app: &mut App, lair: &Arc<Lair>, turn_rx: &mut Option<mpsc::UnboundedReceiver<Out>>) {
    if !app.plan_ready || app.is_busy() {
        return app.set_toast("No plan to approve: ask for one in plan mode (shift+tab)", WARN);
    }
    app.plan_ready = false;
    app.mode = Mode::Agent;
    let (icon, label, color) = app.mode.label();
    app.set_toast(format!("{icon} plan approved · {label}"), color);
    submit_prompt(APPROVED.into(), app, lair, turn_rx);
}

fn submit_prompt(prompt: String, app: &mut App, lair: &Arc<Lair>, turn_rx: &mut Option<mpsc::UnboundedReceiver<Out>>) {
    if app.is_busy() {
        app.set_toast("Wait for the current reply or press Esc to stop it", WARN);
        return;
    }
    let Some(conv_id) = ensure_conv(app, lair) else { return };
    app.plan_ready = false;
    app.begin_turn(prompt.clone());
    let (tx, rx) = mpsc::unbounded_channel();
    *turn_rx = Some(rx);
    let input = turn::Input {
        content: prompt,
        refs: Vec::new(),
        model: Some(app.model.clone()),
        effort: Some(app.effort),
        agent: Some(app.mode.uses_agent()),
        attachments: Vec::new(),
        system: app.system.clone(),
        plan: app.mode == Mode::Plan,
        workspace: None,
    };
    tokio::spawn(turn::run(lair.clone(), conv_id, input, tx));
}

/// The open conversation, created on first use.
fn ensure_conv(app: &mut App, lair: &Lair) -> Option<String> {
    if let Some(id) = &app.conv_id {
        return Some(id.clone());
    }
    let settings = Settings {
        model: Some(app.model.clone()),
        effort: Some(app.effort),
        agent: Some(app.mode.uses_agent()),
        ..Default::default()
    };
    match lair.store.create(settings) {
        Ok(c) => {
            app.conv_id = Some(c.id.clone());
            Some(c.id)
        }
        Err(e) => {
            app.push_block(state::Block::Error { message: format!("could not create conversation: {e:#}") });
            None
        }
    }
}

/// `!command`: runs it in the workspace like the user's own terminal would, outside the agent.
fn run_shell(command: String, app: &mut App, lair: &Arc<Lair>, bg_tx: &mpsc::UnboundedSender<BgEvent>) {
    app.push_notice("!", format!("$ {command}"), MUTED);
    let (ws, tx) = (lair.workspace.clone(), bg_tx.clone());
    tokio::spawn(async move {
        let ran = tools::run_command_with(&ws, &command, crate::agent::sandbox::SandboxMode::Off).await;
        let output = ran.map(tools::shorten).unwrap_or_else(|e| format!("{e:#}"));
        let _ = tx.send(BgEvent::Shell { command, output });
    });
}

fn switch_model(
    target: String,
    app: &mut App,
    lair: &Arc<Lair>,
    bg_tx: &mpsc::UnboundedSender<BgEvent>,
    warm_task: &mut Option<tokio::task::JoinHandle<()>>,
) {
    if let Some(t) = warm_task.take() {
        t.abort();
    }
    app.model = target.clone();
    app.loaded_ctx = app.models_cache.iter().find(|m| m.id == target).map_or(8192, |m| m.ctx.max(8192));
    if let Some(id) = &app.conv_id {
        let _ = lair.store.update(id, Settings { model: Some(target.clone()), ..Default::default() });
    }
    *warm_task = start_model_warmup(lair, app, bg_tx);
    app.set_toast(format!("Model → {target}"), ACCENT);
}

fn start_new_conversation(app: &mut App, _lair: &Arc<Lair>, turn_rx: &mut Option<mpsc::UnboundedReceiver<Out>>) {
    *turn_rx = None;
    app.active_turn = None;
    app.pending_approval = None;
    app.plan_ready = false;
    app.conv_id = None;
    app.conv_title.clear();
    app.blocks.clear();
    app.last_tokens = 0;
    app.scroll = 0;
    app.auto_follow = true;
    app.set_toast("Started a new conversation", ACCENT);
}

fn copy_last_reply(app: &mut App, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) {
    let Some(reply) = app.last_assistant_reply().map(str::to_owned) else {
        app.set_toast("No assistant reply to copy yet", WARN);
        return;
    };
    let seq = osc52_sequence(&reply);
    let _ = terminal.backend_mut().write_all(seq.as_bytes());
    let _ = terminal.backend_mut().flush();
    app.set_toast(format!("Copied reply ({} chars) to clipboard", reply.chars().count()), OK);
}

fn cycle_effort(e: Reasoning) -> Reasoning {
    match e {
        Reasoning::Off => Reasoning::Light,
        Reasoning::Light => Reasoning::Medium,
        Reasoning::Medium => Reasoning::Deep,
        Reasoning::Deep => Reasoning::Off,
    }
}

fn execute_slash(
    line: &str,
    app: &mut App,
    lair: &Arc<Lair>,
    turn_rx: &mut Option<mpsc::UnboundedReceiver<Out>>,
    bg_tx: &mpsc::UnboundedSender<BgEvent>,
    warm_task: &mut Option<tokio::task::JoinHandle<()>>,
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
) {
    let body = line.trim().trim_start_matches('/');
    let mut parts = body.splitn(2, char::is_whitespace);
    let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
    let arg = parts.next().map(str::trim).unwrap_or("");

    match cmd.as_str() {
        "exit" | "quit" | "q" => {
            app.should_quit = true;
        }
        "new" | "clear" | "reset" => {
            start_new_conversation(app, lair, turn_rx);
        }
        "model" | "m" => {
            app.models_cache = lair.models.list();
            if arg.is_empty() {
                app.overlay = Some(Overlay::Models { filter: String::new(), selected: 0 });
                app.dirty = true;
            } else if arg.eq_ignore_ascii_case(AUTO) {
                switch_model(AUTO.to_owned(), app, lair, bg_tx, warm_task);
            } else {
                let low = arg.to_ascii_lowercase();
                let found = app
                    .models_cache
                    .iter()
                    .filter(|m| m.chats())
                    .find(|m| m.id == arg)
                    .or_else(|| app.models_cache.iter().filter(|m| m.chats()).find(|m| m.id.contains(arg)))
                    .or_else(|| {
                        app.models_cache.iter().filter(|m| m.chats()).find(|m| m.id.to_ascii_lowercase().contains(&low))
                    })
                    .map(|m| m.id.clone());
                match found {
                    Some(id) => switch_model(id, app, lair, bg_tx, warm_task),
                    None => app.set_toast(format!("No chat model matching {arg:?} — use /model to browse"), DANGER),
                }
            }
        }
        "effort" | "reasoning" => {
            if arg.is_empty() {
                app.effort = cycle_effort(app.effort);
            } else {
                match arg.parse::<Reasoning>() {
                    Ok(r) => app.effort = r,
                    Err(_) => {
                        app.set_toast("Usage: /effort none | low | medium | high", WARN);
                        return;
                    }
                }
            }
            if let Some(id) = &app.conv_id {
                let _ = lair.store.update(id, Settings { effort: Some(app.effort), ..Default::default() });
            }
            let (dot, name, color) = theme::effort_badge(app.effort);
            app.set_toast(format!("{dot} effort: {name}"), color);
        }
        "mode" => {
            if arg.is_empty() {
                app.mode = app.mode.cycle();
            } else if let Some(m) = Mode::parse(arg) {
                app.mode = m;
            } else {
                app.set_toast("Usage: /mode plan | agent | auto | chat", WARN);
                return;
            }
            let (icon, label, color) = app.mode.label();
            app.set_toast(format!("{icon} {label}"), color);
        }
        "approve" => approve_plan(app, lair, turn_rx),
        "resume" | "history" => {
            let items = lair.store.list().unwrap_or_default();
            app.overlay = Some(Overlay::History { filter: arg.to_owned(), selected: 0, items });
            app.dirty = true;
        }
        "think" => {
            app.expand_thinking = !app.expand_thinking;
            app.set_toast(
                if app.expand_thinking {
                    "Expanded thinking & tool outputs"
                } else {
                    "Collapsed thinking & tool outputs"
                },
                ACCENT_SOFT,
            );
        }
        "copy" => {
            copy_last_reply(app, terminal);
        }
        "tools" => {
            let cfg = lair.config();
            let names: Vec<&str> = tools::SPECS.iter().filter(|s| s.ready(&cfg).is_ok()).map(|s| s.name).collect();
            app.push_notice(
                "⚙",
                format!("{} workspace tools ({}) · sandbox: {}", names.len(), names.join(", "), app.sandbox_summary),
                ACCENT,
            );
        }
        "skills" => {
            let list = lair.skills.read().unwrap().list().to_vec();
            if list.is_empty() {
                app.push_notice("✦", "no skills installed", ACCENT_SOFT);
            } else {
                let summary: Vec<String> = list.iter().map(|s| format!("{} [{}]", s.name, s.when.join(", "))).collect();
                app.push_notice("✦", format!("skills: {}", summary.join(" · ")), ACCENT_SOFT);
            }
        }
        "status" | "hw" => {
            app.hw = crate::hw::now();
            app.models_cache = lair.models.list();
            app.overlay = Some(Overlay::Status);
            app.dirty = true;
        }
        "help" | "?" => {
            app.overlay = Some(Overlay::Help { scroll: 0 });
            app.dirty = true;
        }
        "verify" => {
            let change = match arg {
                "" => None,
                "off" => Some(serde_json::Value::Null),
                command => Some(command.into()),
            };
            if let Some(v) = change
                && let Err(e) = lair.save(serde_json::json!({ "verify": v }))
            {
                app.set_toast(format!("Could not save: {e:#}"), DANGER);
                return;
            }
            // Read back: a --verify flag outranks what is saved.
            match lair.config().verify {
                Some(command) => app.set_toast(format!("✓ verify: {command}"), OK),
                None => app.set_toast("verify is off — /verify <command> turns it on", WARN),
            }
        }
        "escalate" | "bigger" => {
            if app.is_busy() {
                app.set_toast("Wait for the current reply or press Esc to stop it", WARN);
                return;
            }
            app.models_cache = lair.models.list();
            let Some(target) = app.bigger_model().map(|m| m.id.clone()) else {
                app.set_toast(format!("No chat model bigger than {}", app.model), WARN);
                return;
            };
            let last = app.blocks.iter().rev().find_map(|b| match &b.block {
                state::Block::User { content } => Some(content.clone()),
                _ => None,
            });
            switch_model(target, app, lair, bg_tx, warm_task);
            if let Some(prompt) = last {
                submit_prompt(prompt, app, lair, turn_rx);
            }
        }
        "best" => best::command(arg, app, lair, bg_tx),
        "task" | "tasks" => tasks::command(arg, app, lair, bg_tx),
        "cost" => {
            let s = crate::cost::summary();
            if s.models.is_empty() {
                app.push_notice("$", "no tokens yet this session", MUTED);
            }
            for u in &s.models {
                let usd = u.usd.map_or("no price".to_owned(), |d| format!("${d:.4}"));
                let how = if u.cloud { usd } else { format!("≈ {usd} on {}", s.reference) };
                app.push_notice("$", format!("{} · {} in · {} out · {how}", u.id, u.input, u.output), ACCENT);
            }
            let line = crate::cost::line(&s);
            if !line.is_empty() {
                app.push_notice("$", format!("session: {line}"), ACCENT);
            }
        }
        "offline" => {
            let on = match arg {
                "" => !crate::egress::offline(),
                "on" => true,
                "off" => false,
                _ => {
                    app.set_toast("Usage: /offline [on|off]", WARN);
                    return;
                }
            };
            if let Err(e) = lair.save(serde_json::json!({ "offline": on })) {
                app.set_toast(format!("Could not save: {e:#}"), DANGER);
                return;
            }
            // Read back: --offline outranks what is saved.
            if crate::egress::offline() {
                app.set_toast("✈ airplane mode: nothing leaves this machine", WARN);
            } else {
                app.set_toast("airplane mode off", OK);
            }
        }
        "privacy" => {
            let egress = crate::egress::breakdown(&crate::egress::tally(), &crate::egress::hosts());
            app.push_notice("⛨", format!("egress: {egress}"), ACCENT);
            if crate::egress::offline() {
                app.push_notice("✈", crate::egress::OFFLINE_GAPS, WARN);
            }
            app.push_notice("⛨", format!("sandbox: {}", app.sandbox_summary), ACCENT);
            let Some(path) = crate::audit::path() else { return };
            let recent = crate::audit::recent(path, 10).unwrap_or_default();
            let none = if recent.is_empty() { " (no agent actions yet)" } else { "" };
            app.push_notice("⛨", format!("audit log: {}{none}", path.display()), ACCENT);
            let now = crate::audit::now();
            for e in recent {
                app.push_notice("·", e.line(now), theme::SUBTEXT);
            }
        }
        "machine" => {
            app.models_cache = lair.models.list();
            app.node_name = lair.node_name();
            let peers: Vec<String> = lair.peers.found().into_iter().map(|p| p.name).collect();
            if arg.is_empty() {
                let here = std::iter::once((app.node_name.clone(), None));
                for (name, node) in here.chain(peers.iter().map(|p| (p.clone(), Some(p.as_str())))) {
                    let model = match state::machine_model(&app.models_cache, node) {
                        Some(m) => format!("{}{}", m.id, if m.loaded { " · loaded" } else { "" }),
                        None => "no chat models".to_owned(),
                    };
                    let (icon, place) = if node.is_none() { ("◆", " (here)") } else { ("⇄", "") };
                    app.push_notice(icon, format!("{name}{place} · {model}"), ACCENT);
                }
                app.push_notice("·", "/machine <name> switches to its model", MUTED);
            } else {
                let node = if arg.eq_ignore_ascii_case(&app.node_name) {
                    Some(None)
                } else {
                    peers.iter().find(|p| p.eq_ignore_ascii_case(arg)).map(|p| Some(p.as_str()))
                };
                match node.map(|n| state::machine_model(&app.models_cache, n).map(|m| m.id.clone())) {
                    Some(Some(id)) => switch_model(id, app, lair, bg_tx, warm_task),
                    Some(None) => app.set_toast(format!("{arg} has no chat models"), WARN),
                    None => app.set_toast(format!("No machine {arg:?} online — /machine lists them"), DANGER),
                }
            }
        }
        "undo" => {
            let Ok(n) = (if arg.is_empty() { Ok(1) } else { arg.parse::<usize>() }) else {
                app.set_toast("Usage: /undo [N]", WARN);
                return;
            };
            // The agent may be about to touch the same files.
            if app.is_busy() {
                app.set_toast("Wait for the current reply or press Esc to stop it", WARN);
                return;
            }
            let conv = app.conv_id.clone().unwrap_or_default();
            let mut undone = 0;
            while undone < n {
                match lair.checkpoints.undo(&conv) {
                    Ok(Some(c)) => {
                        let how = if c.before.is_some() { "restored" } else { "removed" };
                        app.push_notice(
                            "↶",
                            format!("{how} {} (undid {})", theme::shorten_home(&c.path), c.tool),
                            ACCENT,
                        );
                        undone += 1;
                    }
                    Ok(None) => break,
                    Err(e) => {
                        app.push_block(state::Block::Error { message: format!("undo failed: {e:#}") });
                        break;
                    }
                }
            }
            if undone == 0 {
                app.set_toast("Nothing to undo in this conversation", WARN);
            }
        }
        "timeline" | "checkpoints" => {
            let list = lair.checkpoints.list(app.conv_id.as_deref().unwrap_or_default());
            for c in &list {
                let delta = c.lines_delta();
                let ago = theme::format_duration(c.time.elapsed());
                let path = theme::shorten_home(&c.path);
                app.push_notice(
                    "◷",
                    format!("{ago} ago · {} · {path} · {delta:+} lines vs before", c.tool),
                    theme::SUBTEXT,
                );
            }
            let head = if list.is_empty() {
                "no file edits to undo in this conversation"
            } else {
                "/undo [N] reverts newest first"
            };
            app.push_notice("◷", format!("{head} · run_command effects can't be undone"), WARN);
        }
        "prompt" => {
            app.overlay = Some(Overlay::Prompt { scroll: 0 });
            app.dirty = true;
        }
        "compact" => {
            if app.is_busy() {
                app.set_toast("Wait for the current reply or press Esc to stop it", WARN);
                return;
            }
            let Some(conv) = app.conv_id.clone() else {
                app.set_toast("Nothing to compact yet", WARN);
                return;
            };
            let (l, tx, named, focus) = (lair.clone(), bg_tx.clone(), app.model.clone(), arg.to_owned());
            tokio::spawn(async move {
                let done = async {
                    let model = crate::compact::model_for(&l, Some(&named))?;
                    crate::compact::compact(&l, &conv, &model, Some(&focus), 0).await
                };
                let _ = tx.send(BgEvent::Compacted(done.await.map_err(|e| format!("{e:#}"))));
            });
            app.set_toast("Compacting older turns…", ACCENT);
        }
        other if state::CUSTOM.get().is_some_and(|c| c.iter().any(|c| c.name == other)) => {
            submit_prompt(line.trim().to_owned(), app, lair, turn_rx);
        }
        other => {
            app.set_toast(format!("Unknown command /{other} — type /help"), DANGER);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_cycles_through_every_level() {
        let order = [Reasoning::Off, Reasoning::Light, Reasoning::Medium, Reasoning::Deep, Reasoning::Off];
        assert!(order.windows(2).all(|w| cycle_effort(w[0]) == w[1]));
    }

    /// What a paste and Enter do, through the same event handler the terminal feeds.
    #[tokio::test]
    async fn a_pasted_document_goes_to_the_model_and_a_typed_note_to_the_instructions() {
        let lair = crate::server::tests::state(None).lair.clone();
        let mut app = ui::tests::sample_app();
        app.conv_id = None;
        let (bg_tx, _bg_rx) = mpsc::unbounded_channel();
        let (mut turn_rx, mut warm) = (None, None);
        // A fixed viewport: the size of the test runner's terminal, if it has one, doesn't matter.
        let options = ratatui::TerminalOptions { viewport: ratatui::Viewport::Fixed(Default::default()) };
        let mut term = Terminal::with_options(CrosstermBackend::new(io::stdout()), options).unwrap();
        let mut send = |app: &mut App, ev: Event| {
            handle_term_event(ev, app, &lair, &mut turn_rx, &bg_tx, &mut warm, &mut term);
            turn_rx.is_some()
        };
        let enter = || Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let note = lair.workspace.join("AGENTS.md");

        let pasted = "# Login bug\n\nUsers cannot log in.\n\n- step 1\n- step 2\nPlease fix it.";
        send(&mut app, Event::Paste(pasted.into()));
        assert!(send(&mut app, enter()), "a turn started");
        let asked = app.blocks.iter().any(|b| matches!(&b.block, state::Block::User { content } if content == pasted));
        assert!(asked && !note.exists(), "the model was asked, and no file was written");
        app.cancel_active_turn();

        for c in "# use pnpm".chars() {
            send(&mut app, Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
        }
        send(&mut app, enter());
        assert!(std::fs::read_to_string(&note).unwrap().contains("use pnpm"));
    }
}
