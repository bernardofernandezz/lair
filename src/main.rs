mod acp;
mod agent;
mod assets;
mod attach;
mod audit;
mod bench;
mod chat;
mod checkpoint;
mod cloud;
mod commands;
mod compact;
mod config;
mod cost;
mod desktop;
mod download;
mod egress;
mod engine;
mod exec;
mod fit;
mod generation;
mod gguf;
mod hooks;
mod hub;
mod hw;
mod import;
mod jail;
mod lair;
mod lan;
mod memory;
mod models;
mod net;
mod ollama_store;
mod peers;
mod project;
mod remote;
mod repomap;
mod review;
mod server;
mod skills;
mod speed;
mod sse;
mod store;
mod tasks;
mod tui;
mod turn;
mod update;
mod util;
mod voice;
mod worktree;

use std::io::IsTerminal;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

use assets::Assets;
use config::Config;
use download::cli;
use engine::{Engine, Tune};
use generation::{Params, Reasoning};
use lair::{Lair, Parts};
use peers::Peers;
use skills::Catalog;
use store::Store;

/// lair — run LLMs locally (GGUF via llama.cpp). Nothing leaves this machine.
///
/// With no command, lair opens the terminal chat when run in a terminal and the desktop app otherwise.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// Where models, conversations, skills and measurements are kept (default: ~/.local/share/lair, or
    /// %LOCALAPPDATA%\lair on Windows)
    #[arg(long, env = "LAIR_DATA", global = true)]
    data: Option<PathBuf>,
    /// Hugging Face token, for gated or private models
    #[arg(long, env = "HF_TOKEN", hide_env_values = true, global = true)]
    hf_token: Option<String>,
    /// Hugging Face mirror to use instead of https://huggingface.co (e.g. https://hf-mirror.com); the
    /// token goes to it alone
    #[arg(long, env = "HF_ENDPOINT", global = true, value_parser = hub::parse_endpoint)]
    hf_endpoint: Option<String>,
    /// Airplane mode: refuse every request off this machine (cloud models, web search, Hugging Face,
    /// updates); your own tailnet and LAN machines stay reachable
    #[arg(long, env = "LAIR_OFFLINE", global = true, value_parser = clap::builder::BoolishValueParser::new())]
    offline: bool,
}

#[derive(Subcommand)]
// Parsed once at startup; boxing `Serve`'s flags would only make the clap derive harder to read.
#[allow(clippy::large_enum_variant)]
enum Cmd {
    /// Interactive chat in the terminal: full-screen TUI with agent tools and saved chats (--plain for line mode)
    // `tui` stays as a hidden alias so scripts from before the merge keep working.
    #[command(visible_alias = "run", alias = "tui")]
    Chat {
        #[command(flatten)]
        tui: TuiArgs,
        /// Use plain line-by-line terminal output instead of the full-screen TUI
        #[arg(long)]
        plain: bool,
    },
    /// Be the agent of Zed, JetBrains and other editors: the Agent Client Protocol on stdin and stdout
    Acp {
        #[command(flatten)]
        tui: TuiArgs,
    },
    /// Review a branch or pull request: the agent reads the diff and the code around it (it only reads)
    /// and prints findings ranked by severity
    Review {
        /// Compare against this branch or commit (default: where this branch left the default branch).
        /// With --pr, the one name given is the model
        base: Option<String>,
        /// Review this GitHub pull request instead (needs the GitHub CLI, gh): `lair review --pr 42 [MODEL]`
        #[arg(long)]
        pr: Option<u64>,
        /// Print the findings as JSON
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        tui: TuiArgs,
    },
    /// Download a model: a Hugging Face repo (`Qwen/Qwen3-8B-GGUF`, `...:Q5_K_M`, or a name to search) or a .gguf URL
    Pull {
        /// `owner/repo`, `owner/repo:QUANT`, a repo name to search for, or the URL of a .gguf file
        model: String,
        #[command(flatten)]
        dir: ModelsDir,
        /// Download onto this node of the tailnet instead, through the running `lair serve`
        #[arg(long)]
        node: Option<String>,
        /// The `lair serve` that passes a --node download on
        #[arg(long, env = "LAIR_URL", default_value = "http://127.0.0.1:8080")]
        server: String,
    },
    /// Delete a model from the models folder
    #[command(visible_alias = "remove")]
    Rm {
        /// The model's name as `lair list` shows it, or any part of it that matches only one
        name: String,
        #[command(flatten)]
        dir: ModelsDir,
    },
    /// Measure how fast a model runs on this machine; lair uses it to estimate the speed of others
    Bench {
        /// Model to measure: any part of its name (default: the first one found)
        name: Option<String>,
        #[command(flatten)]
        model: ModelArgs,
        /// Measured generations per runtime (median is reported)
        #[arg(long, default_value_t = 1)]
        runs: usize,
        /// Max tokens generated per run
        #[arg(long, default_value_t = 96)]
        tokens: usize,
        /// Print the benchmark report as JSON
        #[arg(long)]
        json: bool,
        /// Also benchmark an Ollama server on the same prompt (default: http://127.0.0.1:11434)
        #[arg(long, num_args = 0..=1, default_missing_value = "http://127.0.0.1:11434", value_name = "URL")]
        compare_ollama: Option<String>,
        /// Model name to ask Ollama for when it differs from lair's model name
        #[arg(long, value_name = "MODEL")]
        ollama_model: Option<String>,
    },
    /// List the models in the models folder
    List {
        #[command(flatten)]
        dir: ModelsDir,
    },
    /// Headless HTTP API server for integrations (OpenAI-style under /v1, Ollama-style under /api,
    /// Anthropic-style under /v1/messages); it also serves the UI the desktop app shows.
    /// The UI is embedded at build time: run `bun install && bun run build` in web/ before `cargo build --release`.
    Serve {
        #[command(flatten)]
        serve: ServeArgs,
    },
    /// The desktop app: a native window (an app-mode browser window on Linux), starting lair first if it isn't running
    App {
        #[command(flatten)]
        serve: ServeArgs,
        /// A project folder to open in Code mode; started from a terminal inside a git checkout, that folder
        path: Option<PathBuf>,
    },
    /// Install, remove or check lair as a background user service
    Service {
        #[command(subcommand)]
        action: ServiceCmd,
    },
    /// Update lair to the latest release
    #[command(visible_alias = "self-update")]
    Update,
    /// Pair with another lair node on this network, so each can use the other's models: run it with no
    /// code on one node to show a code, then with that code and the node's name on the other
    Pair {
        /// The code the other node showed
        #[arg(requires = "node")]
        code: Option<String>,
        /// The node that showed it: its name, when started with --lan, or host:port
        node: Option<String>,
        /// Unpair this node instead: it can't use this one any more
        #[arg(long, value_name = "NODE", conflicts_with = "code")]
        forget: Option<String>,
        /// The running `lair serve` to pair
        #[arg(long, env = "LAIR_URL", default_value = "http://127.0.0.1:8080")]
        server: String,
    },
    /// Use what you set up for Claude Code or Codex: skills, slash commands, instructions, hooks and MCP
    /// servers. Lists what it would bring; --yes applies it
    Import {
        source: import::Source,
        /// Apply it, instead of only listing what would be imported
        #[arg(long, short)]
        yes: bool,
    },
    /// List the hooks that run in this folder (Claude Code's format, from <data>/hooks.json and imports)
    Hooks {
        /// Let this project's own hooks (.lair/hooks.json, .claude/settings*.json) run
        #[arg(long)]
        trust: bool,
    },
    /// Run an agent task in the background in its own git worktree, then review and apply its diff:
    /// `lair task "<what to do>"` (`@machine …` runs it on another of your machines), `lair task list`,
    /// `lair task show <id>`, `lair task apply <id>`, `lair task discard <id>`
    Task {
        #[arg(
            trailing_var_arg = true,
            allow_hyphen_values = true,
            value_name = "PROMPT | list | show | apply | discard"
        )]
        args: Vec<String>,
        /// The running `lair serve` (or `lair app`) that runs the task; without one it runs here
        #[arg(long, env = "LAIR_URL", default_value = "http://127.0.0.1:8080")]
        server: String,
    },
    /// Show the most recent tools the agent ran and each turn's receipt, from <data>/audit.jsonl
    Audit {
        /// How many entries to show
        #[arg(short = 'n', default_value_t = 50)]
        n: usize,
        /// Print the entries as JSON lines
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Install lair to start automatically when you log in
    Install {
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8080)]
        port: u16,
    },
    /// Stop and remove the installed background service
    Uninstall,
    /// Show whether the background service is installed and listening
    Status,
}

#[derive(Args)]
struct TuiArgs {
    /// Model to run: any part of its name, `auto`, or `model@node` (default: first local chat model)
    #[arg(value_name = "MODEL")]
    target: Option<String>,
    #[command(flatten)]
    model: ModelArgs,
    #[command(flatten)]
    skills: SkillArgs,
    /// System prompt
    #[arg(long)]
    system: Option<String>,
    /// Folder the agent's file and shell tools work in (default: current working directory)
    #[arg(long, env = "LAIR_WORKSPACE")]
    workspace: Option<PathBuf>,
    /// Base URL of a SearXNG instance for the agent's web search, e.g. http://localhost:8888
    #[arg(long, env = "LAIR_SEARXNG")]
    searxng: Option<String>,
    /// Tool steps the agent may take in one reply (default: 100)
    #[arg(long, env = "LAIR_MAX_STEPS")]
    max_steps: Option<usize>,
    /// Command that checks the agent's edits before it answers, e.g. "cargo check" (failures go back to the model)
    #[arg(long, env = "LAIR_VERIFY")]
    verify: Option<String>,
    /// Sandbox mode for the agent's run_command tool: auto, strict, or off
    #[arg(long, env = "LAIR_SANDBOX")]
    sandbox: Option<agent::sandbox::SandboxMode>,
    /// Start in auto mode (auto-approve workspace tool calls; toggle anytime with Shift+Tab)
    #[arg(long, conflicts_with = "no_agent")]
    auto: bool,
    /// Start in pure chat mode with agent tools disabled (toggle anytime with Shift+Tab)
    #[arg(long, conflicts_with = "auto")]
    no_agent: bool,
    /// Run this one task without a screen and exit: the answer goes to stdout, tool steps to stderr.
    /// Every tool call is allowed (commands still run in the sandbox, files stay in the workspace)
    #[arg(short = 'p', long = "prompt", value_name = "TASK")]
    prompt: Option<String>,
    /// With -p: `text` (the answer), `json` (one result object with the turn's receipt) or `stream-json`
    /// (one event per line). Exits 1 when the turn errored or its final check failed
    #[arg(long, value_enum, default_value_t = exec::Format::Text, requires = "prompt")]
    output_format: exec::Format,
    /// Run this one background task here and wait for it (what `lair task` does when no server runs)
    #[arg(long, hide = true, value_name = "TASK")]
    task: Option<String>,
    /// Resume the most recent conversation
    #[arg(short = 'c', long = "continue", conflicts_with = "resume")]
    continue_last: bool,
    /// Resume a saved conversation by id (or unique prefix)
    #[arg(long, value_name = "ID")]
    resume: Option<String>,
    #[command(flatten)]
    network: NetworkArgs,
}

#[derive(Args)]
struct ServeArgs {
    #[command(flatten)]
    model: ModelArgs,
    #[command(flatten)]
    skills: SkillArgs,
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 8080)]
    port: u16,
    /// Require `Authorization: Bearer <token>` on the API
    #[arg(long, env = "LAIR_TOKEN")]
    token: Option<String>,
    /// Folder the agent's file and shell tools work in (default: <data>/workspace)
    #[arg(long, env = "LAIR_WORKSPACE")]
    workspace: Option<PathBuf>,
    /// Base URL of a SearXNG instance for the agent's web search, e.g. http://localhost:8888
    #[arg(long, env = "LAIR_SEARXNG")]
    searxng: Option<String>,
    /// Tool steps the agent may take in one reply (default: 100)
    #[arg(long, env = "LAIR_MAX_STEPS")]
    max_steps: Option<usize>,
    /// Command that checks the agent's edits before it answers, e.g. "cargo check" (failures go back to the model)
    #[arg(long, env = "LAIR_VERIFY")]
    verify: Option<String>,
    /// Sandbox mode for the agent's run_command tool: auto, strict, or off
    #[arg(long, env = "LAIR_SANDBOX")]
    sandbox: Option<agent::sandbox::SandboxMode>,
    /// Find lair nodes on the local network (mDNS) and let in the ones paired with `lair pair`; listens
    /// on every interface, and every other machine then needs the token or a pairing
    #[arg(long, env = "LAIR_LAN", value_parser = clap::builder::BoolishValueParser::new())]
    lan: bool,
    /// Run agent tasks your other machines send (`lair task @this-machine …`, `/best`), in a
    /// temporary folder with the command sandbox; only from machines this one already trusts
    #[arg(long, env = "LAIR_ACCEPT_REMOTE_TASKS", value_parser = clap::builder::BoolishValueParser::new())]
    accept_remote_tasks: bool,
    #[command(flatten)]
    network: NetworkArgs,
}

#[derive(Args)]
struct ModelsDir {
    /// The models folder (default: <data>/models)
    #[arg(short = 'm', long = "models")]
    models: Option<PathBuf>,
}

impl ModelsDir {
    fn resolve(self, data: Option<PathBuf>) -> Result<PathBuf> {
        match self.models {
            Some(dir) => util::ensure_dir(dir),
            None => util::ensure_dir(config::data_dir(data)?.join("models")),
        }
    }
}

#[derive(Args)]
struct NetworkArgs {
    /// Another lair node to use, as host[:port] (repeatable); nodes on your tailnet are found on their own
    #[arg(long = "peer", env = "LAIR_PEERS", value_delimiter = ',')]
    peers: Vec<String>,
    /// tailscaled's socket (a named pipe on Windows), for finding and trusting other nodes on the tailnet
    #[arg(long, env = "LAIR_TAILSCALE_SOCKET", default_value = peers::TAILSCALE_SOCKET)]
    tailscale_socket: PathBuf,
    /// This node's name on the network (default: its Tailscale host name)
    #[arg(long, env = "LAIR_NAME")]
    name: Option<String>,
}

#[derive(Args)]
struct SkillArgs {
    /// Turn off skills (prompt packages added when a message asks for them)
    #[arg(long)]
    no_skills: bool,
    /// Read-only folder with extra skills; a skill with the same id replaces the built-in
    #[arg(long, env = "LAIR_SKILLS")]
    skills_dir: Option<PathBuf>,
    /// URL of a JSON index of skills to browse and install from the UI
    #[arg(long, env = "LAIR_SKILLS_INDEX")]
    skills_index: Option<String>,
    /// Folders or files with .glb/.gltf models that 3D scenes may use (repeatable)
    #[arg(long, env = "LAIR_ASSETS")]
    assets: Vec<PathBuf>,
}

impl SkillArgs {
    /// Skills created or installed here live in `<data>/skills`; imported ones are read where they are.
    fn catalog(&self, data: &Path, assets: &Assets, workspace: &Path) -> Catalog {
        if self.no_skills {
            Catalog::off()
        } else {
            Catalog::load(self.skills_dir.clone(), data.join("skills"), assets.ids().to_vec())
                .linked(import::skill_dirs(workspace))
        }
    }
}

#[derive(Args)]
struct ModelArgs {
    /// .gguf model files, or directories to search for them (repeatable; default: <data>/models)
    #[arg(short = 'm', long = "models", visible_alias = "model")]
    models: Vec<PathBuf>,
    /// Layers to offload to the GPU, for every model (default: as many as fit, per model; 0 = CPU only)
    #[arg(long)]
    gpu_layers: Option<u32>,
    /// Context size in tokens, for every model (default: per model, what fits, from 8192 up to 32768)
    #[arg(long)]
    ctx: Option<u32>,
    /// Threads to generate with (default: one per physical core, up to 16)
    #[arg(long)]
    threads: Option<i32>,
    #[arg(long, default_value_t = Params::default().temperature)]
    temp: f32,
    #[arg(long, default_value_t = Params::default().top_p)]
    top_p: f32,
    /// Sample only among the k likeliest tokens (0 = all)
    #[arg(long, default_value_t = Params::default().top_k)]
    top_k: i32,
    /// Drop tokens less likely than this share of the likeliest one (0 = off)
    #[arg(long, default_value_t = Params::default().min_p)]
    min_p: f32,
    /// Penalty on tokens the reply already used (1 = off)
    #[arg(long, default_value_t = Params::default().repeat_penalty)]
    repeat_penalty: f32,
    /// Max tokens per reply, thinking included
    #[arg(long, default_value_t = Params::default().max_tokens)]
    max_tokens: usize,
    /// How much reasoning models think: none, low (~512 tokens), medium (~2048) or high (up to 3/4 of
    /// --max-tokens)
    #[arg(long)]
    reasoning: Option<Reasoning>,
    /// Model downloaded into the first models folder when no .gguf is found there: "auto" picks the
    /// best one for this machine from Hugging Face, a URL names one, "" never downloads
    #[arg(long, env = "LAIR_DEFAULT_MODEL", default_value = models::AUTO)]
    default_model: String,
    /// Download the first-run model without asking, even at a terminal
    #[arg(long)]
    yes: bool,
}

impl ModelArgs {
    /// The folders to look for models in: `-m`, or `<data>/models` plus what Ollama downloaded. With no
    /// model in any, the default one is downloaded first.
    async fn prepare(&mut self, data: &Path, token: Option<&str>) -> Result<()> {
        if self.models.is_empty() {
            self.models.push(util::ensure_dir(data.join("models"))?);
            self.models.extend(ollama_store::dir());
        }
        cli::first_run(&self.models, &self.default_model, token, self.yes).await
    }

    /// The engine and the default generation params. `must_chat` refuses to start with no chat model:
    /// the terminal has nothing to do then, while the server can still download one.
    fn load(&self, must_chat: bool) -> Result<(Engine, Params)> {
        self.load_opts(must_chat, false)
    }

    fn load_opts(&self, must_chat: bool, quiet: bool) -> Result<(Engine, Params)> {
        let tune = Tune { gpu_layers: self.gpu_layers, ctx: self.ctx, threads: self.threads };
        let engine = Engine::new(&self.models, tune)?;
        if !quiet {
            for m in engine.models() {
                let kind = if m.meta.embedding {
                    " (embeddings)"
                } else if m.speech.is_some() {
                    " (speech)"
                } else if m.thinks {
                    " (reasons)"
                } else {
                    ""
                };
                eprintln!("found {}{kind}", m.id);
            }
        }
        if must_chat && !engine.models().iter().any(|m| m.chats()) {
            anyhow::bail!("no usable .gguf chat models in {:?}", self.models);
        }
        let params = Params {
            temperature: self.temp,
            top_p: self.top_p,
            max_tokens: self.max_tokens,
            reasoning: self.reasoning.unwrap_or_default(),
            top_k: self.top_k,
            min_p: self.min_p,
            repeat_penalty: self.repeat_penalty,
            ..Params::default()
        };
        Ok((engine, params))
    }
}

/// The chat model whose name contains `name`, or the first one.
fn find_model(engine: &Engine, name: Option<&str>) -> Result<String> {
    let models = engine.models();
    let chat: Vec<_> = models.iter().filter(|m| m.chats()).collect();
    match name {
        Some(n) if n.eq_ignore_ascii_case(models::AUTO) => Ok(models::AUTO.to_owned()),
        Some(n) if n.contains('@') => Ok(n.to_owned()),
        Some(n) => {
            let low = n.to_ascii_lowercase();
            chat.iter()
                .find(|m| m.id.contains(n))
                .or_else(|| chat.iter().find(|m| m.id.to_ascii_lowercase().contains(&low)))
                .with_context(|| format!("no model matching {n:?}; see `lair list`"))
                .map(|m| m.id.clone())
        }
        None => chat.first().context("no chat model found").map(|m| m.id.clone()),
    }
}

/// Formats the startup sandbox diagnostic printed by `lair serve` / `lair app`.
fn format_sandbox_status(st: &agent::sandbox::Status) -> String {
    match st.backend {
        Some(backend) if st.active => format!("agent sandbox: {backend} ({})", st.mode),
        _ => format!("agent sandbox: inactive ({} — {})", st.mode, st.detail),
    }
}

/// Lists models in `dir`; includes Ollama's store only when `-m` wasn't passed (or points at one).
fn list_models(dir: ModelsDir, data: Option<PathBuf>) -> Result<()> {
    let explicit = dir.models.is_some();
    let models_dir = dir.resolve(data)?;
    if !explicit {
        cli::list_with_ollama(&models_dir, ollama_store::dir().as_deref())
    } else if models_dir.join("manifests").is_dir() {
        cli::list(&models_dir)
    } else {
        cli::list_with_ollama(&models_dir, None)
    }
}

/// Starts the HTTP server and runs it until Ctrl+C or SIGTERM.
async fn run_serve(mut args: ServeArgs, data: Option<PathBuf>, hf_token: Option<String>) -> Result<()> {
    let loopback = args.host.parse::<IpAddr>().map_or(args.host == "localhost", |ip| ip.is_loopback());
    if args.lan && loopback {
        args.host = "0.0.0.0".into();
    } else if args.token.is_none() && !args.lan && !loopback {
        eprintln!("warning: serving on {} without --token; anyone who can reach it can use it", args.host);
    }
    let data = config::data_dir(data)?;
    audit::open(&data);
    import::open(&data);
    let workspace = util::ensure_dir(args.workspace.unwrap_or_else(|| data.join("workspace")))?;
    let flags = Config {
        searxng: args.searxng,
        skills_index: args.skills.skills_index.clone(),
        name: args.network.name,
        peers: args.network.peers,
        reasoning: args.model.reasoning,
        hf_token,
        max_steps: args.max_steps,
        sandbox: args.sandbox,
        verify: args.verify,
        offline: egress::offline().then_some(true),
        accept_remote_tasks: args.accept_remote_tasks.then_some(true),
        ..Config::default()
    }
    .validated()?;
    let store = Store::open(&data.join("lair.db"))?;
    let saved = Config::saved(&store);
    egress::set_offline(flags.over(&saved).offline.unwrap_or(false));
    args.model.prepare(&data, flags.over(&saved).hf_token.as_deref()).await?;
    let (engine, params) = args.model.load(false)?;
    if engine.models().is_empty() {
        eprintln!("no models yet; download one from Settings → Models, or with `lair pull`");
    }
    let http = net::client();
    let peers = Peers::new(args.network.tailscale_socket, args.port, http.clone(), data.join("paired.json"));
    let auto_name = peers.auto_name().await;
    eprintln!("node name {auto_name}{}", if peers.on_tailnet() { ", looking for peers on the tailnet" } else { "" });
    let assets = Assets::new(&args.skills.assets);
    let lair = Lair::new(Parts {
        engine: Arc::new(engine),
        peers,
        auto_name,
        store,
        skills: args.skills.catalog(&data, &assets, &workspace),
        assets,
        workspace,
        params,
        flags,
        saved,
        http,
        mcp: agent::mcp::Live::new(data.join("mcp.json")),
    })?;
    eprintln!("{}", format_sandbox_status(&agent::sandbox::status(lair.config().sandbox())));
    lair.mcp.get().await;
    let res = server::run(lair, args.token, format!("{}:{}", args.host, args.port), args.lan).await;
    agent::process::stop_all();
    res
}

/// How long `lair app` waits for the server it started: the first run downloads a model before it listens.
const APP_READY_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// What bare `lair` runs: the TUI when both ends are a terminal, the desktop app when an app launcher
/// (or anything else without a terminal) starts it.
fn bare_command(stdin_tty: bool, stdout_tty: bool) -> &'static str {
    if stdin_tty && stdout_tty { "chat" } else { "app" }
}

/// `lair app` on macOS and Windows: the OS webview in a native window on the main thread, while the
/// server (if this process starts it) runs on the runtime's worker threads.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn run_app(
    rt: tokio::runtime::Runtime,
    serve: ServeArgs,
    data: Option<PathBuf>,
    token: Option<String>,
    folder: Option<PathBuf>,
) -> Result<()> {
    #[cfg(target_os = "windows")]
    desktop::hide_own_console();
    let (host, port) = (serve.host.clone(), serve.port);
    let url = desktop::app_url(&host, port, folder.as_deref());
    let webview_data = config::data_dir(data.clone())?.join("webview");
    // A running service is left alone: the window only shows it.
    let started = !rt.block_on(desktop::is_listening(&host, port));
    // Some(why) once the server this process started has stopped.
    let (done_tx, done_rx) = tokio::sync::watch::channel(None::<String>);
    if started {
        rt.spawn(async move {
            let why = match run_serve(serve, data, token).await {
                Ok(()) => "lair stopped before it was ready".to_string(),
                Err(e) => format!("{e:#}"),
            };
            done_tx.send_replace(Some(why));
        });
    }
    let mut done = done_rx.clone();
    let ready = async move {
        if !started {
            return Ok(());
        }
        tokio::select! {
            why = done.wait_for(Option::is_some) => Err(anyhow::anyhow!(
                why.ok().and_then(|w| w.clone()).unwrap_or_else(|| "lair stopped before it was ready".into())
            )),
            up = desktop::wait_ready(&host, port, APP_READY_WAIT) => {
                if up { Ok(()) } else { Err(anyhow::anyhow!("lair didn't start listening on {host}:{port}")) }
            }
        }
    };
    let shown = desktop::window::run(rt.handle(), &url, &webview_data, ready);
    if started {
        // Same stop as Ctrl+C: running turns are flagged and speed measurements saved.
        server::STOP.notify_waiters();
        let mut done = done_rx;
        let _ =
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(8), done.wait_for(Option::is_some)).await });
    }
    rt.shutdown_timeout(Duration::from_secs(2));
    shown
}

/// `lair app` elsewhere: a Chromium-family `--app=` window (or the default browser) on the local UI.
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn run_app(
    rt: tokio::runtime::Runtime,
    serve: ServeArgs,
    data: Option<PathBuf>,
    token: Option<String>,
    folder: Option<PathBuf>,
) -> Result<()> {
    rt.block_on(async {
        let (host, port) = (serve.host.clone(), serve.port);
        let url = desktop::app_url(&host, port, folder.as_deref());
        if desktop::is_listening(&host, port).await {
            desktop::open_app_window(&url)?;
            println!("lair is already running at {url}");
            return Ok(());
        }
        let opener = tokio::spawn(async move {
            if desktop::wait_ready(&host, port, APP_READY_WAIT).await
                && let Err(e) = desktop::open_app_window(&url)
            {
                eprintln!("warning: {e:#}");
            }
        });
        let res = run_serve(serve, data, token).await;
        opener.abort();
        res
    })
}

/// What `run_tui` runs once lair is up: the TUI (or `-p`), or another front end over the same boot.
enum Front {
    Tui,
    Acp,
    Review { base: Option<String>, pr: Option<u64>, json: bool },
}

/// Boots the local engine, SQLite store, workspace tools, and launches the interactive TUI.
async fn run_tui(mut args: TuiArgs, data: Option<PathBuf>, hf_token: Option<String>, front: Front) -> Result<()> {
    let data = config::data_dir(data)?;
    audit::open(&data);
    import::open(&data);
    let workspace = match args.workspace {
        Some(dir) => util::ensure_dir(dir)?,
        None => std::env::current_dir().unwrap_or_else(|_| data.join("workspace")),
    };
    let flags = Config {
        searxng: args.searxng,
        skills_index: args.skills.skills_index.clone(),
        name: args.network.name,
        peers: args.network.peers,
        reasoning: args.model.reasoning,
        hf_token,
        max_steps: args.max_steps,
        sandbox: args.sandbox,
        verify: args.verify,
        offline: egress::offline().then_some(true),
        ..Config::default()
    }
    .validated()?;
    let store = Store::open(&data.join("lair.db"))?;
    let saved = Config::saved(&store);
    egress::set_offline(flags.over(&saved).offline.unwrap_or(false));
    args.model.prepare(&data, flags.over(&saved).hf_token.as_deref()).await?;
    let has_remote = !flags.peers.is_empty() || args.target.as_deref().is_some_and(|n| n.contains('@'));
    let (engine, params) = args.model.load_opts(!has_remote, true)?;
    let model = match find_model(&engine, args.target.as_deref()) {
        Ok(id) => id,
        Err(_) if has_remote => models::AUTO.to_owned(),
        Err(e) => return Err(e),
    };
    let http = net::client();
    let peers = Peers::new(args.network.tailscale_socket, 8080, http.clone(), data.join("paired.json"));
    let auto_name = peers.auto_name().await;
    let assets = Assets::new(&args.skills.assets);
    let lair = Arc::new(Lair::new(Parts {
        engine: Arc::new(engine),
        peers,
        auto_name,
        store,
        skills: args.skills.catalog(&data, &assets, &workspace),
        assets,
        workspace,
        params,
        flags,
        saved,
        http,
        mcp: agent::mcp::Live::new(data.join("mcp.json")),
    })?);
    match front {
        Front::Acp => return acp::run(lair, model).await,
        Front::Review { base, pr, json } => return review::run(lair, model, base, pr, json).await,
        Front::Tui => {}
    }
    if let Some(prompt) = args.prompt {
        return exec::run(lair, model, prompt, !args.no_agent, args.system, args.output_format).await;
    }
    if let Some(task) = args.task {
        return tasks::run_here(&lair, model, &task).await;
    }
    let effort = lair.params().reasoning;
    let mode = if args.auto {
        tui::state::Mode::Auto
    } else if args.no_agent {
        tui::state::Mode::Chat
    } else {
        tui::state::Mode::Agent
    };
    let resume = args.resume.map(tui::Resume::ById).or_else(|| args.continue_last.then_some(tui::Resume::Latest));
    tui::run(lair, tui::TuiOpts { model, system: args.system, mode, effort, resume }).await
}

fn main() -> Result<()> {
    let Cli { cmd, data, hf_token, hf_endpoint, offline } = Cli::parse();
    egress::set_offline(offline);
    let token = hf_token.filter(|t| !t.is_empty());
    if let Some(url) = hf_endpoint.filter(|u| !u.is_empty()) {
        hub::set_endpoint(url);
    }
    let cmd = cmd.unwrap_or_else(|| {
        let name = bare_command(std::io::stdin().is_terminal(), std::io::stdout().is_terminal());
        // Parsed rather than built so the subcommand's defaults and environment variables apply.
        Cli::parse_from(["lair", name]).cmd.expect("a subcommand was given")
    });
    let rt = tokio::runtime::Runtime::new()?;
    match cmd {
        // The desktop window needs the main thread (macOS requires it), so the app path drives the runtime itself.
        Cmd::App { serve, path } => {
            let folder =
                project::launch_folder(path.as_deref(), &std::env::current_dir()?, std::io::stdin().is_terminal())?;
            run_app(rt, serve, data, token, folder)
        }
        cmd => rt.block_on(run(cmd, data, token)),
    }
}

async fn run(cmd: Cmd, data: Option<PathBuf>, token: Option<String>) -> Result<()> {
    match cmd {
        Cmd::Chat { mut tui, plain } => {
            if tui.prompt.is_some() || !plain && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                return run_tui(tui, data, token, Front::Tui).await;
            }
            tui.model.prepare(&config::data_dir(data)?, token.as_deref()).await?;
            let (engine, params) = tui.model.load(true)?;
            let id = find_model(&engine, tui.target.as_deref())?;
            tokio::task::block_in_place(|| chat::run(&engine, &id, params, tui.system))
        }
        Cmd::Bench { name, mut model, runs, tokens, json, compare_ollama, ollama_model } => {
            let data = config::data_dir(data)?;
            model.prepare(&data, token.as_deref()).await?;
            let (engine, params) = model.load(true)?;
            let id = find_model(&engine, name.as_deref())?;
            let store = Store::open(&data.join("lair.db"))?;
            let opts = bench::BenchOpts { runs, max_tokens: tokens, json, compare_ollama, ollama_model };
            let defaults = bench::BenchOpts::default();
            let is_default = opts.runs == defaults.runs
                && opts.max_tokens == defaults.max_tokens
                && opts.json == defaults.json
                && opts.compare_ollama.is_none()
                && opts.ollama_model.is_none();
            tokio::task::block_in_place(|| {
                if is_default {
                    bench::run(engine, &id, &params, &store)
                } else {
                    bench::run_with_opts(engine, &id, &params, &store, &opts)
                }
            })
        }
        Cmd::Acp { tui } => run_tui(tui, data, token, Front::Acp).await,
        Cmd::Review { mut base, pr, json, mut tui } => {
            if pr.is_some() && tui.target.is_none() {
                tui.target = base.take();
            }
            run_tui(tui, data, token, Front::Review { base, pr, json }).await
        }
        Cmd::Update => update::run().await,
        Cmd::Import { source, yes } => import::cli(source, yes, &util::ensure_dir(config::data_dir(data)?)?),
        Cmd::Hooks { trust } => import::hooks_cli(trust, &util::ensure_dir(config::data_dir(data)?)?),
        Cmd::Task { args, server } => {
            let data = config::data_dir(data)?;
            import::open(&data);
            let Some(prompt) = tasks::cli(&args, &server).await? else { return Ok(()) };
            let Cli { cmd: Some(Cmd::Chat { mut tui, .. }), .. } = Cli::parse_from(["lair", "chat"]) else {
                unreachable!("chat parses")
            };
            tui.task = Some(prompt);
            run_tui(tui, Some(data), token, Front::Tui).await
        }
        Cmd::Audit { n, json } => {
            let path = audit::file(&config::data_dir(data)?);
            let (entries, now) = (audit::recent(&path, n)?, audit::now());
            if entries.is_empty() {
                println!("no agent actions logged yet in {}", path.display());
            }
            for e in entries {
                println!("{}", if json { serde_json::to_string(&e)? } else { e.line(now) });
            }
            Ok(())
        }
        Cmd::Pull { model, node: Some(node), server, .. } => {
            cli::pull_on(&server, &node, &model, std::env::var("LAIR_TOKEN").ok().as_deref()).await
        }
        Cmd::Pull { model, dir, .. } => cli::pull(&model, &dir.resolve(data)?, token.as_deref()).await,
        Cmd::Pair { code, node, forget, server } => lan::cli(&server, code, node, forget).await,
        Cmd::Rm { name, dir } => cli::rm(&name, &dir.resolve(data)?),
        Cmd::List { dir } => list_models(dir, data),
        Cmd::Serve { serve } => run_serve(serve, data, token).await,
        Cmd::App { .. } => unreachable!("main runs the app itself"),
        Cmd::Service { action } => match action {
            ServiceCmd::Install { host, port } => {
                let cfg = desktop::service::ServiceConfig {
                    exe: std::env::current_exe().context("could not locate the lair executable")?,
                    host,
                    port,
                    data,
                };
                println!("{}", desktop::service::install(&cfg)?);
                Ok(())
            }
            ServiceCmd::Uninstall => {
                println!("{}", desktop::service::uninstall()?);
                Ok(())
            }
            ServiceCmd::Status => {
                println!("{}", desktop::service::status()?);
                Ok(())
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::sandbox::{SandboxMode, Status};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lair-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn the_default_model_is_only_fetched_into_an_empty_folder() {
        let dir = temp("first-run");
        let models = [dir.clone()];
        assert!(cli::first_run(&models, "", None, true).await.is_ok(), "\"\" never downloads");
        assert!(cli::first_run(&models, "http://invalid.invalid/model.gguf", None, true).await.is_err(), "it tried");
        std::fs::write(dir.join("m.gguf"), b"x").unwrap();
        assert!(
            cli::first_run(&models, "http://invalid.invalid/model.gguf", None, true).await.is_ok(),
            "it didn't try"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pull_keeps_models_in_the_data_folder_by_default() {
        let data = temp("data");
        let Cli { cmd: Some(Cmd::Pull { dir, .. }), data: flag, .. } =
            Cli::parse_from(["lair", "pull", "qwen", "--data", data.to_str().unwrap()])
        else {
            unreachable!()
        };
        assert_eq!(dir.resolve(flag).unwrap(), data.join("models"));
        assert!(data.join("models").is_dir());
        std::fs::remove_dir_all(&data).unwrap();
    }

    #[test]
    fn rm_deletes_the_one_model_a_name_points_at() {
        let dir = temp("rm");
        for f in ["qwen-Q4.gguf", "qwen-Q8.gguf", "gemma.gguf"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        assert!(cli::rm("qwen", &dir).unwrap_err().to_string().contains("several"));
        assert!(cli::rm("llama", &dir).is_err());
        cli::rm("gem", &dir).unwrap();
        cli::rm("qwen-Q4", &dir).unwrap();
        assert!(
            !dir.join("gemma.gguf").exists() && !dir.join("qwen-Q4.gguf").exists() && dir.join("qwen-Q8.gguf").exists()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cli_parses_bench_flags_including_optional_ollama_url() {
        let Cli { cmd: Some(Cmd::Bench { name, runs, tokens, json, compare_ollama, ollama_model, .. }), .. } =
            Cli::try_parse_from([
                "lair",
                "bench",
                "--runs",
                "3",
                "--tokens",
                "128",
                "--json",
                "--compare-ollama",
                "--ollama-model",
                "qwen3:8b",
            ])
            .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(name, None);
        assert_eq!((runs, tokens, json), (3, 128, true));
        assert_eq!(compare_ollama.as_deref(), Some("http://127.0.0.1:11434"));
        assert_eq!(ollama_model.as_deref(), Some("qwen3:8b"));

        let Cli { cmd: Some(Cmd::Bench { runs, tokens, json, compare_ollama, ollama_model, .. }), .. } =
            Cli::try_parse_from(["lair", "bench", "--compare-ollama", "http://10.0.0.2:11434"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((runs, tokens, json), (1, 96, false));
        assert_eq!(compare_ollama.as_deref(), Some("http://10.0.0.2:11434"));
        assert_eq!(ollama_model, None);
    }

    #[test]
    fn cli_parses_serve_app_and_service_commands() {
        let Cli { cmd: Some(Cmd::Serve { serve }), .. } =
            Cli::try_parse_from(["lair", "serve", "--sandbox", "strict"]).unwrap()
        else {
            unreachable!()
        };
        assert!(Cli::try_parse_from(["lair", "serve", "--open"]).is_err(), "the browser flag is gone");
        assert_eq!(serve.sandbox, Some(SandboxMode::Strict));
        assert_eq!((serve.host.as_str(), serve.port), ("127.0.0.1", 8080));

        assert!(Cli::try_parse_from(["lair", "serve", "--sandbox", "bogus"]).is_err());

        let Cli { cmd: Some(Cmd::App { serve, path }), .. } =
            Cli::try_parse_from(["lair", "app", "--port", "9090", "../proj"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((serve.host.as_str(), serve.port, path), ("127.0.0.1", 9090, Some(PathBuf::from("../proj"))));

        let Cli { cmd: Some(Cmd::Service { action: ServiceCmd::Install { host, port } }), data, .. } =
            Cli::try_parse_from(["lair", "service", "install", "--port", "11434", "--data", "/tmp/lair-data"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((host.as_str(), port), ("127.0.0.1", 11434));
        assert_eq!(data, Some(PathBuf::from("/tmp/lair-data")));

        assert!(matches!(
            Cli::try_parse_from(["lair", "service", "status"]).unwrap().cmd,
            Some(Cmd::Service { action: ServiceCmd::Status })
        ));
        assert!(matches!(
            Cli::try_parse_from(["lair", "service", "uninstall"]).unwrap().cmd,
            Some(Cmd::Service { action: ServiceCmd::Uninstall })
        ));
    }

    #[test]
    fn bare_lair_picks_the_tui_at_a_terminal_and_the_app_otherwise() {
        assert!(Cli::try_parse_from(["lair"]).unwrap().cmd.is_none());
        assert_eq!(bare_command(true, true), "chat");
        for (stdin, stdout) in [(false, true), (true, false), (false, false)] {
            assert_eq!(bare_command(stdin, stdout), "app", "stdin {stdin}, stdout {stdout}");
        }
        assert!(matches!(
            Cli::parse_from(["lair", bare_command(true, true)]).cmd,
            Some(Cmd::Chat { plain: false, .. })
        ));
        assert!(matches!(Cli::parse_from(["lair", bare_command(false, false)]).cmd, Some(Cmd::App { .. })));
    }

    #[test]
    fn cli_parses_audit_flags() {
        let Cli { cmd: Some(Cmd::Audit { n, json }), .. } = Cli::try_parse_from(["lair", "audit"]).unwrap() else {
            unreachable!()
        };
        assert_eq!((n, json), (50, false));
        let Cli { cmd: Some(Cmd::Audit { n, json }), .. } =
            Cli::try_parse_from(["lair", "audit", "-n", "5", "--json"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((n, json), (5, true));
    }

    #[test]
    fn cli_parses_the_output_format_only_with_a_prompt() {
        let parse = |args: &[&str]| Cli::try_parse_from(args).map(|c| c.cmd);
        let Ok(Some(Cmd::Chat { tui, .. })) =
            parse(&["lair", "chat", "-p", "fix it", "--output-format", "stream-json"])
        else {
            unreachable!()
        };
        assert_eq!(tui.output_format, exec::Format::StreamJson);
        assert!(parse(&["lair", "chat", "--output-format", "json"]).is_err(), "needs -p");
    }

    #[test]
    fn cli_parses_review_and_acp() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
        let Cli { cmd: Some(Cmd::Review { base, pr, json, tui }), .. } =
            Cli::try_parse_from(["lair", "review", "--pr", "42", "qwen", "--json"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((base.as_deref(), pr, json, tui.target), (Some("qwen"), Some(42), true, None));
        let Cli { cmd: Some(Cmd::Review { base, tui, .. }), .. } =
            Cli::try_parse_from(["lair", "review", "main", "qwen"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!((base.as_deref(), tui.target.as_deref()), (Some("main"), Some("qwen")));
        let Cli { cmd: Some(Cmd::Acp { tui }), .. } = Cli::try_parse_from(["lair", "acp", "auto"]).unwrap() else {
            unreachable!()
        };
        assert_eq!(tui.target.as_deref(), Some("auto"));
    }

    #[test]
    fn sandbox_status_line_formats_active_and_inactive_states() {
        let active = Status {
            mode: SandboxMode::Auto,
            active: true,
            backend: Some("bubblewrap"),
            detail: "commands run inside bubblewrap".into(),
        };
        assert_eq!(format_sandbox_status(&active), "agent sandbox: bubblewrap (auto)");

        let inactive =
            Status { mode: SandboxMode::Off, active: false, backend: None, detail: "sandboxing is off".into() };
        assert_eq!(format_sandbox_status(&inactive), "agent sandbox: inactive (off — sandboxing is off)");
    }

    #[test]
    fn list_models_handles_explicit_and_default_folders() {
        let dir = temp("list-cmd");
        let explicit = dir.join("explicit");
        std::fs::create_dir_all(&explicit).unwrap();
        assert!(list_models(ModelsDir { models: Some(explicit.clone()) }, None).is_ok());

        let ollama_like = dir.join("ollama-store");
        std::fs::create_dir_all(ollama_like.join("manifests")).unwrap();
        assert!(list_models(ModelsDir { models: Some(ollama_like) }, None).is_ok());

        assert!(list_models(ModelsDir { models: None }, Some(dir.clone())).is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cli_parses_tui_and_chat_flags() {
        let Cli { cmd: Some(Cmd::Chat { tui, plain: false }), .. } =
            Cli::try_parse_from(["lair", "tui", "qwen", "--auto", "--continue", "--sandbox", "strict"]).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(tui.target.as_deref(), Some("qwen"));
        assert!(tui.auto && !tui.no_agent && tui.continue_last);
        assert_eq!(tui.sandbox, Some(SandboxMode::Strict));

        let Cli { cmd: Some(Cmd::Chat { tui, plain }), .. } =
            Cli::try_parse_from(["lair", "run", "--plain", "--no-agent", "--resume", "abc123"]).unwrap()
        else {
            unreachable!()
        };
        assert!(plain && tui.no_agent && !tui.auto);
        assert_eq!(tui.resume.as_deref(), Some("abc123"));

        assert!(matches!(Cli::try_parse_from(["lair", "chat"]).unwrap().cmd, Some(Cmd::Chat { .. })));
        assert!(Cli::try_parse_from(["lair", "tui", "--auto", "--no-agent"]).is_err());
        assert!(Cli::try_parse_from(["lair", "tui", "-c", "--resume", "abc"]).is_err());
    }

    /// The landing page says the same in 13 languages, where nobody notices one that went stale.
    #[test]
    fn the_website_agrees_with_the_agent() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("site/src/i18n");
        let mut languages = 0;
        for file in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()) {
            let text = std::fs::read_to_string(&file).unwrap();
            // `index.ts`, `locales.ts` and the README hold no page text.
            let Some(steps) = text.lines().find(|l| l.contains("\"update_plan")) else { continue };
            languages += 1;
            assert!(steps.contains(&agent::MAX_STEPS.to_string()), "{}: {steps}", file.display());
            assert!(!text.contains("PWA"), "{}: the web app is no longer installable", file.display());
            // The network is only blocked in strict mode, so a claim about the sandbox has to name it.
            let sandbox = text.lines().find(|l| l.contains("sandbox-exec")).unwrap();
            assert!(sandbox.contains("<code>strict</code>"), "{}: {sandbox}", file.display());
        }
        assert_eq!(languages, 13);
    }
}
